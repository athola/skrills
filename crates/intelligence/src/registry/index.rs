//! The index file: what it holds and what it may hold.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The index file's name at the root of a marketplace.
pub const INDEX_FILE: &str = "skills.toml";

/// The index format this version reads and writes.
pub const INDEX_FORMAT: u32 = 1;

const MAX_NAME_CHARS: usize = 64;
const MAX_VERSION_CHARS: usize = 64;
const MAX_TEXT_CHARS: usize = 1024;

/// Why an index, or a change to one, was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum IndexError {
    /// The file is not an index.
    #[error("not a skill index: {0}")]
    Malformed(String),
    /// The file uses a newer format.
    #[error(
        "the index uses format {0}, and this skrills reads format {INDEX_FORMAT}; update skrills"
    )]
    UnknownFormat(u32),
    /// The index says something about itself that breaks a rule.
    #[error("skill index: {0}")]
    InvalidHeader(String),
    /// An entry breaks a rule.
    #[error("skill '{name}' in the index: {problem}")]
    InvalidEntry {
        /// The skill name the entry is under, escaped for display.
        name: String,
        /// The rule it breaks.
        problem: String,
    },
    /// The name already belongs to a skill from somewhere else.
    #[error("'{name}' is already registered from {repo} ({path}); choose another name")]
    NameTaken {
        /// The skill name.
        name: String,
        /// The repository that holds it.
        repo: String,
        /// Its folder there.
        path: String,
    },
    /// The version exists; a release never changes.
    #[error("'{name}' already has a version {version}; a release never changes, so publish a new version")]
    VersionExists {
        /// The skill name.
        name: String,
        /// The version.
        version: String,
    },
    /// No skill has this exact name.
    #[error("no skill named '{0}' in the index")]
    UnknownSkill(String),
    /// The skill has no such version.
    #[error("'{name}' has no version {version}")]
    UnknownVersion {
        /// The skill name.
        name: String,
        /// The version asked for.
        version: String,
    },
    /// The release was withdrawn.
    #[error("'{name}' {version} was withdrawn: {reason}")]
    Yanked {
        /// The skill name.
        name: String,
        /// The version.
        version: String,
        /// Why.
        reason: String,
    },
    /// The index lists the skill without saying which files it means.
    #[error("'{0}' has no release to install; whoever keeps the index adds one with `skrills marketplace pin {0}`")]
    NoRelease(String),
    /// The file is laid out in a way that cannot be edited in place.
    #[error("could not add to the index without rewriting it: {0}")]
    NotEditable(String),
    /// Every release was withdrawn.
    #[error("every release of '{0}' was withdrawn")]
    AllYanked(String),
}

/// Every skill a marketplace lists, by name.
///
/// [`parse`](Self::parse) is the only way to build one, so every value has
/// passed the checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryIndex {
    name: String,
    description: Option<String>,
    owner: Option<Owner>,
    default_repo: Option<String>,
    categories: BTreeMap<String, Category>,
    skills: BTreeMap<String, SkillEntry>,
}

/// Who keeps an index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    /// A person or team.
    pub name: String,
    /// Where to reach them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// Their page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// A group of skills.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Category {
    /// What belongs in it.
    pub description: String,
}

/// One skill. Its source is fixed for all releases, so a release cannot move
/// a trusted name to another repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkillEntry {
    /// What the skill does, in one line.
    pub description: String,
    /// One of the index's categories.
    pub category: Option<String>,
    /// Words to find it by.
    pub tags: Vec<String>,
    /// The GitHub repository, as `owner/name`.
    pub repo: String,
    /// The skill's folder in the repository; empty for the root.
    pub path: String,
    /// Oldest first. Without one the skill is listed and cannot be installed.
    pub releases: Vec<Release>,
}

