//! The files of one skill, checked before anything uses them.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

/// Most files a registry skill may have.
pub const MAX_FILES: usize = 200;
/// Largest single file, in bytes.
pub const MAX_FILE_BYTES: usize = 1024 * 1024;
/// Largest skill, in bytes.
pub const MAX_SKILL_BYTES: usize = 5 * 1024 * 1024;

const SKILL_FILE: &str = "SKILL.md";

/// Why a set of files is not a registry skill.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ContentError {
    /// A path could leave the skill's folder or hide in it.
    #[error("unusable path '{path}': {problem}")]
    Path {
        /// The path, escaped for display.
        path: String,
        /// What is wrong with it.
        problem: &'static str,
    },
    /// Two paths are one file where case does not count.
    #[error("'{0}' and '{1}' are the same file on Windows and macOS")]
    SameFile(String, String),
    /// There is no `SKILL.md` at the top.
    #[error("there is no SKILL.md in the skill's folder")]
    NoSkillFile,
    /// Too many files.
    #[error("the skill has more than {MAX_FILES} files")]
    TooManyFiles,
    /// One file is too large.
    #[error("'{0}' is larger than {MAX_FILE_BYTES} bytes")]
    FileTooLarge(String),
    /// The files together are too large.
    #[error("the skill is larger than {MAX_SKILL_BYTES} bytes")]
    TooLarge,
}

/// One file of a skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFile {
    /// What it holds.
    pub bytes: Vec<u8>,
    /// Whether the author marked it executable.
    pub executable: bool,
}

impl SkillFile {
    /// Whether an agent could run this: marked executable, starting with
    /// `#!`, or named like a script.
    pub fn is_script(&self, path: &str) -> bool {
        const SCRIPT_EXTENSIONS: [&str; 14] = [
            "sh", "bash", "zsh", "fish", "py", "rb", "pl", "js", "mjs", "cjs", "ts", "ps1", "bat",
            "cmd",
        ];
        self.executable
            || self.bytes.starts_with(b"#!")
            || path.rsplit_once('.').is_some_and(|(_, extension)| {
                SCRIPT_EXTENSIONS
                    .iter()
                    .any(|known| extension.eq_ignore_ascii_case(known))
            })
    }
}

/// The files of one skill, by `/`-separated path relative to its folder.
/// Every path stays inside the folder and the sizes are within the limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillContent {
    files: BTreeMap<String, SkillFile>,
}

impl SkillContent {
    /// Checks `files` and takes them.
    ///
    /// # Errors
    /// See [`ContentError`].
    pub fn new(files: BTreeMap<String, SkillFile>) -> Result<Self, ContentError> {
        check_listing(
            files
                .iter()
                .map(|(path, file)| (path.as_str(), file.bytes.len())),
        )?;
        Ok(Self { files })
    }

    /// The files in path order.
    pub fn files(&self) -> &BTreeMap<String, SkillFile> {
        &self.files
    }

    /// The text of `SKILL.md`, or `None` when it is not UTF-8.
    pub fn skill_md(&self) -> Option<&str> {
        std::str::from_utf8(&self.files.get(SKILL_FILE)?.bytes).ok()
    }

    /// A SHA-256 over every path and file, in lowercase hex.
    ///
    /// It is the hash of the lines `<sha256 of the file>  <path>` in byte
    /// order of the paths, so `sha256sum` can check it: `find . -type f |
    /// sed 's|^\./||' | LC_ALL=C sort | xargs -d '\n' sha256sum | sha256sum`.
    pub fn digest(&self) -> String {
        let mut whole = Sha256::new();
        for (path, file) in &self.files {
            let one = hex::encode(Sha256::digest(&file.bytes));
            whole.update(format!("{one}  {path}\n"));
        }
        hex::encode(whole.finalize())
    }
}

/// Checks paths and sizes, which are known before any file is downloaded.
pub(super) fn check_listing<'a>(
    files: impl IntoIterator<Item = (&'a str, usize)>,
) -> Result<(), ContentError> {
    let mut seen: BTreeMap<String, &str> = BTreeMap::new();
    let mut total = 0usize;
    let mut has_skill_file = false;
    for (path, size) in files {
        check_path(path)?;
        if let Some(other) = seen.insert(path.to_lowercase(), path) {
            return Err(ContentError::SameFile(other.to_string(), path.to_string()));
        }
        if seen.len() > MAX_FILES {
            return Err(ContentError::TooManyFiles);
        }
        if size > MAX_FILE_BYTES {
            return Err(ContentError::FileTooLarge(path.to_string()));
        }
        total += size;
        if total > MAX_SKILL_BYTES {
            return Err(ContentError::TooLarge);
        }
        has_skill_file |= path == SKILL_FILE;
    }
    if has_skill_file {
        Ok(())
    } else {
        Err(ContentError::NoSkillFile)
    }
}

