//! The community skill registry on this machine: installing from an index,
//! checking what was installed, and adding to an index.
//!
//! Nothing here prints or asks, so that every front end can share it. The
//! index format and the downloads are in [`skrills_intelligence::registry`].

mod install;
mod installs;
mod local;
mod publish;

pub use install::{plan_install, render, Change, FileReport, InstallReport, Outcome, Place, Plan};
pub use publish::{publish, PublishReport, PublishRequest};

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Serialize;
use skrills_intelligence::registry::{
    fetch_index, fetch_skill, is_valid_repo, RegistryIndex, SkillContent, INDEX_FILE,
};
use skrills_sync::Platform;
use skrills_validate::ValidationTarget;

use installs::{Installs, State};

/// Where an index is read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A GitHub repository, `owner/name`.
    GitHub(String),
    /// An index file on this machine, by absolute path.
    File(PathBuf),
}

impl Source {
    /// Reads `spec`: `owner/name`, or the path of an index file or of the
    /// directory that holds one. A path that could be either needs a leading
    /// `./`, unless it ends in `.json`.
    ///
    /// # Errors
    /// `spec` is a URL or not a usable path.
    pub fn parse(spec: &str) -> Result<Self> {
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
    pub fn spec(&self) -> String {
        match self {
            Self::GitHub(repo) => repo.clone(),
            Self::File(path) => path.display().to_string(),
        }
    }

    /// Reads the index.
    ///
    /// # Errors
    /// It is not there, breaks a rule, or is remote while offline.
    pub async fn load(&self) -> Result<RegistryIndex> {
        match self {
            Self::GitHub(repo) => {
                refuse_offline(&format!("read the registry {repo}"))?;
                fetch_index(repo).await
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
///
/// # Errors
/// None is named, or its name is not usable.
pub fn required_source(registry: Option<String>) -> Result<Source> {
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

/// Downloads a skill's files, unless offline.
async fn download(repo: String, commit: String, path: String) -> Result<SkillContent> {
    refuse_offline(&format!("download from {repo}"))?;
    fetch_skill(&repo, &commit, &path).await
}

/// Where `target` loads a user's skills from; the paths discovery scans.
pub fn user_skills_dir(home: &Path, target: Platform) -> PathBuf {
    match target {
        Platform::Claude => home.join(".claude/skills"),
        // Codex loads user skills from ~/.agents/skills.
        Platform::Codex => home.join(".agents/skills"),
        // COPILOT_HOME, then an XDG copilot directory, then ~/.copilot: the
        // lookup sync and setup use, so a new skill lands where Copilot CLI
        // reads.
        Platform::Copilot => {
            use skrills_sync::adapters::traits::AgentAdapter;
            skrills_sync::CopilotAdapter::new()
                .map(|adapter| adapter.config_root().join("skills"))
                .unwrap_or_else(|_| home.join(".copilot/skills"))
        }
        Platform::Cursor => home.join(".cursor/skills"),
    }
}

/// The validator to prove a skill against. Cursor has none of its own and
/// reads the same fields, so it gets the strictest check.
pub fn validation_target(target: Platform) -> ValidationTarget {
    match target {
        Platform::Claude => ValidationTarget::Claude,
        Platform::Codex => ValidationTarget::Codex,
        Platform::Copilot => ValidationTarget::Copilot,
        Platform::Cursor => ValidationTarget::All,
    }
}

impl Place {
    /// Where installs for `target` go.
    pub fn for_platform(home: &Path, target: Platform) -> Self {
        Self {
            skills_dir: user_skills_dir(home, target),
            installs_file: installs_path(home),
            target: validation_target(target),
        }
    }
}

/// `~/.skrills/registry-installs.json`.
fn installs_path(home: &Path) -> PathBuf {
    home.join(".skrills/registry-installs.json")
}

/// One installed skill, compared with its registry.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct InstallStatus {
    pub name: String,
    pub dir: PathBuf,
    pub registry: String,
    pub installed: String,
    /// The newest release, when the registry still has one.
    pub latest: Option<String>,
    pub status: Status,
    /// Files changed since the install.
    pub locally_modified: bool,
    /// Why the release was withdrawn, or the registry could not be read.
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    /// The newest release is installed.
    Current,
    /// A newer release exists.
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

/// Compares every registry install on this machine with its registry. It
/// changes nothing.
///
/// # Errors
/// The record of installs cannot be read. A registry that cannot be read is
/// reported on its skills instead.
pub async fn outdated(home: &Path) -> Result<Vec<InstallStatus>> {
    let installs = Installs::load(&installs_path(home))?;
    let mut indexes = std::collections::BTreeMap::new();
    for install in installs.iter() {
        if !indexes.contains_key(&install.registry) {
            let index = match Source::parse(&install.registry) {
                Ok(source) => source.load().await,
                Err(e) => Err(e),
            };
            indexes.insert(install.registry.clone(), index);
        }
    }
    Ok(installs
        .iter()
        .map(|install| status_of(install, &indexes[&install.registry]))
        .collect())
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
