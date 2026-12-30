//! The marketplaces a user added, in `~/.skrills/marketplaces.toml`.
//!
//! This list decides whose skills can be installed, so only the user changes
//! it: with the CLI or an editor, and never through the MCP server.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use skrills_intelligence::registry::{is_valid_skill_name, RegistryIndex};
use toml_edit::{DocumentMut, Item, Table};

use super::Source;

/// Every marketplace the user added, by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marketplaces(BTreeMap<String, Source>);

/// `~/.skrills/marketplaces.toml`.
pub fn marketplaces_file(home: &Path) -> PathBuf {
    home.join(".skrills/marketplaces.toml")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default)]
    marketplaces: BTreeMap<String, RawMarketplace>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMarketplace {
    source: String,
}

impl Marketplaces {
    /// Reads the list; a missing file is an empty one.
    ///
    /// # Errors
    /// The file cannot be read or has a mistake in it.
    pub fn load(home: &Path) -> Result<Self> {
        let file = marketplaces_file(home);
        Self::parse(&read(&file)?).with_context(|| file.display().to_string())
    }

    fn parse(text: &str) -> Result<Self> {
        let raw: RawFile = toml::from_str(text).map_err(|e| anyhow!("{}", e.message()))?;
        let mut list = BTreeMap::new();
        for (name, RawMarketplace { source }) in raw.marketplaces {
            if !is_valid_skill_name(&name) {
                bail!(
                    "'{}' cannot name a marketplace: use lowercase letters, digits and single hyphens",
                    name.escape_debug()
                );
            }
            let parsed = Source::parse(&source)?;
            // It would depend on where skrills is run.
            if matches!(parsed, Source::File(_))
                && !Path::new(shellexpand::tilde(&source).as_ref()).is_absolute()
            {
                bail!("the source of '{name}' must be a GitHub owner/name, or a path that starts at / or ~");
            }
            list.insert(name, parsed);
        }
        Ok(Self(list))
    }

    /// The source of the marketplace called `name`.
    ///
    /// # Errors
    /// The user did not add it.
    pub fn get(&self, name: &str) -> Result<&Source> {
        self.0.get(name).ok_or_else(|| {
            let known: Vec<&str> = self.0.keys().map(String::as_str).collect();
            anyhow!(
                "no marketplace '{}' was added; {}",
                name.escape_debug(),
                if known.is_empty() {
                    "add one with `skrills marketplace add <owner/name or path>`".to_string()
                } else {
                    format!("there is {}", known.join(", "))
                }
            )
        })
    }

    /// The marketplaces to look in: the one called `name`, or all.
    ///
    /// # Errors
    /// There is no such marketplace, or none at all.
    pub fn select(&self, name: Option<&str>) -> Result<Vec<(&str, &Source)>> {
        if let Some(name) = name {
            let source = self.get(name)?;
            let (name, _) = self.0.get_key_value(name).context("just found")?;
            return Ok(vec![(name.as_str(), source)]);
        }
        if self.0.is_empty() {
            bail!("no marketplace was added; add one with `skrills marketplace add <owner/name or path>`");
        }
        Ok(self.iter().collect())
    }

    /// Every marketplace, by name.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Source)> {
        self.0.iter().map(|(name, source)| (name.as_str(), source))
    }
}

fn read(file: &Path) -> Result<String> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e).with_context(|| format!("could not read {}", file.display())),
    }
}

/// Reads the index of an added marketplace.
///
/// # Errors
/// As [`Source::load`], or the index now goes by another name, so the user
/// should look at it again.
pub async fn load_index(name: &str, source: &Source) -> Result<RegistryIndex> {
    let index = source
        .load()
        .await
        .with_context(|| format!("marketplace '{name}'"))?;
    if index.name() != name {
        bail!(
            "the marketplace added as '{name}' now calls itself '{}'; remove it and add it again if you still trust it",
            index.name()
        );
    }
    Ok(index)
}

/// A marketplace, for a listing.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct MarketplaceSummary {
    /// Its name.
    pub name: String,
    /// GitHub `owner/name`, or the path of the index.
    pub source: String,
    /// What it says it is for.
    pub description: Option<String>,
    /// How many skills it lists; absent when it could not be read.
    pub skills: Option<usize>,
    /// Its categories, with what belongs in each.
    pub categories: BTreeMap<String, String>,
    /// Why it could not be read.
    pub error: Option<String>,
}

impl MarketplaceSummary {
    fn new(name: &str, source: &Source, index: Result<&RegistryIndex, String>) -> Self {
        let (index, error) = match index {
            Ok(index) => (Some(index), None),
            Err(e) => (None, Some(e)),
        };
        Self {
            name: name.to_string(),
            source: source.spec(),
            description: index.and_then(|i| i.description()).map(String::from),
            skills: index.map(|i| i.skills().len()),
            categories: index
                .into_iter()
                .flat_map(|i| i.categories())
                .map(|(name, category)| (name.clone(), category.description.clone()))
                .collect(),
            error,
        }
    }
}

