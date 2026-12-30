//! Skill marketplaces on this machine: which ones the user added, installing
//! from them, checking what was installed, and adding to an index.
//!
//! These are not Claude plugin marketplaces, which hold plugins; see ADR 0011.
//!
//! Nothing here prints or asks, so that every front end can share it. The
//! index format and the downloads are in [`skrills_intelligence::registry`].

mod install;
mod installs;
mod local;
mod marketplaces;
mod publish;

pub use install::{
    apply_all, apply_previewed, plan_install, render, Change, FileReport, Found, InstallReport,
    Outcome, Place, Plan,
};
pub use marketplaces::{
    add_marketplace, list_marketplaces, marketplaces_file, remove_marketplace, MarketplaceSummary,
    Marketplaces,
};
pub use publish::{pin, publish, PinRequest, PublishReport, PublishRequest};

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Serialize;
use skrills_intelligence::registry::{
    fetch_index_text, fetch_skill, is_valid_repo, is_valid_skill_name, RegistryIndex, SkillContent,
    INDEX_FILE,
};
use skrills_sync::{Platform, SyncEndpoint};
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
    /// `./`, unless it ends in `.toml`.
    ///
    /// # Errors
    /// `spec` is a URL or not a usable path.
    pub fn parse(spec: &str) -> Result<Self> {
        let looks_like_path =
            spec.starts_with(['.', '/', '~']) || spec.ends_with(".toml") || spec.contains('\\');
        if !looks_like_path && is_valid_repo(spec) {
            return Ok(Self::GitHub(spec.to_string()));
        }
        if spec.contains("://") {
            bail!("a marketplace is a GitHub owner/name or a local path, not a URL");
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
        RegistryIndex::parse(&self.text().await?).with_context(|| self.spec())
    }

    async fn text(&self) -> Result<String> {
        match self {
            Self::GitHub(repo) => {
                refuse_offline(&format!("read the marketplace {repo}"))?;
                fetch_index_text(repo).await
            }
            Self::File(path) => std::fs::read_to_string(path)
                .with_context(|| format!("could not read {}", path.display())),
        }
    }
}

/// A skill as a search shows it.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct FoundSkill {
    pub name: String,
    pub marketplace: String,
    pub description: String,
    pub category: Option<String>,
    pub tags: Vec<String>,
    pub repo: String,
    pub path: String,
    /// The version an install would take; absent when there is none.
    pub latest: Option<String>,
}

/// What a search found.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct SearchResult {
    /// How many skills match, shown or not.
    pub total: usize,
    pub skills: Vec<FoundSkill>,
    /// Marketplaces that could not be searched, with the reason.
    pub unavailable: std::collections::BTreeMap<String, String>,
}

/// What to search for.
#[derive(Debug, Clone, Default)]
pub struct SearchRequest {
    /// Words that all have to match; every skill when empty.
    pub query: String,
    /// Look only in this marketplace.
    pub marketplace: Option<String>,
    /// Look only in this category.
    pub category: Option<String>,
    /// Most skills to return.
    pub limit: usize,
}

/// Searches the marketplaces the user added.
///
/// # Errors
/// There is none, or none of them can be read.
pub async fn search(home: &Path, request: &SearchRequest) -> Result<SearchResult> {
    let marketplaces = Marketplaces::load(home)?;
    let selected = marketplaces.select(request.marketplace.as_deref())?;
    let count = selected.len();
    let mut skills = Vec::new();
    let mut unavailable = std::collections::BTreeMap::new();
    for (marketplace, source) in selected {
        let index = match marketplaces::load_index(marketplace, source).await {
            Ok(index) => index,
            Err(e) if count == 1 => return Err(e),
            Err(e) => {
                unavailable.insert(marketplace.to_string(), format!("{e:#}"));
                continue;
            }
        };
        let matches = index.search(&request.query);
        let in_category = matches
            .into_iter()
            .filter(|(_, entry)| request.category.is_none() || entry.category == request.category);
        skills.extend(in_category.map(|(name, entry)| FoundSkill {
            name: name.to_string(),
            marketplace: marketplace.to_string(),
            description: entry.description.clone(),
            category: entry.category.clone(),
            tags: entry.tags.clone(),
            repo: entry.repo.clone(),
            path: entry.path.clone(),
            latest: entry.latest().map(|r| r.version.clone()),
        }));
    }
    if unavailable.len() == count {
        let reasons: Vec<String> = unavailable.into_values().collect();
        bail!("no marketplace could be read: {}", reasons.join("; "));
    }
    let total = skills.len();
    skills.truncate(request.limit);
    Ok(SearchResult {
        total,
        skills,
        unavailable,
    })
}