/// The file as written, before defaults are filled in.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawIndex {
    #[serde(rename = "format")]
    _format: Option<u32>,
    name: String,
    description: Option<String>,
    owner: Option<Owner>,
    #[serde(default)]
    defaults: RawDefaults,
    #[serde(default)]
    categories: BTreeMap<String, Category>,
    #[serde(default)]
    skills: BTreeMap<String, RawSkill>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDefaults {
    repo: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSkill {
    description: String,
    category: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    repo: Option<String>,
    path: String,
    #[serde(default)]
    releases: Vec<Release>,
}

/// One immutable version of a skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    /// The version, unique within the skill.
    pub version: String,
    /// The full commit SHA the files come from.
    pub commit: String,
    /// [`SkillContent::digest`](super::SkillContent::digest) of the files.
    pub sha256: String,
    /// Why the release was withdrawn, if it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yanked: Option<String>,
}

impl RegistryIndex {
    /// Reads an index and checks every entry. The one line
    /// `name = "my-skills"` is a complete, empty index.
    ///
    /// # Errors
    /// One bad entry refuses the whole index: names, repositories and paths
    /// end up in URLs and folder names, and descriptions in a terminal. A key
    /// that is not known is an error too, so that a typo is noticed.
    pub fn parse(text: &str) -> Result<Self, IndexError> {
        #[derive(Deserialize)]
        struct Format {
            #[serde(default = "first_format")]
            format: u32,
        }
        fn first_format() -> u32 {
            INDEX_FORMAT
        }
        let malformed = |e: toml::de::Error| {
            let line = e
                .span()
                .and_then(|span| text.get(..span.start))
                .map(|before| format!("line {}: ", before.matches('\n').count() + 1));
            // The message alone: the full error quotes the file.
            let message = e.message().escape_debug();
            IndexError::Malformed(format!("{}{message}", line.unwrap_or_default()))
        };
        // Read first, so that a newer layout is named as such.
        let Format { format } = toml::from_str(text).map_err(malformed)?;
        if format != INDEX_FORMAT {
            return Err(IndexError::UnknownFormat(format));
        }
        let raw: RawIndex = toml::from_str(text).map_err(malformed)?;
        check_header(&raw)?;
        let mut skills = BTreeMap::new();
        for (name, skill) in raw.skills {
            let Some(repo) = skill.repo.or_else(|| raw.defaults.repo.clone()) else {
                return Err(IndexError::InvalidEntry {
                    name: name.escape_debug().to_string(),
                    problem: "it needs a repo, or the index a [defaults] repo".to_string(),
                });
            };
            let entry = SkillEntry {
                description: skill.description,
                category: skill.category,
                tags: skill.tags,
                repo,
                path: if skill.path == "." {
                    String::new()
                } else {
                    skill.path
                },
                releases: skill.releases,
            };
            check_entry(&name, &entry, &raw.categories)?;
            skills.insert(name, entry);
        }
        Ok(Self {
            name: raw.name,
            description: raw.description,
            owner: raw.owner,
            default_repo: raw.defaults.repo,
            categories: raw.categories,
            skills,
        })
    }

    /// What the marketplace is called, by its own word.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What it is for.
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// Who keeps it.
    pub fn owner(&self) -> Option<&Owner> {
        self.owner.as_ref()
    }

    /// The repository of skills that name none.
    pub fn default_repo(&self) -> Option<&str> {
        self.default_repo.as_deref()
    }

    /// The groups skills are in.
    pub fn categories(&self) -> &BTreeMap<String, Category> {
        &self.categories
    }

    /// Every skill, by name.
    pub fn skills(&self) -> &BTreeMap<String, SkillEntry> {
        &self.skills
    }

    /// The skill with exactly this name. A near miss is not offered: a
    /// look-alike name is how a hostile skill gets installed.
    pub fn get(&self, name: &str) -> Option<&SkillEntry> {
        self.skills.get(name)
    }

