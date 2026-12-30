//! The community registry commands: `search-marketplace`, `install`,
//! `outdated` and `publish`.
//!
//! They are not MCP tools. Installing adds instructions, and maybe scripts,
//! that an agent will follow, so a person looks at them first.

mod install;
mod installs;
mod local;
mod publish;

pub(crate) use install::handle_install_command;
pub(crate) use publish::handle_publish_command;

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Serialize;
use skrills_intelligence::registry::{
    fetch_index, is_valid_repo, RegistryIndex, SkillContent, INDEX_FILE,
};

use crate::cli::{OutputFormat, SearchMarketplaceArgs};
use installs::{Installs, State};

/// Where an index is read from.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    /// A GitHub repository, `owner/name`.
    GitHub(String),
    /// An index file on this machine, by absolute path.
    File(PathBuf),
}

impl Source {
    /// Reads `spec`: `owner/name`, or the path of an index file or of the
    /// directory that holds one. A path that could be either needs a leading
    /// `./`, unless it ends in `.json`.
    fn parse(spec: &str) -> Result<Self> {
        let looks_like_path =
            spec.starts_with(['.', '/', '~']) || spec.ends_with(".json") || spec.contains('\\');
        if !looks_like_path && is_valid_repo(spec) {
            return Ok(Self::GitHub(spec.to_string()));
        }
        if spec.contains("://") {
            bail!("the registry is a GitHub owner/name or a local path, not a URL");
        }
        let expanded = PathBuf::from(shellexpand::tilde(spec).as_ref());
        let path = std::path::absolute(&expanded)
            .with_context(|| format!("'{spec}' is not a usable path"))?;
        Ok(Self::File(if path.is_dir() {
            path.join(INDEX_FILE)
        } else {
            path
        }))
    }

    /// The source in the form [`parse`](Self::parse) reads back.
    fn spec(&self) -> String {
        match self {
            Self::GitHub(repo) => repo.clone(),
            Self::File(path) => path.display().to_string(),
        }
    }

    fn load(&self) -> Result<RegistryIndex> {
        match self {
            Self::GitHub(repo) => {
                refuse_offline(&format!("read the registry {repo}"))?;
                block_on(fetch_index(repo))
            }
            Self::File(path) => {
                let json = std::fs::read_to_string(path)
                    .with_context(|| format!("could not read {}", path.display()))?;
                RegistryIndex::parse(&json).with_context(|| path.display().to_string())
            }
        }
    }
}

/// The registry to use when a command needs one.
fn required_source(registry: Option<String>) -> Result<Source> {
    match registry.as_deref().map(str::trim) {
        Some(spec) if !spec.is_empty() => Source::parse(spec),
        _ => bail!(
            "no registry is set. Pass --registry or set SKRILLS_REGISTRY to a GitHub owner/name \
             that has an {INDEX_FILE}, or to the path of one"
        ),
    }
}

fn refuse_offline(what: &str) -> Result<()> {
    match skrills_state::offline_source() {
        Some(reason) => bail!("offline mode ({reason}): cannot {what}"),
        None => Ok(()),
    }
}

fn block_on<T>(work: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(work)
}

/// Downloads a skill's files, unless offline.
fn download(repo: &str, commit: &str, path: &str) -> Result<SkillContent> {
    refuse_offline(&format!("download from {repo}"))?;
    block_on(skrills_intelligence::registry::fetch_skill(
        repo, commit, path,
    ))
}

/// `~/.skrills/registry-installs.json`.
fn installs_path(home: &Path) -> PathBuf {
    home.join(".skrills/registry-installs.json")
}

#[derive(Serialize)]
struct FoundSkill<'a> {
    name: &'a str,
    description: &'a str,
    repo: &'a str,
    path: &'a str,
    /// Absent when every release was withdrawn.
    latest: Option<&'a str>,
}

