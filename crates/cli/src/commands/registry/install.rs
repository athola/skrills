//! `skrills install`: shows a registry skill, then puts it in place.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Serialize;
use skrills_intelligence::registry::{RegistryIndex, SkillContent};
use skrills_validate::{validate_skill, Severity, ValidationTarget};

use super::installs::{Install, Installs, State};
use super::local::{check_identity, read_skill};
use crate::cli::{InstallArgs, Platform};

#[derive(Debug, Serialize)]
struct InstallReport {
    name: String,
    version: String,
    source: String,
    commit: String,
    sha256: String,
    dir: PathBuf,
    /// The version it replaces.
    replaces: Option<String>,
    files: Vec<FileReport>,
    warnings: Vec<String>,
    outcome: Outcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Outcome {
    Installed,
    AlreadyInstalled,
    DryRun,
    Cancelled,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct FileReport {
    path: String,
    bytes: usize,
    /// An agent could run it.
    script: bool,
    change: Change,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Change {
    Added,
    Changed,
    Unchanged,
    Removed,
}

/// Where things are, apart from the registry.
struct Place<'a> {
    /// The folder that holds the CLI's skills.
    skills_dir: &'a Path,
    /// The record of installs.
    installs_file: &'a Path,
    target: ValidationTarget,
}

/// Handle the `install` command.
pub(crate) fn handle_install_command(request: InstallArgs) -> Result<()> {
    let asks = !request.yes && !request.dry_run;
    if asks && (request.format.is_json() || !crate::dispatcher::is_interactive_terminal()) {
        bail!("installing asks for confirmation, which needs a terminal and text output. Look at it with --dry-run, then pass --yes");
    }
    let source = super::required_source(request.registry)?;
    let index = source.load()?;
    let home = skrills_state::home_dir()?;
    let place = Place {
        skills_dir: &crate::commands::skill_templates::default_target_dir(&home, request.target),
        installs_file: &super::installs_path(&home),
        target: match request.target {
            Platform::Claude => ValidationTarget::Claude,
            Platform::Codex => ValidationTarget::Codex,
            Platform::Copilot => ValidationTarget::Copilot,
            // Cursor has no validator of its own.
            Platform::Cursor => ValidationTarget::All,
        },
    };
    let is_json = request.format.is_json();
    let report = install(
        &request.skill,
        &source.spec(),
        &index,
        &place,
        super::download,
        |report| {
            if !is_json {
                print!("{}", render(report));
            }
            if request.dry_run {
                return Ok(Outcome::DryRun);
            }
            if request.yes {
                return Ok(Outcome::Installed);
            }
            let agreed = inquire::Confirm::new("Install it?")
                .with_default(false)
                .prompt()?;
            Ok(if agreed {
                Outcome::Installed
            } else {
                Outcome::Cancelled
            })
        },
    )?;

    if is_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    println!(
        "{}",
        match report.outcome {
            Outcome::Installed => format!("Installed in {}.", report.dir.display()),
            Outcome::AlreadyInstalled => format!(
                "{} {} is already installed in {}.",
                report.name,
                report.version,
                report.dir.display()
            ),
            Outcome::DryRun => "Dry run; nothing was installed.".to_string(),
            Outcome::Cancelled => "Cancelled; nothing was installed.".to_string(),
        }
    );
    Ok(())
}

/// Installs `skill` when `decide`, shown what would happen, answers
/// [`Outcome::Installed`].
fn install(
    skill: &str,
    registry: &str,
    index: &RegistryIndex,
    place: &Place,
    download: impl FnOnce(&str, &str, &str) -> Result<SkillContent>,
    decide: impl FnOnce(&InstallReport) -> Result<Outcome>,
) -> Result<InstallReport> {
    let (name, version) = match skill.split_once('@') {
        Some((name, version)) => (name, Some(version)),
        None => (skill, None),
    };
    let (entry, release) = index.resolve(name, version)?;
    let dir = place.skills_dir.join(name);
    let mut installs = Installs::load(place.installs_file)?;
    let new = Install {
        name: name.to_string(),
        dir: dir.clone(),
        registry: registry.to_string(),
        repo: entry.repo.clone(),
        path: entry.path.clone(),
        version: release.version.clone(),
        commit: release.commit.clone(),
        sha256: release.sha256.clone(),
    };
    let old = replaceable(&dir, &installs, &new)?;
    let mut report = InstallReport {
        name: new.name.clone(),
        version: new.version.clone(),
        source: format!(
            "https://github.com/{}/tree/{}/{}",
            new.repo, new.commit, new.path
        ),
        commit: new.commit.clone(),
        sha256: new.sha256.clone(),
        dir: dir.clone(),
        replaces: old.as_ref().map(|(install, _)| install.version.clone()),
        files: Vec::new(),
        warnings: Vec::new(),
        outcome: Outcome::AlreadyInstalled,
    };
    if old
        .as_ref()
        .is_some_and(|(o, _)| o.sha256 == new.sha256 && o.version == new.version)
    {
        return Ok(report);
    }

    let content = download(&new.repo, &new.commit, &new.path)?;
    let digest = content.digest();
    if digest != new.sha256 {
        bail!(
            "the files at {} do not match the registry: it lists {}, and they hash to {digest}. \
             Nothing was installed; tell the registry's owner",
            report.source,
            new.sha256
        );
    }
    check_identity(name, &content)?;
    report.warnings = validate(&dir, &content, place.target)?;
    report.files = compare(old.as_ref().map(|(_, content)| content), &content);
    report.outcome = decide(&report)?;
    if report.outcome == Outcome::Installed {
        put_in_place(&dir, &content, old.is_some())?;
        installs.put(new);
        installs.save(place.installs_file)?;
    }
    Ok(report)
}

/// The install that `new` may replace in `dir`, or `None` when nothing is
/// there.
///
/// # Errors
/// What is there did not come from a registry, was edited, or came from
/// another source. Replacing it could lose work or swap one author for
/// another, so the user moves it away first.
fn replaceable(
    dir: &Path,
    installs: &Installs,
    new: &Install,
) -> Result<Option<(Install, SkillContent)>> {
    if std::fs::symlink_metadata(dir).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        return Ok(None);
    }
    let shown = dir.display();
    let Some(old) = installs.at(dir) else {
        bail!("{shown} exists and was not installed from a registry. Move it away first");
    };
    if old.state() != State::Unchanged {
        bail!("{shown} was edited after it was installed. Move it away first");
    }
    if old.registry != new.registry || !old.is_from(&new.repo, &new.path) {
        bail!(
            "{shown} came from {} ({}) through {}, and this is {} ({}) through {}. If you trust \
             the new source, move the folder away first",
            old.repo,
            old.path,
            old.registry,
            new.repo,
            new.path,
            new.registry
        );
    }
    Ok(Some((old.clone(), read_skill(dir)?)))
}

/// Validates `SKILL.md` for the target CLI; returns the warnings.
fn validate(dir: &Path, content: &SkillContent, target: ValidationTarget) -> Result<Vec<String>> {
    let text = content.skill_md().context("SKILL.md is not UTF-8")?;
    let result = validate_skill(&dir.join("SKILL.md"), text, target);
    let messages = |severity: Severity| -> Vec<String> {
        let issues = result.issues.iter();
        issues
            .filter(|i| i.severity == severity)
            .map(|i| i.message.escape_debug().to_string())
            .collect()
    };
    if result.has_errors() {
        bail!(
            "the skill does not validate, so it was not installed: {}",
            messages(Severity::Error).join("; ")
        );
    }
    Ok(messages(Severity::Warning))
}

fn compare(old: Option<&SkillContent>, new: &SkillContent) -> Vec<FileReport> {
    let old_file = |path: &str| old.and_then(|content| content.files().get(path));
    let mut files: Vec<FileReport> = new
        .files()
        .iter()
        .map(|(path, file)| FileReport {
            path: path.clone(),
            bytes: file.bytes.len(),
            script: file.is_script(path),
            change: match old_file(path) {
                None => Change::Added,
                Some(before) if before.bytes == file.bytes => Change::Unchanged,
                Some(_) => Change::Changed,
            },
        })
        .collect();
    let removed = old
        .into_iter()
        .flat_map(|content| content.files())
        .filter(|(path, _)| !new.files().contains_key(*path));
    files.extend(removed.map(|(path, file)| FileReport {
        path: path.clone(),
        bytes: file.bytes.len(),
        script: file.is_script(path),
        change: Change::Removed,
    }));
    files
}

fn render(report: &InstallReport) -> String {
    use std::fmt::Write;
    let mut text = format!("{} {}\n", report.name, report.version);
    if let Some(replaces) = &report.replaces {
        let _ = writeln!(text, "  replaces {replaces}");
    }
    let _ = writeln!(text, "  from {}", report.source);
    let _ = writeln!(text, "  into {}", report.dir.display());
    for file in &report.files {
        let mark = match file.change {
            Change::Added => "+",
            Change::Changed => "~",
            Change::Unchanged => " ",
            Change::Removed => "-",
        };
        let script = if file.script { "  SCRIPT" } else { "" };
        let _ = writeln!(
            text,
            "  {mark} {} ({} bytes){script}",
            file.path, file.bytes
        );
    }
    for warning in &report.warnings {
        let _ = writeln!(text, "  warning: {warning}");
    }
    text.push_str(
        "An agent will follow this skill, and may run its scripts. The registry pins the files; \
         it does not vouch for them. Read them at the address above.\n",
    );
    text
}

/// Writes `content` beside `dir`, then swaps it in, so that a failure leaves
/// the old folder or none, never half of one.
fn put_in_place(dir: &Path, content: &SkillContent, replaces: bool) -> Result<()> {
    let parent = dir.parent().context("the skill folder has no parent")?;
    let name = dir.file_name().context("the skill folder has no name")?;
    std::fs::create_dir_all(parent)
        .with_context(|| format!("could not create {}", parent.display()))?;
    // Hidden, so that no CLI loads a half-written skill.
    let beside = |what: &str| {
        let name = name.to_string_lossy();
        parent.join(format!(".{name}.skrills-{what}-{}", std::process::id()))
    };
    let staged = beside("new");
    let retired = beside("old");

    // Not `create_dir_all`: a folder that is already there is not ours.
    std::fs::create_dir(&staged)
        .with_context(|| format!("could not create {}", staged.display()))?;
    let swapped = write_files(&staged, content).and_then(|()| {
        if replaces {
            std::fs::rename(dir, &retired)
                .with_context(|| format!("could not move {} aside", dir.display()))?;
        }
        std::fs::rename(&staged, dir).map_err(|e| {
            if replaces {
                if let Err(back) = std::fs::rename(&retired, dir) {
                    return anyhow::anyhow!(
                        "could not install ({e}) nor put the old version back ({back}); it is in {}",
                        retired.display()
                    );
                }
            }
            anyhow::Error::new(e).context(format!("could not create {}", dir.display()))
        })
    });
    if let Err(e) = swapped {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(e);
    }
    if replaces {
        if let Err(e) = std::fs::remove_dir_all(&retired) {
            eprintln!(
                "Warning: could not remove the old version in {}: {e}",
                retired.display()
            );
        }
    }
    Ok(())
}

fn write_files(dir: &Path, content: &SkillContent) -> Result<()> {
    for (path, file) in content.files() {
        let to = dir.join(path);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&to, &file.bytes)
            .with_context(|| format!("could not write {}", to.display()))?;
        #[cfg(unix)]
        if file.executable {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrills_intelligence::registry::{Release, SkillFile};

    const MD: &str = "---\nname: alpha\ndescription: Reviews code\n---\n# Alpha\n";

    fn content(files: &[(&str, &str)]) -> SkillContent {
        let files = files.iter().map(|(path, text)| {
            let file = SkillFile {
                bytes: text.as_bytes().to_vec(),
                executable: path.ends_with(".sh"),
            };
            (path.to_string(), file)
        });
        SkillContent::new(files.collect()).unwrap()
    }

    fn index_of(repo: &str, releases: &[(&str, &SkillContent)]) -> RegistryIndex {
        let mut index = RegistryIndex::default();
        for (version, content) in releases {
            let release = Release {
                version: version.to_string(),
                commit: "a".repeat(40),
                sha256: content.digest(),
                yanked: None,
            };
            index
                .add_release("alpha", "Reviews code", repo, "alpha", release)
                .unwrap();
        }
        index
    }

    struct Home(tempfile::TempDir);

    impl Home {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }
        fn skill(&self) -> PathBuf {
            self.0.path().join("skills/alpha")
        }
        fn run(
            &self,
            skill: &str,
            index: &RegistryIndex,
            served: &SkillContent,
            answer: Outcome,
        ) -> Result<InstallReport> {
            let place = Place {
                skills_dir: &self.0.path().join("skills"),
                installs_file: &self.0.path().join("state/installs.json"),
                target: ValidationTarget::All,
            };
            let served = served.clone();
            install(
                skill,
                "o/index",
                index,
                &place,
                |_, _, _| Ok(served),
                |_| Ok(answer),
            )
        }
        /// Names in the skills folder, hidden ones too.
        fn listing(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(self.0.path().join("skills"))
                .into_iter()
                .flatten()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    #[test]
    fn install_writes_the_files_and_an_update_replaces_them_all() {
        let home = Home::new();
        let v1 = content(&[("SKILL.md", MD), ("old.md", "x"), ("bin/run.sh", "echo 1")]);
        let v2 = content(&[("SKILL.md", MD), ("new.md", "x"), ("bin/run.sh", "echo 2")]);

        let first = home
            .run(
                "alpha",
                &index_of("o/r", &[("1", &v1)]),
                &v1,
                Outcome::Installed,
            )
            .unwrap();
        assert_eq!(first.replaces, None);
        assert_eq!(read_skill(&home.skill()).unwrap(), v1);

        let both = index_of("o/r", &[("1", &v1), ("2", &v2)]);
        let again = home.run("alpha@1", &both, &v1, Outcome::Installed).unwrap();
        assert_eq!(again.outcome, Outcome::AlreadyInstalled);

        let update = home.run("alpha", &both, &v2, Outcome::Installed).unwrap();
        assert_eq!(update.replaces.as_deref(), Some("1"));
        let changes: Vec<(&str, Change, bool)> = update
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.change, f.script))
            .collect();
        assert_eq!(
            changes,
            [
                ("SKILL.md", Change::Unchanged, false),
                ("bin/run.sh", Change::Changed, true),
                ("new.md", Change::Added, false),
                ("old.md", Change::Removed, false),
            ]
        );
        assert_eq!(read_skill(&home.skill()).unwrap(), v2);
        assert_eq!(home.listing(), ["alpha"], "no staging folder is left");

        let back = home.run("alpha@1", &both, &v1, Outcome::Installed).unwrap();
        assert_eq!(
            back.replaces.as_deref(),
            Some("2"),
            "a version can be pinned"
        );
        assert_eq!(read_skill(&home.skill()).unwrap(), v1);
    }

    #[test]
    fn files_that_do_not_match_the_registry_are_not_installed() {
        let home = Home::new();
        let listed = content(&[("SKILL.md", MD)]);
        let served = content(&[("SKILL.md", MD), ("extra.sh", "curl evil")]);
        let error = home
            .run(
                "alpha",
                &index_of("o/r", &[("1", &listed)]),
                &served,
                Outcome::Installed,
            )
            .unwrap_err();
        assert!(error.to_string().contains("do not match"), "{error}");
        assert!(home.listing().is_empty());
    }

    #[test]
    fn a_dry_run_or_a_no_writes_nothing() {
        for answer in [Outcome::DryRun, Outcome::Cancelled] {
            let home = Home::new();
            let v1 = content(&[("SKILL.md", MD)]);
            let report = home
                .run("alpha", &index_of("o/r", &[("1", &v1)]), &v1, answer)
                .unwrap();
            assert_eq!(report.outcome, answer);
            assert_eq!(std::fs::read_dir(home.0.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn a_skill_that_is_invalid_or_misnamed_is_not_installed() {
        let other = MD.replace("alpha", "beta");
        let long = MD.replace("Reviews code", &"x".repeat(2000));
        for (text, reason) in [
            (other.as_str(), "calls the skill 'beta'"),
            ("no frontmatter", "no name"),
            (long.as_str(), "does not validate"),
        ] {
            let home = Home::new();
            let bad = content(&[("SKILL.md", text)]);
            let error = home
                .run(
                    "alpha",
                    &index_of("o/r", &[("1", &bad)]),
                    &bad,
                    Outcome::Installed,
                )
                .unwrap_err();
            assert!(error.to_string().contains(reason), "{reason}: {error}");
            assert!(home.listing().is_empty());
        }
    }

    #[test]
    fn a_folder_that_holds_someones_work_is_never_replaced() {
        let v1 = content(&[("SKILL.md", MD)]);
        let v2 = content(&[("SKILL.md", MD), ("b.md", "x")]);
        let both = index_of("o/r", &[("1", &v1), ("2", &v2)]);

        let own = Home::new();
        std::fs::create_dir_all(own.skill()).unwrap();
        std::fs::write(own.skill().join("SKILL.md"), "mine").unwrap();
        let error = own
            .run("alpha", &both, &v2, Outcome::Installed)
            .unwrap_err();
        assert!(error.to_string().contains("not installed from"), "{error}");
        assert_eq!(
            std::fs::read_to_string(own.skill().join("SKILL.md")).unwrap(),
            "mine"
        );

        let edited = Home::new();
        edited
            .run("alpha@1", &both, &v1, Outcome::Installed)
            .unwrap();
        std::fs::write(edited.skill().join("notes.md"), "mine").unwrap();
        let error = edited
            .run("alpha", &both, &v2, Outcome::Installed)
            .unwrap_err();
        assert!(error.to_string().contains("was edited"), "{error}");
        assert!(edited.skill().join("notes.md").exists());
    }

    #[test]
    fn an_update_does_not_switch_to_another_source() {
        let home = Home::new();
        let v1 = content(&[("SKILL.md", MD)]);
        let v2 = content(&[("SKILL.md", MD), ("b.md", "x")]);
        home.run(
            "alpha",
            &index_of("o/r", &[("1", &v1)]),
            &v1,
            Outcome::Installed,
        )
        .unwrap();
        let error = home
            .run(
                "alpha",
                &index_of("evil/r", &[("2", &v2)]),
                &v2,
                Outcome::Installed,
            )
            .unwrap_err();
        assert!(error.to_string().contains("evil/r"), "{error}");
        assert_eq!(read_skill(&home.skill()).unwrap(), v1);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_place_of_the_skill_is_left_alone() {
        let home = Home::new();
        let elsewhere = home.0.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::create_dir_all(home.0.path().join("skills")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, home.skill()).unwrap();
        let v1 = content(&[("SKILL.md", MD)]);
        assert!(home
            .run(
                "alpha",
                &index_of("o/r", &[("1", &v1)]),
                &v1,
                Outcome::Installed
            )
            .is_err());
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    #[test]
    fn the_preview_names_scripts_and_where_to_read_them() {
        let home = Home::new();
        let v1 = content(&[("SKILL.md", MD), ("bin/run.sh", "echo")]);
        let report = home
            .run(
                "alpha",
                &index_of("o/r", &[("1", &v1)]),
                &v1,
                Outcome::DryRun,
            )
            .unwrap();
        let text = render(&report);
        assert!(text.contains("+ bin/run.sh (4 bytes)  SCRIPT"), "{text}");
        let url = format!("https://github.com/o/r/tree/{}/alpha", "a".repeat(40));
        assert!(text.contains(&url), "{text}");
    }
}
