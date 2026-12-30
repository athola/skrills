//! Installing a marketplace skill, in two steps: a [`Plan`] to look at, then
//! [`Plan::apply`].

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Serialize;
use skrills_intelligence::registry::{RegistryIndex, SkillContent};
use skrills_validate::{validate_skill, Severity, ValidationTarget};

use super::installs::{Install, Installs, State};
use super::local::{check_identity, read_skill};

/// What an install does, or did.
#[derive(Debug, Serialize)]
pub struct InstallReport {
    pub name: String,
    pub marketplace: String,
    /// The CLI it is for; absent for a folder given by path.
    pub target: Option<String>,
    pub version: String,
    pub source: String,
    pub commit: String,
    pub sha256: String,
    pub dir: PathBuf,
    /// The version it replaces.
    pub replaces: Option<String>,
    pub files: Vec<FileReport>,
    pub warnings: Vec<String>,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Installed,
    AlreadyInstalled,
    DryRun,
    Cancelled,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct FileReport {
    pub path: String,
    pub bytes: usize,
    /// An agent could run it.
    pub script: bool,
    pub change: Change,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Change {
    Added,
    Changed,
    Unchanged,
    Removed,
}

/// Where an install goes.
#[derive(Debug, Clone)]
pub struct Place {
    /// The folder that holds the CLI's skills.
    pub skills_dir: PathBuf,
    /// The record of installs.
    pub installs_file: PathBuf,
    /// The CLI that reads the folder; absent when it was given by path.
    pub label: Option<String>,
    /// The rules the skill must pass.
    pub target: ValidationTarget,
}

/// An install that was checked and not yet made.
#[derive(Debug)]
pub struct Plan {
    /// What it would do, to show whoever decides.
    pub report: InstallReport,
    new: Install,
    /// `None` when the same release is already there.
    content: Option<SkillContent>,
    installs_file: PathBuf,
}

impl Plan {
    /// Whether there is anything to install.
    pub fn is_needed(&self) -> bool {
        self.content.is_some()
    }

    /// Puts the skill in place.
    ///
    /// # Errors
    /// The folder changed since the plan was made, or cannot be written.
    pub fn apply(mut self) -> Result<InstallReport> {
        let Some(content) = self.content else {
            return Ok(self.report);
        };
        // Someone may have taken a while to decide.
        let mut installs = Installs::load(&self.installs_file)?;
        let old = replaceable(&self.new.dir, &installs, &self.new)?;
        if old.as_ref().map(|(install, _)| &install.version) != self.report.replaces.as_ref() {
            bail!(
                "{} changed while the install was being decided; try again",
                self.new.dir.display()
            );
        }
        put_in_place(&self.new.dir, &content, old.is_some())?;
        installs.put(self.new);
        installs.save(&self.installs_file)?;
        self.report.outcome = Outcome::Installed;
        Ok(self.report)
    }
}

/// Applies each plan in turn.
///
/// # Errors
/// As [`Plan::apply`]. The error says which installs were already made.
pub fn apply_all(plans: Vec<Plan>) -> Result<Vec<InstallReport>> {
    let mut done: Vec<InstallReport> = Vec::new();
    for plan in plans {
        let dir = plan.report.dir.clone();
        match plan.apply() {
            Ok(report) => done.push(report),
            Err(e) if done.is_empty() => return Err(e),
            Err(e) => {
                let dirs: Vec<String> = done.iter().map(|r| r.dir.display().to_string()).collect();
                return Err(e.context(format!(
                    "installed in {}, but not in {}",
                    dirs.join(", "),
                    dir.display()
                )));
            }
        }
    }
    Ok(done)
}

/// Applies `plans` if they are for the release with this hash, for a caller
/// that decided on an earlier look at them.
///
/// # Errors
/// A plan has another hash, in which case none is applied; or as
/// [`apply_all`].
pub fn apply_previewed(plans: Vec<Plan>, sha256: &str) -> Result<Vec<InstallReport>> {
    if let Some(Plan { report, .. }) = plans.iter().find(|p| p.report.sha256 != sha256) {
        bail!(
            "{} {} has sha256 {}, not the one given. Nothing was installed; preview it again",
            report.name,
            report.version,
            report.sha256
        );
    }
    apply_all(plans)
}

/// A skill in a marketplace, found and not yet downloaded.
#[derive(Debug)]
pub struct Found {
    pub(super) skill: String,
    pub(super) marketplace: String,
    pub(super) source: String,
    pub(super) index: RegistryIndex,
}

/// Downloads and checks a release, and says what installing it in each place
/// would do. It writes nothing.
///
/// # Errors
/// There is no such release, the files do not match it or do not validate, or
/// a folder holds something an install may not replace.
pub async fn plan_install(
    found: &Found,
    version: Option<&str>,
    places: &[Place],
) -> Result<Vec<Plan>> {
    plan_with(found, version, places, super::download).await
}

async fn plan_with<D, F>(
    found: &Found,
    version: Option<&str>,
    places: &[Place],
    download: D,
) -> Result<Vec<Plan>>
where
    D: Fn(String, String, String) -> F,
    F: std::future::Future<Output = Result<SkillContent>>,
{
    let mut downloaded = None;
    let mut plans: Vec<Plan> = Vec::new();
    for place in places {
        // Two CLIs can share a folder.
        if plans
            .iter()
            .all(|p| p.new.dir != place.skills_dir.join(&found.skill))
        {
            plans.push(plan_one(found, version, place, &download, &mut downloaded).await?);
        }
    }
    Ok(plans)
}

async fn plan_one<D, F>(
    found: &Found,
    version: Option<&str>,
    place: &Place,
    download: &D,
    downloaded: &mut Option<SkillContent>,
) -> Result<Plan>
where
    D: Fn(String, String, String) -> F,
    F: std::future::Future<Output = Result<SkillContent>>,
{
    let name = found.skill.as_str();
    let (entry, release) = found.index.resolve(name, version)?;
    let dir = place.skills_dir.join(name);
    let installs = Installs::load(&place.installs_file)?;
    let new = Install {
        name: name.to_string(),
        dir: dir.clone(),
        marketplace: found.marketplace.clone(),
        marketplace_source: found.source.clone(),
        target: place.label.clone(),
        repo: entry.repo.clone(),
        path: entry.path.clone(),
        version: release.version.clone(),
        commit: release.commit.clone(),
        sha256: release.sha256.clone(),
    };
    let old = replaceable(&dir, &installs, &new)?;
    let mut plan = Plan {
        report: InstallReport {
            name: new.name.clone(),
            marketplace: new.marketplace.clone(),
            target: new.target.clone(),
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
        },
        new,
        content: None,
        installs_file: place.installs_file.clone(),
    };
    let new = &plan.new;
    if old
        .as_ref()
        .is_some_and(|(o, _)| o.sha256 == new.sha256 && o.version == new.version)
    {
        return Ok(plan);
    }

    let content = match downloaded {
        Some(content) => content.clone(),
        None => {
            let files = download(new.repo.clone(), new.commit.clone(), new.path.clone()).await?;
            downloaded.insert(files).clone()
        }
    };
    let digest = content.digest();
    if digest != new.sha256 {
        bail!(
            "the files at {} do not match the marketplace: it lists {}, and they hash to {digest}. \
             Nothing was installed; tell the marketplace's owner",
            plan.report.source,
            new.sha256
        );
    }
    check_identity(name, &content)?;
    plan.report.warnings = validate(&dir, &content, place.target)?;
    plan.report.files = compare(old.as_ref().map(|(_, content)| content), &content);
    plan.report.outcome = Outcome::DryRun;
    plan.content = Some(content);
    Ok(plan)
}

/// The install that `new` may replace in `dir`, or `None` when nothing is
/// there.
///
/// # Errors
/// What is there did not come from a marketplace, was edited, or came from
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
        bail!("{shown} exists and was not installed from a marketplace. Move it away first");
    };
    if old.state() != State::Unchanged {
        bail!("{shown} was edited after it was installed. Move it away first");
    }
    if old.marketplace_source != new.marketplace_source || !old.is_from(&new.repo, &new.path) {
        bail!(
            "{shown} came from {} ({}) through {}, and this is {} ({}) through {}. If you trust \
             the new source, move the folder away first",
            old.repo,
            old.path,
            old.marketplace_source,
            new.repo,
            new.path,
            new.marketplace_source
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

/// The preview a person decides on.
pub fn render(report: &InstallReport) -> String {
    use std::fmt::Write;
    let mut text = format!(
        "{}@{} {}\n",
        report.name, report.marketplace, report.version
    );
    if let Some(replaces) = &report.replaces {
        let _ = writeln!(text, "  replaces {replaces}");
    }
    let _ = writeln!(text, "  from {}", report.source);
    let _ = writeln!(text, "  sha256 {}", report.sha256);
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
        "An agent will follow this skill, and may run its scripts. The marketplace pins the files; \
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
            // stderr is free in every transport; stdout may carry JSON-RPC.
            tracing::warn!(error = %e, dir = %retired.display(), "could not remove the old version");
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
    use skrills_intelligence::registry::{IndexDocument, Release, SkillFile};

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
        let mut index = IndexDocument::parse("name = \"team\"").unwrap();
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
        index.index().clone()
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
            let plan = self.plan(skill, index, served)?;
            if answer == Outcome::Installed {
                plan.apply()
            } else {
                Ok(plan.report)
            }
        }
        fn plan(&self, skill: &str, index: &RegistryIndex, served: &SkillContent) -> Result<Plan> {
            let served = served.clone();
            let plans =
                self.plan_in(skill, index, "o/index", &["skills"], || Ok(served.clone()))?;
            Ok(plans.into_iter().next().unwrap())
        }
        fn plan_in(
            &self,
            skill: &str,
            index: &RegistryIndex,
            source: &str,
            folders: &[&str],
            serve: impl Fn() -> Result<SkillContent>,
        ) -> Result<Vec<Plan>> {
            let places: Vec<Place> = folders
                .iter()
                .map(|folder| Place {
                    skills_dir: self.0.path().join(folder),
                    installs_file: self.0.path().join("state/installs.json"),
                    label: None,
                    target: ValidationTarget::All,
                })
                .collect();
            let (skill, version) = match skill.split_once(' ') {
                Some((skill, version)) => (skill, Some(version)),
                None => (skill, None),
            };
            let found = Found {
                skill: skill.to_string(),
                marketplace: "team".to_string(),
                source: source.to_string(),
                index: index.clone(),
            };
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(plan_with(&found, version, &places, |_, _, _| async {
                    serve()
                }))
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
        let again = home.run("alpha 1", &both, &v1, Outcome::Installed).unwrap();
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

        let back = home.run("alpha 1", &both, &v1, Outcome::Installed).unwrap();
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
    fn a_plan_that_is_not_applied_writes_nothing() {
        let home = Home::new();
        let v1 = content(&[("SKILL.md", MD)]);
        let plan = home
            .plan("alpha", &index_of("o/r", &[("1", &v1)]), &v1)
            .unwrap();
        assert!(plan.is_needed());
        assert_eq!(plan.report.outcome, Outcome::DryRun);
        drop(plan);
        assert_eq!(std::fs::read_dir(home.0.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_folder_that_appears_while_deciding_is_not_replaced() {
        let home = Home::new();
        let v1 = content(&[("SKILL.md", MD)]);
        let index = index_of("o/r", &[("1", &v1)]);
        let plan = home.plan("alpha", &index, &v1).unwrap();
        let twin = home.plan("alpha", &index, &v1).unwrap();
        plan.apply().unwrap();
        let error = twin.apply().unwrap_err();
        assert!(error.to_string().contains("changed while"), "{error}");

        let other = Home::new();
        let plan = other.plan("alpha", &index, &v1).unwrap();
        std::fs::create_dir_all(other.skill()).unwrap();
        std::fs::write(other.skill().join("mine.md"), "mine").unwrap();
        assert!(plan.apply().is_err());
        assert!(other.skill().join("mine.md").exists());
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
            .run("alpha 1", &both, &v1, Outcome::Installed)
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

    /// The same skill, served through a marketplace that took the name over.
    #[test]
    fn an_update_does_not_switch_to_another_marketplace() {
        let home = Home::new();
        let v1 = content(&[("SKILL.md", MD)]);
        let v2 = content(&[("SKILL.md", MD), ("b.md", "x")]);
        let both = index_of("o/r", &[("1", &v1), ("2", &v2)]);
        home.run("alpha 1", &both, &v1, Outcome::Installed).unwrap();
        let error = home
            .plan_in("alpha", &both, "evil/index", &["skills"], || Ok(v2.clone()))
            .unwrap_err();
        assert!(error.to_string().contains("evil/index"), "{error}");
    }

    #[test]
    fn one_download_serves_every_place_once() {
        let home = Home::new();
        let v1 = content(&[("SKILL.md", MD)]);
        let index = index_of("o/r", &[("1", &v1)]);
        let downloads = std::cell::Cell::new(0);
        let plans = home
            .plan_in("alpha", &index, "o/index", &["a", "b", "a"], || {
                downloads.set(downloads.get() + 1);
                Ok(v1.clone())
            })
            .unwrap();
        assert_eq!((plans.len(), downloads.get()), (2, 1));
        assert_eq!(apply_all(plans).unwrap().len(), 2);
        for folder in ["a", "b"] {
            let dir = home.0.path().join(folder).join("alpha");
            assert_eq!(read_skill(&dir).unwrap(), v1);
        }
    }

    #[test]
    fn only_the_release_that_was_previewed_is_installed() {
        let home = Home::new();
        let v1 = content(&[("SKILL.md", MD)]);
        let v2 = content(&[("SKILL.md", MD), ("run.sh", "x")]);
        let plan = |index: &RegistryIndex, served: &SkillContent| {
            vec![home.plan("alpha", index, served).unwrap()]
        };
        let first = index_of("o/r", &[("1", &v1)]);
        let previewed = plan(&first, &v1)[0].report.sha256.clone();

        // A release that came out after the preview.
        let newer = index_of("o/r", &[("1", &v1), ("2", &v2)]);
        let error = apply_previewed(plan(&newer, &v2), &previewed).unwrap_err();
        assert!(error.to_string().contains("preview it again"), "{error}");
        assert!(!home.skill().exists());

        apply_previewed(plan(&first, &v1), &previewed).unwrap();
        assert_eq!(read_skill(&home.skill()).unwrap(), v1);
    }

    #[test]
    fn a_failure_halfway_says_what_was_installed() {
        let home = Home::new();
        let v1 = content(&[("SKILL.md", MD)]);
        let index = index_of("o/r", &[("1", &v1)]);
        let plans = home
            .plan_in("alpha", &index, "o/index", &["a", "b"], || Ok(v1.clone()))
            .unwrap();
        std::fs::create_dir_all(home.0.path().join("b/alpha")).unwrap();
        let error = apply_all(plans).unwrap_err().to_string();
        assert!(
            error.contains("installed in") && error.contains("but not in"),
            "{error}"
        );
        assert!(home.0.path().join("a/alpha/SKILL.md").exists());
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