/// Handle the `search-marketplace` command.
pub(crate) fn handle_search_marketplace_command(
    SearchMarketplaceArgs {
        query,
        registry,
        limit,
        format,
    }: SearchMarketplaceArgs,
) -> Result<()> {
    let source = required_source(registry)?;
    let index = source.load()?;
    let matches = index.search(&query);
    let total = matches.len();
    let found: Vec<FoundSkill> = matches
        .into_iter()
        .take(limit)
        .map(|(name, entry)| FoundSkill {
            name,
            description: &entry.description,
            repo: &entry.repo,
            path: &entry.path,
            latest: entry.latest().map(|r| r.version.as_str()),
        })
        .collect();

    if format.is_json() {
        println!("{}", serde_json::to_string_pretty(&found)?);
        return Ok(());
    }
    if found.is_empty() {
        println!("No skill in {} matches '{query}'.", source.spec());
        return Ok(());
    }
    for skill in &found {
        let version = skill.latest.unwrap_or("withdrawn");
        println!("{} {version}  ({})", skill.name, skill.repo);
        println!("    {}", skill.description);
    }
    if total > found.len() {
        println!("{} of {total} shown; raise --limit for more.", found.len());
    }
    println!("\nInstall one with `skrills install <name>`. Read it first: a listing is not a safety check.");
    Ok(())
}

