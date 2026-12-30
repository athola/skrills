//! Where Claude Code and Codex keep their files.

use std::path::{Path, PathBuf};

/// The directories of the two CLIs whose transcripts are read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliDirs {
    /// What `~` stands for in a transcript.
    pub home: PathBuf,
    /// Claude Code's directory: `CLAUDE_CONFIG_DIR`, else `~/.claude`.
    pub claude: PathBuf,
    /// Codex's directory: `CODEX_HOME`, else `~/.codex`.
    pub codex: PathBuf,
}

impl CliDirs {
    /// The directories this process's environment selects.
    pub fn from_env(home: &Path) -> Self {
        let dir = |name| std::env::var_os(name).map(PathBuf::from);
        Self::new(home, dir("CLAUDE_CONFIG_DIR"), dir("CODEX_HOME"))
    }

    /// The lookup [`Self::from_env`] applies; an empty value counts as unset.
    pub fn new(
        home: &Path,
        claude_config_dir: Option<PathBuf>,
        codex_home: Option<PathBuf>,
    ) -> Self {
        let or_default = |dir: Option<PathBuf>, default: &str| {
            dir.filter(|dir| !dir.as_os_str().is_empty())
                .unwrap_or_else(|| home.join(default))
        };
        Self {
            home: home.to_path_buf(),
            claude: or_default(claude_config_dir, ".claude"),
            codex: or_default(codex_home, ".codex"),
        }
    }

    /// Whether `path` is on another machine, outside these directories.
    /// Looking at `\\server\share` makes Windows sign in to that server, and
    /// a transcript can hold any path. The user's own directories can be on a
    /// server too, one already signed in to.
    pub fn is_foreign_network_path(&self, path: &str) -> bool {
        is_network_path(path)
            && ![&self.home, &self.claude, &self.codex]
                .iter()
                .any(|dir| Path::new(path).starts_with(dir))
    }

    /// Where Claude Code writes its transcripts.
    pub fn claude_transcripts(&self) -> PathBuf {
        self.claude.join("projects")
    }

    /// Where Codex writes its transcripts.
    pub fn codex_transcripts(&self) -> PathBuf {
        self.codex.join("sessions")
    }
}

/// Whether `path` can name a file on another machine on Windows: it starts with
/// two separators of either kind (`\\server\share`, `//server/share`), or with
/// `\??\`, which Windows takes for the same thing (`\??\UNC\server\share`).
pub fn is_network_path(path: &str) -> bool {
    path.starts_with(r"\??\") || matches!(path.as_bytes(), [b'/' | b'\\', b'/' | b'\\', ..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_variable_replaces_its_default_and_an_empty_one_does_not() {
        let home = Path::new("/h");
        let default = CliDirs::new(home, None, Some(PathBuf::new()));
        assert_eq!(
            default.claude_transcripts(),
            Path::new("/h/.claude/projects")
        );
        assert_eq!(default.codex_transcripts(), Path::new("/h/.codex/sessions"));

        let custom = CliDirs::new(
            home,
            Some("/data/claude".into()),
            Some("/data/codex".into()),
        );
        assert_eq!(
            custom.claude_transcripts(),
            Path::new("/data/claude/projects")
        );
        assert_eq!(
            custom.codex_transcripts(),
            Path::new("/data/codex/sessions")
        );
    }

    #[test]
    fn from_env_reads_both_variables() {
        let _guard = crate::test_support::env_guard();
        let _claude = crate::test_support::set_env_var("CLAUDE_CONFIG_DIR", Some("/data/claude"));
        let _codex = crate::test_support::set_env_var("CODEX_HOME", None);
        let dirs = CliDirs::from_env(Path::new("/h"));
        assert_eq!(dirs.claude, Path::new("/data/claude"));
        assert_eq!(dirs.codex, Path::new("/h/.codex"));
    }

    #[test]
    fn a_network_path_starts_with_two_separators() {
        for path in [r"\\s\x", "//s/x", r"/\s/x", r"\/s/x", "//", r"\??\UNC\s\x"] {
            assert!(is_network_path(path), "{path}");
        }
        for path in [
            "/home/x", "~/x", "~//x", "/", "", "a//b", r"C:\x", "/é/x", r"\?x",
        ] {
            assert!(!is_network_path(path), "{path}");
        }
    }

    /// Any of the three directories can be on a server.
    #[test]
    fn the_users_own_directories_are_not_foreign() {
        let dirs = CliDirs::new(
            Path::new("//nas/me"),
            Some("//work/claude".into()),
            Some("//other/codex".into()),
        );
        for path in [
            "//nas/me/x",
            "//work/claude/skills/x",
            "//other/codex/x",
            "/x",
        ] {
            assert!(!dirs.is_foreign_network_path(path), "{path}");
        }
        for path in ["//evil/x", "//nas/you/x", r"\\evil\x"] {
            assert!(dirs.is_foreign_network_path(path), "{path}");
        }
    }
}
