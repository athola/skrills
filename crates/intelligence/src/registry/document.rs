//! Changing an index file without losing its comments and order.

use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, TableLike, Value};

use super::index::{IndexError, RegistryIndex, Release};

/// An index file being edited: its text and what the text means.
#[derive(Debug, Clone)]
pub struct IndexDocument {
    text: DocumentMut,
    index: RegistryIndex,
}

impl IndexDocument {
    /// Reads an index file to edit.
    ///
    /// # Errors
    /// As [`RegistryIndex::parse`].
    pub fn parse(text: &str) -> Result<Self, IndexError> {
        let index = RegistryIndex::parse(text)?;
        let text = text
            .parse()
            .map_err(|e: toml_edit::TomlError| IndexError::Malformed(e.message().to_string()))?;
        Ok(Self { text, index })
    }

    /// What the file says now.
    pub fn index(&self) -> &RegistryIndex {
        &self.index
    }

    /// Adds `release`, and the skill itself when the name is new. A
    /// description the index already has is kept.
    ///
    /// # Errors
    /// The name belongs to another source, the version exists, or the entry
    /// breaks a rule. Nothing is then changed.
    pub fn add_release(
        &mut self,
        name: &str,
        description: &str,
        repo: &str,
        path: &str,
        release: Release,
    ) -> Result<(), IndexError> {
        let mut index = self.index.clone();
        index.add_release(name, description, repo, path, release.clone())?;

        let mut text = self.text.clone();
        let odd = |what: &str| IndexError::NotEditable(format!("{what} is not a table"));
        let skills = text
            .entry("skills")
            .or_insert_with(|| {
                let mut table = Table::new();
                // No bare `[skills]` line above the first skill.
                table.set_implicit(true);
                Item::Table(table)
            })
            .as_table_like_mut()
            .ok_or_else(|| odd("skills"))?;
        if !skills.contains_key(name) {
            let mut skill = Table::new();
            skill["description"] = toml_edit::value(description);
            if index.default_repo() != Some(repo) {
                skill["repo"] = toml_edit::value(repo);
            }
            skill["path"] = toml_edit::value(if path.is_empty() { "." } else { path });
            skills.insert(name, Item::Table(skill));
        }
        let skill = skills.get_mut(name).ok_or_else(|| odd(name))?;
        push_release(skill, &release).ok_or_else(|| odd(name))?;

        // The text is what others will read, so it has to say the same.
        if RegistryIndex::parse(&text.to_string()).as_ref() != Ok(&index) {
            return Err(IndexError::NotEditable(format!(
                "the entry for '{name}' is laid out in an unusual way"
            )));
        }
        *self = Self { text, index };
        Ok(())
    }
}

impl std::fmt::Display for IndexDocument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.text.fmt(f)
    }
}

/// Appends in the style the skill already uses. `None` when it has none.
fn push_release(skill: &mut Item, release: &Release) -> Option<()> {
    let is_inline = skill.is_inline_table();
    let skill = skill.as_table_like_mut()?;
    if skill.get("releases").is_none() {
        let empty = if is_inline {
            Item::Value(Value::Array(Array::new()))
        } else {
            Item::ArrayOfTables(ArrayOfTables::new())
        };
        skill.insert("releases", empty);
    }
    match skill.get_mut("releases")? {
        Item::ArrayOfTables(releases) => {
            let mut table = Table::new();
            fill(&mut table, release);
            releases.push(table);
        }
        Item::Value(Value::Array(releases)) => {
            let mut table = InlineTable::new();
            fill(&mut table, release);
            releases.push(table);
        }
        _ => return None,
    }
    Some(())
}

fn fill(table: &mut dyn TableLike, release: &Release) {
    table.insert("version", toml_edit::value(&release.version));
    table.insert("commit", toml_edit::value(&release.commit));
    table.insert("sha256", toml_edit::value(&release.sha256));
    if let Some(reason) = &release.yanked {
        table.insert("yanked", toml_edit::value(reason));
    }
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

    const ORGANIZED: &str = "\
# Reviewed on Mondays.
name = \"team\"

[defaults]
repo = \"o/r\"

# Zeta first: it is the one people ask for.
[skills.zeta]
description = \"Ours\" # short on purpose
path = \"skills/zeta\"

[skills.beta]
description = \"Second\"
path = \"skills/beta\"
";

    #[test]
    fn a_release_is_added_and_the_rest_of_the_file_stays() {
        let mut document = IndexDocument::parse(ORGANIZED).unwrap();
        for version in ["1", "2"] {
            document
                .add_release("zeta", "Theirs", "o/r", "skills/zeta", release(version))
                .unwrap();
        }
        let text = document.to_string();

        let kept: Vec<&str> = text
            .lines()
            .filter(|line| ORGANIZED.lines().any(|before| before == *line))
            .filter(|line| !line.is_empty())
            .collect();
        let before: Vec<&str> = ORGANIZED.lines().filter(|l| !l.is_empty()).collect();
        assert_eq!(kept, before, "{text}");
        assert!(
            text.find("[[skills.zeta.releases]]") < text.find("[skills.beta]"),
            "a release stays with its skill: {text}"
        );
        let index = RegistryIndex::parse(&text).unwrap();
        assert_eq!(index.resolve("zeta", None).unwrap().1.version, "2");
        assert_eq!(index.get("zeta").unwrap().description, "Ours");
    }

    #[test]
    fn a_new_skill_names_its_repository_only_when_it_has_to() {
        let mut document = IndexDocument::parse(ORGANIZED).unwrap();
        document
            .add_release("gamma", "Third", "o/r", "", release("1"))
            .unwrap();
        document
            .add_release("delta", "Fourth", "p/q", "d", release("1"))
            .unwrap();
        let text = document.to_string();
        let gamma = &text[text.find("[skills.gamma]").unwrap()..];
        let (gamma, delta) = gamma.split_once("[skills.delta]").unwrap();
        assert!(!gamma.contains("repo ="), "{text}");
        assert!(gamma.contains("path = \".\""), "{text}");
        assert!(delta.contains("repo = \"p/q\""), "{text}");
        assert!(!text.contains("[skills]\n"), "{text}");
    }

    #[test]
    fn every_way_to_write_a_skill_can_be_added_to() {
        for skills in [
            "",
            "[skills]\nalpha = { description = \"x\", repo = \"o/r\", path = \"a\" }\n",
            "[skills.alpha]\ndescription = \"x\"\nrepo = \"o/r\"\npath = \"a\"\nreleases = []\n",
            "skills.alpha.description = \"x\"\nskills.alpha.repo = \"o/r\"\nskills.alpha.path = \"a\"\n",
            "skills = { alpha = { description = \"x\", repo = \"o/r\", path = \"a\" } }\n",
        ] {
            let mut document = IndexDocument::parse(&format!("name = \"t\"\n{skills}")).unwrap();
            document
                .add_release("alpha", "x", "o/r", "a", release("1"))
                .unwrap_or_else(|e| panic!("{skills}: {e}"));
            let again = IndexDocument::parse(&document.to_string()).unwrap();
            assert!(again.index().resolve("alpha", None).is_ok(), "{document}");
        }
    }

    #[test]
    fn a_refused_release_changes_nothing() {
        let mut document = IndexDocument::parse(ORGANIZED).unwrap();
        assert!(document
            .add_release("zeta", "x", "evil/r", "skills/zeta", release("1"))
            .is_err());
        assert_eq!(document.to_string(), ORGANIZED);
    }
}