    /// The skill and the release to install: `version`, or the newest that
    /// was not withdrawn.
    ///
    /// # Errors
    /// The name or version does not exist, or was withdrawn.
    pub fn resolve(
        &self,
        name: &str,
        version: Option<&str>,
    ) -> Result<(&SkillEntry, &Release), IndexError> {
        let entry = self
            .get(name)
            .ok_or_else(|| IndexError::UnknownSkill(name.escape_debug().to_string()))?;
        let Some(version) = version else {
            return entry
                .latest()
                .map(|release| (entry, release))
                .ok_or_else(|| match entry.releases.is_empty() {
                    true => IndexError::NoRelease(name.to_string()),
                    false => IndexError::AllYanked(name.to_string()),
                });
        };
        let release = entry
            .release(version)
            .ok_or_else(|| IndexError::UnknownVersion {
                name: name.to_string(),
                version: version.escape_debug().to_string(),
            })?;
        match &release.yanked {
            Some(reason) => Err(IndexError::Yanked {
                name: name.to_string(),
                version: version.to_string(),
                reason: reason.clone(),
            }),
            None => Ok((entry, release)),
        }
    }

    /// Skills whose name, description, category or tags contain every word of
    /// `query`, ignoring case; all of them for an empty query. Matches in the name
    /// come first.
    pub fn search(&self, query: &str) -> Vec<(&str, &SkillEntry)> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let mut found: Vec<(bool, &str, &SkillEntry)> = self
            .skills
            .iter()
            .filter_map(|(name, entry)| {
                let description = entry.description.to_lowercase();
                let labels = || entry.category.iter().chain(&entry.tags);
                let matches = words.iter().all(|w| {
                    name.contains(w)
                        || description.contains(w)
                        || labels().any(|label| label.contains(w))
                });
                let in_name = words.iter().all(|w| name.contains(w));
                matches.then_some((!in_name, name.as_str(), entry))
            })
            .collect();
        found.sort_by_key(|(not_in_name, name, _)| (*not_in_name, *name));
        found
            .into_iter()
            .map(|(_, name, entry)| (name, entry))
            .collect()
    }

    /// Adds `release`, and the skill itself when the name is new. A
    /// description the index already has is kept: it is its keeper's text.
    ///
    /// # Errors
    /// The name belongs to another source, the version exists, or the entry
    /// breaks a rule. The index is then unchanged.
    pub(super) fn add_release(
        &mut self,
        name: &str,
        description: &str,
        repo: &str,
        path: &str,
        release: Release,
    ) -> Result<(), IndexError> {
        let mut entry = match self.skills.get(name) {
            Some(known) if !known.repo.eq_ignore_ascii_case(repo) || known.path != path => {
                return Err(IndexError::NameTaken {
                    name: name.to_string(),
                    repo: known.repo.clone(),
                    path: known.path.clone(),
                });
            }
            Some(known) if known.release(&release.version).is_some() => {
                return Err(IndexError::VersionExists {
                    name: name.to_string(),
                    version: release.version,
                });
            }
            Some(known) => known.clone(),
            None => SkillEntry {
                description: description.to_string(),
                category: None,
                tags: Vec::new(),
                repo: repo.to_string(),
                path: path.to_string(),
                releases: Vec::new(),
            },
        };
        entry.releases.push(release);
        check_entry(name, &entry, &self.categories)?;
        self.skills.insert(name.to_string(), entry);
        Ok(())
    }
}

impl SkillEntry {
    /// The newest release that was not withdrawn.
    pub fn latest(&self) -> Option<&Release> {
        self.releases.iter().rev().find(|r| r.yanked.is_none())
    }

    /// The release with exactly this version.
    pub fn release(&self, version: &str) -> Option<&Release> {
        self.releases.iter().find(|r| r.version == version)
    }
}

/// Whether `name` can name a skill or a marketplace: lowercase ASCII letters, digits
/// and single hyphens. It becomes a folder name on every platform, and no two
/// names may look alike through case or script.
pub fn is_valid_skill_name(name: &str) -> bool {
    const WINDOWS_DEVICES: [&str; 4] = ["con", "prn", "aux", "nul"];
    let is_numbered_device = name.len() == 4
        && (name.starts_with("com") || name.starts_with("lpt"))
        && name.ends_with(|c: char| c.is_ascii_digit());
    name.len() <= MAX_NAME_CHARS
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
        && !WINDOWS_DEVICES.contains(&name)
        && !is_numbered_device
}