/// Finds `skill`, written `name` or `name@marketplace`, by its exact name.
///
/// # Errors
/// No marketplace has it, or a bare name does not say which one: several have
/// it, or one that might could not be read.
pub async fn find_skill(home: &Path, skill: &str) -> Result<Found> {
    let (name, marketplace) = match skill.split_once('@') {
        Some((name, marketplace)) => (name, Some(marketplace)),
        None => (skill, None),
    };
    let marketplaces = Marketplaces::load(home)?;
    let mut found = Vec::new();
    for (marketplace, source) in marketplaces.select(marketplace)? {
        let index = marketplaces::load_index(marketplace, source)
            .await
            .with_context(|| {
                format!(
                    "cannot tell which marketplace has '{}'; name one with {}@<marketplace>",
                    name.escape_debug(),
                    name.escape_debug()
                )
            })?;
        if index.get(name).is_some() {
            found.push(Found {
                skill: name.to_string(),
                marketplace: marketplace.to_string(),
                source: source.spec(),
                index,
            });
        }
    }
    if found.len() > 1 {
        let choices: Vec<String> = found
            .iter()
            .map(|f| format!("{name}@{}", f.marketplace))
            .collect();
        bail!(
            "more than one marketplace has '{name}'; say which: {}",
            choices.join(", ")
        );
    }
    // Not a near miss: a look-alike name is how a hostile skill gets in.
    found.pop().with_context(|| {
        format!(
            "no marketplace you added has a skill named '{}'",
            name.escape_debug()
        )
    })
}

/// The index `spec` means: the name of an added marketplace, a GitHub
/// `owner/name`, or a path.
///
/// # Errors
/// It is none of these.
pub fn index_source(home: &Path, spec: &str) -> Result<Source> {
    let marketplaces = Marketplaces::load(home)?;
    if let Ok(source) = marketplaces.get(spec) {
        return Ok(source.clone());
    }
    // A bare word is more likely a mistyped name than a file.
    if is_valid_skill_name(spec) && !Path::new(spec).exists() {
        marketplaces.get(spec)?;
    }
    Source::parse(spec)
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
    /// Where installs for `target` go: a built-in CLI, or any other tool
    /// described in `~/.skrills/adapters/`.
    ///
    /// # Errors
    /// There is no such adapter, or it keeps no skills.
    pub fn for_target(home: &Path, target: &SyncEndpoint) -> Result<Self> {
        let (skills_dir, rules) = match target {
            SyncEndpoint::Builtin(platform) => (
                user_skills_dir(home, *platform),
                validation_target(*platform),
            ),
            SyncEndpoint::Custom(name) => {
                let adapter = skrills_sync::load_adapter(name, home)?;
                let dir = adapter
                    .skills_dir()
                    .with_context(|| format!("the adapter '{name}' sets no skills_dir"))?;
                (dir.to_path_buf(), ValidationTarget::All)
            }
        };
        Ok(Self {
            skills_dir,
            installs_file: installs_path(home),
            label: Some(target.to_string()),
            target: rules,
        })
    }

    /// Installs in a folder of skills given by path.
    ///
    /// # Errors
    /// The path is empty.
    pub fn for_dir(home: &Path, dir: &Path) -> Result<Self> {
        let expanded = PathBuf::from(shellexpand::tilde(&dir.to_string_lossy()).as_ref());
        Ok(Self {
            skills_dir: std::path::absolute(&expanded)
                .with_context(|| format!("'{}' is not a usable path", dir.display()))?,
            installs_file: installs_path(home),
            label: None,
            target: ValidationTarget::All,
        })
    }
}

/// `~/.skrills/registry-installs.json`.
fn installs_path(home: &Path) -> PathBuf {
    home.join(".skrills/registry-installs.json")
}

