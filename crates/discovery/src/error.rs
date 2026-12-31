//! Structured error type for the discovery crate.

use std::io;
use std::path::PathBuf;

/// Errors that may arise from filesystem discovery and metadata parsing.
#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    /// An agent file could not be read.
    #[error("I/O error reading {}: {source}", path.display())]
    Io {
        /// The file that could not be read.
        path: PathBuf,
        /// Why.
        source: io::Error,
    },

    /// The YAML frontmatter of an agent file failed to parse.
    #[error("Invalid YAML frontmatter in {}: {source}", path.display())]
    InvalidYaml {
        /// The file the frontmatter is in.
        path: PathBuf,
        /// What the parser objected to.
        source: serde_norway::Error,
    },
}