/// Whether `repo` is a GitHub `owner/name`.
pub fn is_valid_repo(repo: &str) -> bool {
    let is_part = |part: &str| {
        !part.is_empty()
            && part.len() <= 100
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    repo.split_once('/')
        .is_some_and(|(owner, name)| is_part(owner) && is_part(name))
}

fn is_lower_hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Text shown in a terminal: one line, no control or direction-changing
/// characters.
fn is_plain_line(text: &str, max_chars: usize) -> bool {
    let reorders = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    !text.trim().is_empty()
        && text.chars().count() <= max_chars
        && !text.chars().any(|c| c.is_control() || reorders(c))
}

fn check_header(raw: &RawIndex) -> Result<(), IndexError> {
    let refuse = |problem: String| Err(IndexError::InvalidHeader(problem));
    if !is_valid_skill_name(&raw.name) {
        return refuse(format!(
            "its name must be at most {MAX_NAME_CHARS} lowercase letters, digits and single hyphens"
        ));
    }
    let owner = raw.owner.iter();
    let texts = owner
        .flat_map(|o| [Some(&o.name), o.email.as_ref(), o.url.as_ref()])
        .chain([raw.description.as_ref()])
        .chain(raw.categories.values().map(|c| Some(&c.description)))
        .flatten();
    for text in texts {
        if !is_plain_line(text, MAX_TEXT_CHARS) {
            return refuse(format!(
                "'{}' must be one line of at most {MAX_TEXT_CHARS} characters",
                text.escape_debug()
            ));
        }
    }
    if let Some(name) = raw.categories.keys().find(|c| !is_valid_skill_name(c)) {
        return refuse(format!(
            "category '{}' must be lowercase letters, digits and single hyphens",
            name.escape_debug()
        ));
    }
    if raw
        .defaults
        .repo
        .as_deref()
        .is_some_and(|r| !is_valid_repo(r))
    {
        return refuse("the default repo must be a GitHub owner/name".to_string());
    }
    Ok(())
}

fn check_entry(
    name: &str,
    entry: &SkillEntry,
    categories: &BTreeMap<String, Category>,
) -> Result<(), IndexError> {
    let refuse = |problem: String| {
        Err(IndexError::InvalidEntry {
            name: name.escape_debug().to_string(),
            problem,
        })
    };
    if !is_valid_skill_name(name) {
        return refuse(format!(
            "the name must be at most {MAX_NAME_CHARS} lowercase letters, digits and single hyphens"
        ));
    }
    if !is_plain_line(&entry.description, MAX_TEXT_CHARS) {
        return refuse(format!(
            "the description must be one line of at most {MAX_TEXT_CHARS} characters"
        ));
    }
    if !is_valid_repo(&entry.repo) {
        return refuse("the repository must be a GitHub owner/name".to_string());
    }
    if !entry.path.is_empty() {
        if let Err(e) = super::content::check_path(&entry.path) {
            return refuse(format!("the path is not usable: {e}"));
        }
    }
    if let Some(category) = &entry.category {
        if !categories.contains_key(category) {
            return refuse(format!(
                "its category '{}' is not in the index's [categories]",
                category.escape_debug()
            ));
        }
    }
    if let Some(tag) = entry.tags.iter().find(|t| !is_valid_skill_name(t)) {
        return refuse(format!(
            "tag '{}' must be lowercase letters, digits and single hyphens",
            tag.escape_debug()
        ));
    }
    let mut versions = std::collections::HashSet::new();
    for release in &entry.releases {
        let version = release.version.escape_debug();
        if !is_plain_line(&release.version, MAX_VERSION_CHARS)
            || release.version.contains(char::is_whitespace)
        {
            return refuse(format!("version '{version}' is not one short word"));
        }
        if !versions.insert(&release.version) {
            return refuse(format!("version '{version}' is listed twice"));
        }
        if !is_lower_hex(&release.commit, 40) {
            return refuse(format!("version '{version}' needs a full commit SHA"));
        }
        if !is_lower_hex(&release.sha256, 64) {
            return refuse(format!("version '{version}' needs a SHA-256"));
        }
        if release
            .yanked
            .as_deref()
            .is_some_and(|reason| !is_plain_line(reason, MAX_TEXT_CHARS))
        {
            return refuse(format!("version '{version}' needs a one-line yank reason"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(version: &str) -> Release {
        Release {
            version: version.to_string(),
            commit: "a".repeat(40),
            sha256: "b".repeat(64),
            yanked: None,
        }
    }

    fn index_with(names: &[(&str, &str)]) -> RegistryIndex {
        let mut index = RegistryIndex::parse("name = \"team\"").unwrap();
        for (name, description) in names {
            index
                .add_release(
                    name,
                    description,
                    "o/r",
                    &format!("skills/{name}"),
                    release("1.0.0"),
                )
                .unwrap();
        }
        index
    }

    const ORGANIZED: &str = r#"
name = "team"
description = "What we use"

[owner]
name = "The team"

[defaults]
repo = "o/r"

[categories.review]
description = "Reading code"

[skills.alpha]
description = "First"
category = "review"
tags = ["rust"]
path = "skills/alpha"
releases = [{ version = "1.0.0", commit = "COMMIT", sha256 = "SHA256" }]

[skills.whole]
description = "Second"
repo = "p/q"
path = "."
"#;

    fn organized() -> String {
        ORGANIZED
            .replace("COMMIT", &"a".repeat(40))
            .replace("SHA256", &"b".repeat(64))
    }

    #[test]
    fn an_organized_index_fills_in_defaults() {
        let index = RegistryIndex::parse(&organized()).unwrap();
        assert_eq!(index.name(), "team");
        assert_eq!(index.categories()["review"].description, "Reading code");
        let alpha = index.get("alpha").unwrap();
        assert_eq!(
            (alpha.repo.as_str(), alpha.path.as_str()),
            ("o/r", "skills/alpha")
        );
        assert_eq!(alpha.category.as_deref(), Some("review"));
        let whole = index.get("whole").unwrap();
        assert_eq!((whole.repo.as_str(), whole.path.as_str()), ("p/q", ""));
    }

    #[test]
    fn a_skill_nobody_pinned_is_listed_and_not_installable() {
        let index = RegistryIndex::parse(&organized()).unwrap();
        assert_eq!(index.search("second").len(), 1);
        assert_eq!(
            index.resolve("whole", None).unwrap_err(),
            IndexError::NoRelease("whole".into())
        );
    }

    #[test]
    fn a_mistake_in_a_hand_written_index_is_named_with_its_line() {
        for (from, to, reason) in [
            ("category = \"review\"", "category = \"reveiw\"", "reveiw"),
            (
                "tags = [\"rust\"]",
                "tag = [\"rust\"]",
                "line 17: unknown field",
            ),
            ("repo = \"o/r\"\n", "", "needs a repo"),
            ("[\"rust\"]", "[\"Rust!\"]", "tag 'Rust!'"),
            ("name = \"team\"", "name = \"My Team\"", "its name must be"),
            ("What we use", "a\\u001b[2J", "one line"),
        ] {
            let bad = organized().replacen(from, to, 1);
            assert_ne!(bad, organized(), "{from}");
            let error = RegistryIndex::parse(&bad).unwrap_err().to_string();
            assert!(error.contains(reason), "{reason}: {error}");
        }
    }

    #[test]
    fn a_newer_format_is_named_even_when_its_layout_is_unknown() {
        let error = RegistryIndex::parse("format = 2\nskills = []").unwrap_err();
        assert_eq!(error, IndexError::UnknownFormat(2));
    }

    #[test]
    fn names_that_are_unsafe_or_look_alike_are_refused() {
        for name in [
            "",
            "..",
            "a/b",
            "A",
            "a--b",
            "-a",
            "a-",
            "a_b",
            "a b",
            "p\u{0430}y",
            "con",
            "com1",
        ] {
            assert!(!is_valid_skill_name(name), "{name:?}");
        }
        for name in ["a", "code-review", "v2-tools", "com10", "console"] {
            assert!(is_valid_skill_name(name), "{name:?}");
        }
        assert!(!is_valid_skill_name(&"a".repeat(65)));
    }

    #[test]
    fn repositories_must_be_owner_and_name() {
        for repo in [
            "",
            "o",
            "o/",
            "/r",
            "o/r/x",
            "o/..",
            "o/r?x",
            "https://github.com/o/r",
        ] {
            assert!(!is_valid_repo(repo), "{repo:?}");
        }
        assert!(is_valid_repo("athola/skrills"));
    }

    /// Each field that reaches a URL, a folder name or a terminal.
    #[test]
    fn one_bad_entry_refuses_the_index() {
        let good = organized();
        let sha = "a".repeat(40);
        for (from, to) in [
            ("skills.alpha", "skills.\"../alpha\""),
            ("First", "First\\u001b[2J"),
            ("First", "tsriF \\u202e"),
            ("\"p/q\"", "\"p/q/../x\""),
            ("skills/alpha", "../alpha"),
            ("skills/alpha", "/etc"),
            (sha.as_str(), "main"),
            (&"b".repeat(64), "b"),
            ("1.0.0", "1 0"),
        ] {
            let bad = good.replace(from, to);
            assert_ne!(bad, good, "{from}");
            assert!(
                matches!(
                    RegistryIndex::parse(&bad),
                    Err(IndexError::InvalidEntry { .. })
                ),
                "{from} -> {to}"
            );
        }
    }

    #[test]
    fn resolve_takes_the_newest_release_that_was_not_withdrawn() {
        let mut index = index_with(&[("alpha", "First")]);
        for version in ["1.1.0", "1.2.0"] {
            index
                .add_release("alpha", "First", "o/r", "skills/alpha", release(version))
                .unwrap();
        }
        index.skills.get_mut("alpha").unwrap().releases[2].yanked = Some("leaks".into());

        assert_eq!(index.resolve("alpha", None).unwrap().1.version, "1.1.0");
        assert_eq!(
            index.resolve("alpha", Some("1.0.0")).unwrap().1.version,
            "1.0.0"
        );
        assert!(matches!(
            index.resolve("alpha", Some("1.2.0")),
            Err(IndexError::Yanked { reason, .. }) if reason == "leaks"
        ));
        assert!(matches!(
            index.resolve("alpha", Some("9")),
            Err(IndexError::UnknownVersion { .. })
        ));
        assert!(matches!(
            index.resolve("alph", None),
            Err(IndexError::UnknownSkill(_))
        ));
    }

    #[test]
    fn a_name_stays_with_its_source_and_a_version_never_changes() {
        let mut index = index_with(&[("alpha", "First")]);
        let before = index.clone();
        let other_repo = index.add_release("alpha", "x", "evil/r", "skills/alpha", release("2"));
        assert!(matches!(other_repo, Err(IndexError::NameTaken { .. })));
        let other_path = index.add_release("alpha", "x", "o/r", "elsewhere", release("2"));
        assert!(matches!(other_path, Err(IndexError::NameTaken { .. })));
        let again = index.add_release("alpha", "x", "o/r", "skills/alpha", release("1.0.0"));
        assert!(matches!(again, Err(IndexError::VersionExists { .. })));
        assert_eq!(index, before);
    }

    #[test]
    fn search_wants_every_word_and_puts_name_matches_first() {
        let index = index_with(&[
            ("alpha", "Helps review Rust code"),
            ("review", "Reads a diff"),
            ("zeta", "Unrelated"),
        ]);
        let names = |query: &str| -> Vec<String> {
            let found = index.search(query);
            found
                .into_iter()
                .map(|(name, _)| name.to_string())
                .collect()
        };
        assert_eq!(names("Review"), ["review", "alpha"]);
        assert_eq!(names("review rust"), ["alpha"]);
        assert_eq!(names(""), ["alpha", "review", "zeta"]);
        assert!(names("nothing").is_empty());
    }
}