/// One installed skill, compared with its marketplace.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct InstallStatus {
    pub name: String,
    pub dir: PathBuf,
    pub marketplace: String,
    /// The CLI it was installed for; absent for a folder given by path.
    pub target: Option<String>,
    pub installed: String,
    /// The newest release, when the marketplace still has one.
    pub latest: Option<String>,
    pub status: Status,
    /// Files changed since the install.
    pub locally_modified: bool,
    /// Why the release was withdrawn, or the marketplace could not be read.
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
    /// The marketplace no longer lists the skill or the release.
    Removed,
    /// The marketplace now takes the name from another repository or folder.
    SourceChanged,
    /// The folder is gone.
    Missing,
    /// The marketplace could not be read, or was removed.
    Unknown,
}

/// Compares one install with its marketplace's index.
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
        marketplace: install.marketplace.clone(),
        target: install.target.clone(),
        installed: install.version.clone(),
        latest,
        status,
        locally_modified: state == State::Modified,
        detail,
    }
}

/// Compares every installed skill with its marketplace. It changes nothing.
///
/// # Errors
/// The record of installs or the list of marketplaces cannot be read. A
/// marketplace that cannot be read is reported on its skills instead.
pub async fn outdated(home: &Path) -> Result<Vec<InstallStatus>> {
    let installs = Installs::load(&installs_path(home))?;
    let marketplaces = Marketplaces::load(home)?;
    let mut indexes = std::collections::BTreeMap::new();
    let key = |i: &installs::Install| (i.marketplace.clone(), i.marketplace_source.clone());
    for install in installs.iter() {
        if indexes.contains_key(&key(install)) {
            continue;
        }
        let name = &install.marketplace;
        let index = match marketplaces.get(name) {
            Ok(source) if source.spec() == install.marketplace_source => {
                marketplaces::load_index(name, source).await
            }
            Ok(source) => Err(anyhow::anyhow!(
                "it came from {}, and '{name}' is now {}",
                install.marketplace_source,
                source.spec()
            )),
            Err(e) => Err(e),
        };
        indexes.insert(key(install), index);
    }
    Ok(installs
        .iter()
        .map(|install| status_of(install, &indexes[&key(install)]))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrills_intelligence::registry::{IndexDocument, Release};

    #[test]
    fn a_marketplace_is_a_repository_or_a_path() {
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
            Source::parse("some/skills.toml").unwrap(),
            Source::File(path) if path.is_absolute()
        ));
        assert!(matches!(Source::parse("./a").unwrap(), Source::File(_)));
        assert!(Source::parse("https://github.com/o/r").is_err());
    }

    fn block_on<T>(work: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(work)
    }

    /// A home with local marketplaces, each holding the named skills.
    fn home_with(marketplaces: &[(&str, &[&str])]) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        for (name, skills) in marketplaces {
            let dir = home.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            let mut text = format!(
                "name = \"{name}\"\n[defaults]\nrepo = \"o/r\"\n[categories.review]\ndescription = \"x\"\n"
            );
            for skill in *skills {
                text += &format!(
                    "[skills.{skill}]\ndescription = \"About {skill}\"\npath = \"{skill}\"\n"
                );
                if skill.starts_with("re") {
                    text += "category = \"review\"\n";
                }
            }
            std::fs::write(dir.join(INDEX_FILE), text).unwrap();
            block_on(add_marketplace(home.path(), &dir.display().to_string())).unwrap();
        }
        home
    }

    #[test]
    fn a_bare_name_must_mean_one_marketplace() {
        let home = home_with(&[("one", &["alpha", "beta"]), ("two", &["alpha"])]);
        let find = |skill| block_on(find_skill(home.path(), skill));

        assert_eq!(find("beta").unwrap().marketplace, "one");
        assert_eq!(find("alpha@two").unwrap().marketplace, "two");
        let both = find("alpha").unwrap_err().to_string();
        assert!(both.contains("alpha@one, alpha@two"), "{both}");
        assert!(find("beta@two").is_err());
        let near = find("alph").unwrap_err().to_string();
        assert!(!near.contains("alpha"), "no near miss is offered: {near}");

        std::fs::remove_file(home.path().join("two").join(INDEX_FILE)).unwrap();
        assert!(find("beta").is_err(), "two might have it as well");
        assert!(find("beta@one").is_ok());
    }

    #[test]
    fn a_search_covers_every_marketplace_it_can_read() {
        let home = home_with(&[("one", &["alpha", "review"]), ("two", &["alpha"])]);
        let run = |request: SearchRequest| block_on(search(home.path(), &request));
        let all = |query: &str| SearchRequest {
            query: query.into(),
            limit: 9,
            ..Default::default()
        };
        let found = run(all("alpha")).unwrap();
        let from: Vec<&str> = found
            .skills
            .iter()
            .map(|s| s.marketplace.as_str())
            .collect();
        assert_eq!(from, ["one", "two"]);
        let grouped = run(SearchRequest {
            category: Some("review".into()),
            ..all("")
        });
        assert_eq!(grouped.unwrap().skills[0].name, "review");
        let short = run(SearchRequest {
            limit: 1,
            ..all("")
        })
        .unwrap();
        assert_eq!((short.total, short.skills.len()), (3, 1));

        std::fs::remove_file(home.path().join("two").join(INDEX_FILE)).unwrap();
        let partial = run(all("alpha")).unwrap();
        assert_eq!(partial.skills.len(), 1);
        assert!(partial.unavailable.contains_key("two"));
        std::fs::remove_file(home.path().join("one").join(INDEX_FILE)).unwrap();
        assert!(run(all("alpha")).is_err());
    }

    #[test]
    fn any_tool_with_an_adapter_can_be_a_target() {
        let home = tempfile::tempdir().unwrap();
        let adapters = home.path().join(".skrills/adapters");
        std::fs::create_dir_all(&adapters).unwrap();
        std::fs::write(
            adapters.join("w.toml"),
            "name = \"windsurf\"\nroot = \"~/.windsurf\"\nskills_dir = \"skills\"\n",
        )
        .unwrap();
        std::fs::write(
            adapters.join("n.toml"),
            "name = \"noskills\"\nroot = \"~/.n\"\n",
        )
        .unwrap();
        let place = |name: &str| Place::for_target(home.path(), &name.parse().unwrap());
        assert_eq!(
            place("windsurf").unwrap().skills_dir,
            home.path().join(".windsurf/skills")
        );
        assert_eq!(
            place("codex").unwrap().skills_dir,
            home.path().join(".agents/skills")
        );
        assert!(place("noskills").is_err());
        assert!(place("nothing").is_err());
    }

    #[test]
    fn an_index_is_named_by_marketplace_repository_or_path() {
        let home = home_with(&[("one", &[])]);
        let source = |spec| index_source(home.path(), spec);
        assert_eq!(
            source("one").unwrap(),
            Source::File(home.path().join("one").join(INDEX_FILE))
        );
        assert_eq!(source("o/r").unwrap(), Source::GitHub("o/r".into()));
        let typo = source("onne").unwrap_err().to_string();
        assert!(typo.contains("there is one"), "{typo}");
    }

    #[test]
    fn a_removed_marketplace_leaves_its_skills_unchecked() {
        let home = home_with(&[("one", &["alpha"])]);
        let dir = home.path().join("skills/alpha");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "x").unwrap();
        let mut installs = Installs::load(&installs_path(home.path())).unwrap();
        let source = home.path().join("one").join(INDEX_FILE);
        installs.put(installs::Install {
            path: "alpha".into(),
            ..install(&dir, "one", &source.display().to_string())
        });
        installs.save(&installs_path(home.path())).unwrap();
        let check = || block_on(outdated(home.path())).unwrap().remove(0);

        assert_eq!(check().status, Status::Removed, "its release is not listed");
        remove_marketplace(home.path(), "one").unwrap();
        let after = check();
        assert_eq!(after.status, Status::Unknown);
        assert!(after.detail.unwrap().contains("no marketplace 'one'"));
        assert!(dir.join("SKILL.md").exists());
    }

    fn install(dir: &Path, marketplace: &str, source: &str) -> installs::Install {
        installs::Install {
            name: "alpha".into(),
            dir: dir.to_path_buf(),
            marketplace: marketplace.into(),
            marketplace_source: source.into(),
            target: None,
            repo: "o/r".into(),
            path: "a".into(),
            version: "1".into(),
            commit: "a".repeat(40),
            sha256: local::read_skill(dir).unwrap().digest(),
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
        let mut index = IndexDocument::parse("name = \"team\"").unwrap();
        for version in versions {
            let release = Release {
                yanked: (Some(*version) == yanked).then(|| "leaks".to_string()),
                ..release(version)
            };
            index
                .add_release("alpha", "First", repo, "a", release)
                .unwrap();
        }
        index.index().clone()
    }

    #[test]
    fn outdated_tells_each_case_apart() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("alpha");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "x").unwrap();
        let install = install(&dir, "team", "o/index");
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
        assert_eq!(status(Ok(index("o/r", &[], None))), Status::Removed);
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
