//! Community skill registry: an index file on GitHub that names skills and
//! pins each release to a commit and a content hash.
//!
//! The index is reviewed by whoever owns its repository; the skills live in
//! their authors' repositories. A commit alone does not prove what was
//! reviewed, because GitHub serves a fork's commits under the parent's name,
//! so every install is also checked against the SHA-256 in the index.
//!
//! Nothing here writes to disk or runs what it downloads.

mod content;
mod fetch;
mod index;

pub use content::{
    is_hidden, ContentError, SkillContent, SkillFile, MAX_FILES, MAX_FILE_BYTES, MAX_SKILL_BYTES,
};
pub use fetch::{fetch_index, fetch_skill};
pub use index::{
    is_valid_repo, is_valid_skill_name, IndexError, RegistryIndex, Release, SkillEntry, INDEX_FILE,
    INDEX_FORMAT,
};
