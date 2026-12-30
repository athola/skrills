//! The index file: what it holds and what it may hold.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The index file's name at the root of a registry repository.
pub const INDEX_FILE: &str = "index.json";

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
    #[error("not a registry index: {0}")]
    Malformed(String),
    /// The file uses a newer format.
    #[error(
        "the index uses format {0}, and this skrills reads format {INDEX_FORMAT}; update skrills"
    )]
    UnknownFormat(u32),
    /// An entry breaks a rule.
    #[error("registry entry '{name}': {problem}")]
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
    #[error("no skill named '{0}' in the registry")]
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
    /// Every release was withdrawn.
    #[error("every release of '{0}' was withdrawn")]
    AllYanked(String),
}

/// Every skill a registry lists, by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryIndex {
    format: u32,
    skills: BTreeMap<String, SkillEntry>,
}

/// One skill. Its source is fixed for all releases, so a release cannot move
/// a trusted name to another repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillEntry {
    /// What the skill does, in one line.
    pub description: String,
    /// The GitHub repository, as `owner/name`.
    pub repo: String,
    /// The skill's folder in the repository; empty for the root.
    pub path: String,
    /// Oldest first.
    pub releases: Vec<Release>,
}

/// One immutable version of a skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

impl Default for RegistryIndex {
    fn default() -> Self {
        Self {
            format: INDEX_FORMAT,
            skills: BTreeMap::new(),
        }
    }
}

impl RegistryIndex {
    /// Reads an index and checks every entry.
    ///
    /// # Errors
    /// One bad entry refuses the whole index: names, repositories and paths
    /// end up in URLs and folder names, and descriptions in a terminal.
    pub fn parse(json: &str) -> Result<Self, IndexError> {
        #[derive(Deserialize)]
        struct Format {
            format: u32,
        }
        let malformed = |e: serde_json::Error| IndexError::Malformed(e.to_string());
        // Read first, so that a newer layout is named as such.
        let Format { format } = serde_json::from_str(json).map_err(malformed)?;
        if format != INDEX_FORMAT {
            return Err(IndexError::UnknownFormat(format));
        }
        let index: Self = serde_json::from_str(json).map_err(malformed)?;
        for (name, entry) in &index.skills {
            check_entry(name, entry)?;
        }
        Ok(index)
    }

    /// The index as the file holds it.
    pub fn to_json(&self) -> String {
        let mut json = serde_json::to_string_pretty(self).expect("an index has only string keys");
        json.push('\n');
        json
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
                .ok_or_else(|| IndexError::AllYanked(name.to_string()));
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

    /// Skills whose name or description contains every word of `query`,
    /// ignoring case; all of them for an empty query. Matches in the name
    /// come first.
    pub fn search(&self, query: &str) -> Vec<(&str, &SkillEntry)> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let mut found: Vec<(bool, &str, &SkillEntry)> = self
            .skills
            .iter()
            .filter_map(|(name, entry)| {
                let description = entry.description.to_lowercase();
                let matches = words
                    .iter()
                    .all(|w| name.contains(w) || description.contains(w));
                let in_name = words.iter().all(|w| name.contains(w));
                matches.then_some((!in_name, name.as_str(), entry))
            })
            .collect();
        found.sort_by_key(|(only_in_description, name, _)| (*only_in_description, *name));
        found
            .into_iter()
            .map(|(_, name, entry)| (name, entry))
            .collect()
    }

    /// Adds `release`, and the skill itself when the name is new.
    ///
    /// # Errors
    /// The name belongs to another source, the version exists, or the entry
    /// breaks a rule. The index is then unchanged.
    pub fn add_release(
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
                description: String::new(),
                repo: repo.to_string(),
                path: path.to_string(),
                releases: Vec::new(),
            },
        };
        entry.description = description.to_string();
        entry.releases.push(release);
        check_entry(name, &entry)?;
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

/// Whether `name` can name a registry skill: lowercase ASCII letters, digits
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

fn check_entry(name: &str, entry: &SkillEntry) -> Result<(), IndexError> {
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
    if entry.releases.is_empty() {
        return refuse("it has no release".to_string());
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
        let mut index = RegistryIndex::default();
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

    #[test]
    fn an_index_survives_being_written_and_read() {
        let index = index_with(&[("alpha", "First"), ("beta", "Second")]);
        assert_eq!(RegistryIndex::parse(&index.to_json()).unwrap(), index);
    }

    #[test]
    fn a_newer_format_is_named_even_when_its_layout_is_unknown() {
        let error = RegistryIndex::parse(r#"{"format": 2, "skills": []}"#).unwrap_err();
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
        let good = index_with(&[("alpha", "First")]).to_json();
        let sha = "a".repeat(40);
        for (from, to) in [
            ("\"alpha\"", "\"../alpha\""),
            ("First", "First\\u001b[2J"),
            ("First", "tsriF \\u202e"),
            ("\"o/r\"", "\"o/r/../x\""),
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
