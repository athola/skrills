//! The record of what was installed from a marketplace, and from which commit.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

const FORMAT: u32 = 1;

/// Every marketplace install on this machine.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Installs {
    format: u32,
    installs: Vec<Install>,
}

/// One installed skill, with all that pins it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Install {
    pub name: String,
    pub dir: PathBuf,
    /// The marketplace's name when it was installed.
    pub marketplace: String,
    /// Where that marketplace was, since a name can be given to another.
    pub marketplace_source: String,
    /// The CLI it was installed for; absent for a folder given by path.
    pub target: Option<String>,
    pub repo: String,
    pub path: String,
    pub version: String,
    pub commit: String,
    pub sha256: String,
}

/// How an installed folder compares with what was installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Unchanged,
    Modified,
    Missing,
}

impl Install {
    pub(super) fn state(&self) -> State {
        // Of the folder itself: a link put in its place is a change.
        match std::fs::symlink_metadata(&self.dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => State::Missing,
            Ok(metadata) if metadata.is_dir() => match super::local::read_skill(&self.dir) {
                Ok(content) if content.digest() == self.sha256 => State::Unchanged,
                _ => State::Modified,
            },
            _ => State::Modified,
        }
    }

    pub(super) fn is_from(&self, repo: &str, path: &str) -> bool {
        self.repo.eq_ignore_ascii_case(repo) && self.path == path
    }
}

impl Installs {
    pub(super) fn load(file: &Path) -> Result<Self> {
        let json = match std::fs::read_to_string(file) {
            Ok(json) => json,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    format: FORMAT,
                    installs: Vec::new(),
                })
            }
            Err(e) => return Err(e).with_context(|| format!("could not read {}", file.display())),
        };
        let installs: Self = serde_json::from_str(&json)
            .with_context(|| format!("{} is damaged", file.display()))?;
        if installs.format != FORMAT {
            bail!("{} was written by a newer skrills", file.display());
        }
        Ok(installs)
    }

    pub(super) fn save(&self, file: &Path) -> Result<()> {
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("could not create {}", parent.display()))?;
        }
        let json = serde_json::to_string_pretty(self)? + "\n";
        skrills_validate::autofix::write_atomically(file, &json)
            .with_context(|| format!("could not write {}", file.display()))
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &Install> {
        self.installs.iter()
    }

    pub(super) fn at(&self, dir: &Path) -> Option<&Install> {
        self.installs.iter().find(|i| i.dir == dir)
    }

    /// Records `install` in place of any other in the same folder.
    pub(super) fn put(&mut self, install: Install) {
        self.installs.retain(|i| i.dir != install.dir);
        self.installs.push(install);
        self.installs.sort_by(|a, b| a.dir.cmp(&b.dir));
    }
}