/// Every marketplace the user added. One that cannot be read says why.
///
/// # Errors
/// The list itself cannot be read.
pub async fn list_marketplaces(home: &Path) -> Result<Vec<MarketplaceSummary>> {
    let mut summaries = Vec::new();
    for (name, source) in Marketplaces::load(home)?.iter() {
        let index = load_index(name, source).await;
        let index = index.as_ref().map_err(|e| format!("{e:#}"));
        summaries.push(MarketplaceSummary::new(name, source, index));
    }
    Ok(summaries)
}

/// Adds the marketplace at `spec` under the name its index gives.
///
/// # Errors
/// It has no usable index, or the name belongs to another source. A name is
/// what `skill@marketplace` trusts, so it does not change hands quietly.
pub async fn add_marketplace(home: &Path, spec: &str) -> Result<MarketplaceSummary> {
    let source = Source::parse(spec)?;
    let index = source.load().await?;
    let name = index.name();
    let known = Marketplaces::load(home)?;
    match known.0.get(name) {
        Some(other) if *other != source => bail!(
            "'{name}' is already the marketplace at {}; `skrills marketplace remove {name}` first if you want this one instead",
            other.spec()
        ),
        Some(_) => {}
        None => edit(home, |list| {
            let mut entry = Table::new();
            entry["source"] = toml_edit::value(source.spec());
            list.insert(name, Item::Table(entry));
        })?,
    }
    Ok(MarketplaceSummary::new(name, &source, Ok(&index)))
}

/// Forgets a marketplace and returns its source. Skills installed from it
/// stay: they may have been edited, and they are the user's now.
///
/// # Errors
/// There is no such marketplace.
pub fn remove_marketplace(home: &Path, name: &str) -> Result<Source> {
    let source = Marketplaces::load(home)?.get(name)?.clone();
    edit(home, |list| {
        list.remove(name);
    })?;
    Ok(source)
}

/// Changes the list in its file, keeping the user's comments.
fn edit(home: &Path, change: impl FnOnce(&mut dyn toml_edit::TableLike)) -> Result<()> {
    let file = marketplaces_file(home);
    let mut text: DocumentMut = read(&file)?
        .parse()
        .map_err(|e: toml_edit::TomlError| anyhow!("{}: {}", file.display(), e.message()))?;
    let list = text
        .entry("marketplaces")
        .or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_like_mut()
        .with_context(|| format!("{}: marketplaces is not a table", file.display()))?;
    change(list);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("could not create {}", parent.display()))?;
    }
    skrills_validate::autofix::write_atomically(&file, &text.to_string())
        .with_context(|| format!("could not write {}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block_on<T>(work: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(work)
    }

    fn index_at(home: &Path, folder: &str, name: &str) -> String {
        let dir = home.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("skills.toml"), format!("name = \"{name}\"\n")).unwrap();
        dir.display().to_string()
    }

    #[test]
    fn a_marketplace_is_added_under_its_own_name_and_removed() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let file = marketplaces_file(home);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            "# mine\n[marketplaces.other] # keep\nsource = \"o/r\"\n",
        )
        .unwrap();
        let spec = index_at(home, "a", "team");

        assert_eq!(block_on(add_marketplace(home, &spec)).unwrap().name, "team");
        block_on(add_marketplace(home, &spec)).expect("adding it again is fine");
        let names: Vec<String> = Marketplaces::load(home)
            .unwrap()
            .iter()
            .map(|(name, _)| name.to_string())
            .collect();
        assert_eq!(names, ["other", "team"]);

        remove_marketplace(home, "team").unwrap();
        assert!(remove_marketplace(home, "team").is_err());
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "# mine\n[marketplaces.other] # keep\nsource = \"o/r\"\n"
        );
    }

    #[test]
    fn a_name_does_not_move_to_another_source() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let first = index_at(home, "a", "team");
        let second = index_at(home, "b", "team");
        block_on(add_marketplace(home, &first)).unwrap();
        let error = block_on(add_marketplace(home, &second)).unwrap_err();
        assert!(error.to_string().contains("already"), "{error}");

        index_at(home, "a", "renamed");
        let listed = block_on(list_marketplaces(home)).unwrap();
        let error = listed[0].error.as_deref().unwrap();
        assert!(error.contains("calls itself 'renamed'"), "{error}");
    }

    #[test]
    fn a_mistake_in_the_list_is_an_error() {
        for (text, reason) in [
            ("[marketplaces.a]\nsorce = \"o/r\"", "sorce"),
            ("[marketplaces.a]\nsource = \"./here\"", "starts at"),
            ("[marketplaces.\"A b\"]\nsource = \"o/r\"", "cannot name"),
            ("[marketplaces.a]\nsource = \"https://x.y/z\"", "not a URL"),
        ] {
            let error = format!("{:#}", Marketplaces::parse(text).unwrap_err());
            assert!(error.contains(reason), "{reason}: {error}");
        }
        assert_eq!(Marketplaces::parse("").unwrap(), Marketplaces::default());
    }
}