/// One installed skill, compared with its registry.
#[derive(Debug, PartialEq, Eq, Serialize)]
struct InstallStatus {
    name: String,
    dir: PathBuf,
    registry: String,
    installed: String,
    /// The newest release, when the registry still has one.
    latest: Option<String>,
    status: Status,
    /// Files changed since the install.
    locally_modified: bool,
    /// Why the release was withdrawn, or the registry could not be read.
    detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Status {
    Current,
    UpdateAvailable,
    /// The installed release was withdrawn.
    Yanked,
    /// The registry no longer lists the skill or the release.
    Removed,
    /// The registry now takes the name from another repository or folder.
    SourceChanged,
    /// The folder is gone.
    Missing,
    /// The registry could not be read.
    Unknown,
}

/// Compares one install with its registry's index.
fn status_of(install: &installs::Install, index: &Result<RegistryIndex>) -> InstallStatus {
    let state = install.state();
    let mut latest = None;
    let mut detail = None;
    let status = if state == State::Missing {
        Status::Missing
    } else {
        match index {
            Err(e) => {
                detail = Some(format!("{e:#}"));
                Status::Unknown
            }
            Ok(index) => match index.get(&install.name) {
                None => Status::Removed,
                Some(entry) if !install.is_from(&entry.repo, &entry.path) => Status::SourceChanged,
                Some(entry) => {
                    latest = entry.latest().map(|r| r.version.clone());
                    match entry.release(&install.version) {
                        None => Status::Removed,
                        Some(release) if release.yanked.is_some() => {
                            detail = release.yanked.clone();
                            Status::Yanked
                        }
                        Some(_) if latest.as_ref() == Some(&install.version) => Status::Current,
                        Some(_) => Status::UpdateAvailable,
                    }
                }
            },
        }
    };
    InstallStatus {
        name: install.name.clone(),
        dir: install.dir.clone(),
        registry: install.registry.clone(),
        installed: install.version.clone(),
        latest,
        status,
        locally_modified: state == State::Modified,
        detail,
    }
}

/// Handle the `outdated` command. It changes nothing.
pub(crate) fn handle_outdated_command(format: OutputFormat) -> Result<()> {
    let installs = Installs::load(&installs_path(&skrills_state::home_dir()?))?;
    let mut indexes = std::collections::BTreeMap::new();
    let statuses: Vec<InstallStatus> = installs
        .iter()
        .map(|install| {
            let index = indexes
                .entry(install.registry.clone())
                .or_insert_with(|| Source::parse(&install.registry).and_then(|s| s.load()));
            status_of(install, index)
        })
        .collect();

    if format.is_json() {
        println!("{}", serde_json::to_string_pretty(&statuses)?);
        return Ok(());
    }
    if statuses.is_empty() {
        println!("No skill was installed from a registry.");
    }
    for s in &statuses {
        let detail = s.detail.as_deref().unwrap_or("no reason given");
        let note = match (s.status, &s.latest) {
            (Status::Current, _) => "up to date".to_string(),
            (Status::UpdateAvailable, Some(latest)) => {
                format!(
                    "{latest} is available; `skrills install {}` shows it",
                    s.name
                )
            }
            (Status::UpdateAvailable, None) => "no release is available".to_string(),
            (Status::Yanked, _) => format!("WITHDRAWN: {detail}"),
            (Status::Removed, _) => "no longer in the registry".to_string(),
            (Status::SourceChanged, _) => {
                "WARNING: the registry now takes this name from somewhere else".to_string()
            }
            (Status::Missing, _) => format!("{} is gone", s.dir.display()),
            (Status::Unknown, _) => format!("could not check: {detail}"),
        };
        let edited = if s.locally_modified {
            " (edited here)"
        } else {
            ""
        };
        println!("{} {}{edited}: {note}", s.name, s.installed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrills_intelligence::registry::Release;

    #[test]
    fn a_registry_is_a_repository_or_a_path() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().display().to_string();
        assert_eq!(
            Source::parse("owner/index").unwrap(),
            Source::GitHub("owner/index".into())
        );
        assert_eq!(
            Source::parse(&dir).unwrap(),
            Source::File(tmp.path().join(INDEX_FILE))
        );
        assert!(matches!(
            Source::parse("some/index.json").unwrap(),
            Source::File(path) if path.is_absolute()
        ));
        assert!(matches!(Source::parse("./a").unwrap(), Source::File(_)));
        assert!(Source::parse("https://github.com/o/r").is_err());
    }

    #[test]
    fn no_registry_says_how_to_set_one() {
        for registry in [None, Some(" ".to_string())] {
            let error = required_source(registry).unwrap_err().to_string();
            assert!(error.contains("SKRILLS_REGISTRY"), "{error}");
        }
    }

    fn release(version: &str) -> Release {
        Release {
            version: version.into(),
            commit: "a".repeat(40),
            sha256: "b".repeat(64),
            yanked: None,
        }
    }

    fn index(repo: &str, versions: &[&str], yanked: Option<&str>) -> RegistryIndex {
        let mut index = RegistryIndex::default();
        for version in versions {
            let release = Release {
                yanked: (Some(*version) == yanked).then(|| "leaks".to_string()),
                ..release(version)
            };
            index
                .add_release("alpha", "First", repo, "a", release)
                .unwrap();
        }
        index
    }

    #[test]
    fn outdated_tells_each_case_apart() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("alpha");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "x").unwrap();
        let install = installs::Install {
            name: "alpha".into(),
            dir: dir.clone(),
            registry: "o/index".into(),
            repo: "o/r".into(),
            path: "a".into(),
            version: "1".into(),
            commit: "a".repeat(40),
            sha256: local::read_skill(&dir).unwrap().digest(),
        };
        let status = |index| status_of(&install, &index).status;

        assert_eq!(status(Ok(index("o/r", &["1"], None))), Status::Current);
        assert_eq!(
            status(Ok(index("o/r", &["1", "2"], None))),
            Status::UpdateAvailable
        );
        assert_eq!(
            status(Ok(index("o/r", &["1", "2"], Some("2")))),
            Status::Current,
            "a withdrawn release is not an update"
        );
        assert_eq!(
            status(Ok(index("o/r", &["1", "2"], Some("1")))),
            Status::Yanked
        );
        assert_eq!(status(Ok(index("o/r", &["2"], None))), Status::Removed);
        assert_eq!(status(Ok(RegistryIndex::default())), Status::Removed);
        assert_eq!(
            status(Ok(index("evil/r", &["1"], None))),
            Status::SourceChanged
        );
        assert_eq!(status(Err(anyhow::anyhow!("down"))), Status::Unknown);

        std::fs::write(dir.join("SKILL.md"), "edited").unwrap();
        assert!(status_of(&install, &Ok(index("o/r", &["1"], None))).locally_modified);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(status(Ok(index("o/r", &["1"], None))), Status::Missing);
    }
}