/// Whether a part of `path` is hidden, as `.gitignore` or `.git` are.
///
/// Publishing and downloading leave these out, so that a skill can be a whole
/// repository. `..` is not hidden but wrong, and is left for the path check.
pub fn is_hidden(path: &str) -> bool {
    path.split('/')
        .any(|part| part.starts_with('.') && part != "." && part != "..")
}

/// Checks that `path` is relative, stays inside its folder, hides nothing
/// and can be created on every platform.
pub(super) fn check_path(path: &str) -> Result<(), ContentError> {
    let problem = if path.is_empty() || path.split('/').any(str::is_empty) {
        "it is absolute or has an empty part"
    } else if path.split('/').any(|part| part.starts_with('.')) {
        "hidden files and '..' are not allowed"
    } else if path
        .chars()
        .any(|c| c.is_control() || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
    {
        "it has a character that some systems do not allow"
    } else if path.split('/').any(|part| part.ends_with(['.', ' '])) {
        "a part ends in a dot or a space"
    } else {
        return Ok(());
    };
    Err(ContentError::Path {
        path: path.escape_debug().to_string(),
        problem,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(text: &str) -> SkillFile {
        SkillFile {
            bytes: text.as_bytes().to_vec(),
            executable: false,
        }
    }

    fn content(files: &[(&str, &str)]) -> Result<SkillContent, ContentError> {
        SkillContent::new(
            files
                .iter()
                .map(|(path, text)| (path.to_string(), file(text)))
                .collect(),
        )
    }

    /// The value comes from the `sha256sum` pipeline in the doc comment.
    #[test]
    fn the_digest_is_what_sha256sum_computes() {
        let skill = content(&[("SKILL.md", "alpha\n"), ("ref/a.md", "beta\n")]).unwrap();
        assert_eq!(
            skill.digest(),
            "3f3d1ac21fbce3f7c2bcf25188917f77fd25bc6d9e1c659dd5f645bf5232ed82"
        );
    }

    #[test]
    fn the_digest_changes_with_a_name_or_a_byte() {
        let base = content(&[("SKILL.md", "a"), ("b.md", "c")])
            .unwrap()
            .digest();
        let renamed = content(&[("SKILL.md", "a"), ("d.md", "c")])
            .unwrap()
            .digest();
        let edited = content(&[("SKILL.md", "a"), ("b.md", "C")])
            .unwrap()
            .digest();
        assert_ne!(base, renamed);
        assert_ne!(base, edited);
    }

    #[test]
    fn paths_that_leave_or_hide_in_the_folder_are_refused() {
        for path in [
            "../x",
            "a/../../x",
            "/etc/passwd",
            "a//b",
            ".env",
            "a/.git/config",
            "C:/x",
            "a\\b",
            "a\nb",
            "x.",
            "x ",
            "",
        ] {
            assert!(check_path(path).is_err(), "{path:?}");
        }
        for path in ["SKILL.md", "scripts/run.sh", "a b/c.md", "\u{e9}.md"] {
            assert!(check_path(path).is_ok(), "{path:?}");
        }
    }

    #[test]
    fn hidden_parts_are_told_from_parent_folders() {
        assert!(is_hidden(".gitignore") && is_hidden("a/.git/config"));
        assert!(!is_hidden("a/../b") && !is_hidden("./a") && !is_hidden("a.b/c"));
    }

    #[test]
    fn a_skill_needs_its_skill_file_at_the_top() {
        assert_eq!(
            content(&[("a/SKILL.md", "x")]),
            Err(ContentError::NoSkillFile)
        );
    }

    #[test]
    fn names_that_differ_only_in_case_are_refused() {
        let result = content(&[("SKILL.md", "x"), ("skill.md", "y")]);
        assert!(matches!(result, Err(ContentError::SameFile(..))));
    }

    #[test]
    fn the_limits_hold() {
        let listing = |count: usize, size: usize| {
            let names: Vec<String> = (0..count).map(|i| format!("{i}.md")).collect();
            check_listing(
                names
                    .iter()
                    .map(|n| (n.as_str(), size))
                    .chain([("SKILL.md", 1)]),
            )
        };
        assert_eq!(listing(MAX_FILES - 1, 1), Ok(()));
        assert_eq!(listing(MAX_FILES, 1), Err(ContentError::TooManyFiles));
        assert_eq!(listing(1, MAX_FILE_BYTES), Ok(()));
        assert!(matches!(
            listing(1, MAX_FILE_BYTES + 1),
            Err(ContentError::FileTooLarge(_))
        ));
        assert_eq!(listing(6, MAX_FILE_BYTES), Err(ContentError::TooLarge));
    }

    #[test]
    fn scripts_are_told_by_mode_first_line_or_extension() {
        assert!(file("echo").is_script("run.SH"));
        assert!(file("#!/bin/sh\n").is_script("run"));
        let executable = SkillFile {
            executable: true,
            ..file("")
        };
        assert!(executable.is_script("run"));
        assert!(!file("text").is_script("notes.md"));
    }
}
