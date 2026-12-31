//! Shared test utilities for skrills crates.
//!
//! This crate provides common test fixtures and utilities used across
//! multiple crates in the skrills workspace.

pub mod cold_window_fixtures;

use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard};

/// Serialize tests that mutate process-global state (env vars, cwd, etc).
///
/// Acquire this guard at the start of any test that modifies environment
/// variables to prevent race conditions between parallel tests.
pub fn env_guard() -> MutexGuard<'static, ()> {
    static TEST_SERIAL: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
    TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// RAII guard for environment variables - restores original value on drop.
pub struct EnvVarGuard {
    key: &'static str,
    /// `OsString`, not `String`: a non-UTF-8 original must be restored, not
    /// removed.
    previous: Option<std::ffi::OsString>,
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        if let Some(v) = &self.previous {
            std::env::set_var(self.key, v);
        } else {
            std::env::remove_var(self.key);
        }
    }
}

/// Set an environment variable and return a guard that restores the original on drop.
///
/// # Example
/// ```
/// let _guard = skrills_test_utils::set_env_var("MY_VAR", Some("value"));
/// // MY_VAR is set to "value"
/// // When _guard drops, MY_VAR is restored to its original value
/// ```
pub fn set_env_var(key: &'static str, value: Option<&str>) -> EnvVarGuard {
    let previous = std::env::var_os(key);
    if let Some(val) = value {
        std::env::set_var(key, val);
    } else {
        std::env::remove_var(key);
    }
    EnvVarGuard { key, previous }
}

/// A temporary, empty `HOME` for one test, with the lock of [`env_guard`] held
/// as long as it lives. The variables that move a client's files out of `HOME`
/// are unset, so nothing reaches the developer's own.
///
/// Do not call [`env_guard`] while holding one: the lock is not reentrant.
pub struct TempHome {
    // Dropped in this order: the variables are restored before the directory
    // they name is deleted, and both before another test may look.
    _vars: Vec<EnvVarGuard>,
    dir: tempfile::TempDir,
    _lock: MutexGuard<'static, ()>,
}

impl TempHome {
    pub fn new() -> Self {
        let lock = env_guard();
        let dir = tempfile::tempdir().expect("create a temporary HOME");
        let home = dir.path().to_str().expect("a UTF-8 temporary directory");
        let mut vars = vec![set_env_var("HOME", Some(home))];
        for name in [
            "XDG_CONFIG_HOME",
            "COPILOT_HOME",
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "SKRILLS_CACHE_PATH",
        ] {
            vars.push(set_env_var(name, None));
        }
        Self {
            _vars: vars,
            dir,
            _lock: lock,
        }
    }

    pub fn path(&self) -> &std::path::Path {
        self.dir.path()
    }
}

impl Default for TempHome {
    fn default() -> Self {
        Self::new()
    }
}

/// Standard test fixture with pre-created directory structure.
///
/// Holds the tempdir and provides access to common paths.
/// The tempdir is automatically cleaned up when this struct is dropped.
pub struct TestFixture {
    pub tempdir: tempfile::TempDir,
    /// Path to ~/.claude/skills in the temp environment
    pub claude_skills: PathBuf,
    /// Path to ~/.codex/skills in the temp environment
    pub codex_skills: PathBuf,
    /// Path to ~/.copilot/skills in the temp environment
    pub copilot_skills: PathBuf,
}

impl TestFixture {
    /// Create a new test fixture with the standard directory structure.
    ///
    /// Creates:
    /// - `$HOME/.claude/skills/`
    /// - `$HOME/.codex/skills/`
    /// - `$HOME/.copilot/skills/`
    ///
    /// Does NOT set HOME env var - use `home_guard()` for that.
    pub fn new() -> std::io::Result<Self> {
        let tempdir = tempfile::tempdir()?;
        let claude_skills = tempdir.path().join(".claude/skills");
        let codex_skills = tempdir.path().join(".codex/skills");
        let copilot_skills = tempdir.path().join(".copilot/skills");

        std::fs::create_dir_all(&claude_skills)?;
        std::fs::create_dir_all(&codex_skills)?;
        std::fs::create_dir_all(&copilot_skills)?;

        Ok(Self {
            tempdir,
            claude_skills,
            codex_skills,
            copilot_skills,
        })
    }

    /// Get the path that should be set as HOME.
    pub fn home_path(&self) -> &std::path::Path {
        self.tempdir.path()
    }

    /// Create an RAII guard that sets HOME to this fixture's temp directory.
    pub fn home_guard(&self) -> EnvVarGuard {
        set_env_var("HOME", Some(self.home_path().to_str().unwrap()))
    }

    /// Create a minimal skill in the Claude skills directory.
    ///
    /// Returns the path to the skill directory.
    pub fn create_skill(&self, name: &str, content: &str) -> std::io::Result<PathBuf> {
        let skill_dir = self.claude_skills.join(name);
        std::fs::create_dir_all(&skill_dir)?;
        std::fs::write(skill_dir.join("SKILL.md"), content)?;
        Ok(skill_dir)
    }

    /// Create a skill with standard frontmatter.
    pub fn create_skill_with_frontmatter(
        &self,
        name: &str,
        description: &str,
        body: &str,
    ) -> std::io::Result<PathBuf> {
        let skill = skill_md(name, description, body);
        self.create_skill(name, &skill)
    }
}

/// Build the standard `---\nname: ...\ndescription: ...\n---\nBODY` SKILL.md
/// string for tests that need the frontmatter blob in memory rather than
/// written to disk. Use [`TestFixture::create_skill_with_frontmatter`] when
/// the test needs a real file.
///
/// # Example
/// ```
/// use skrills_test_utils::skill_md;
/// let s = skill_md("foo", "demo", "# Body");
/// assert!(s.starts_with("---\nname: foo\n"));
/// assert!(s.ends_with("# Body"));
/// ```
pub fn skill_md(name: &str, description: &str, body: &str) -> String {
    format!(
        "---\nname: {}\ndescription: {}\n---\n{}",
        name, description, body
    )
}

/// Runs `body` and returns everything it logged on this thread, at every level.
///
/// The subscriber is thread-local, so tests that run in parallel do not see
/// each other's lines. Work `body` hands to another thread is not captured.
pub fn capture_logs(body: impl FnOnce()) -> String {
    #[derive(Clone, Default)]
    struct Buffer(std::sync::Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    // With one subscriber registered, tracing asks the thread that reaches a
    // line first whether anyone wants it, and remembers the answer for all. A
    // test with no subscriber would then switch the line off for this one. Two
    // that stay registered make it ask every subscriber.
    static OTHERS: std::sync::OnceLock<[tracing::Dispatch; 2]> = std::sync::OnceLock::new();
    OTHERS.get_or_init(|| {
        [(); 2].map(|()| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new()))
    });

    let buffer = Buffer::default();
    let writer = buffer.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, body);
    let bytes = buffer.0.lock().unwrap().clone();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Writes an executable script to be exec'd by a test.
///
/// Another process does the writing: a file this one held open for
/// writing can be inherited by a child another test thread forks at that
/// moment, and exec'ing it then fails with "Text file busy" (ETXTBSY).
#[cfg(unix)]
pub fn write_executable(path: &std::path::Path, body: &str) {
    let status = std::process::Command::new("/bin/sh")
        .args(["-c", "printf %s \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .arg(body)
        .status()
        .unwrap();
    assert!(status.success(), "writing {}", path.display());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line that another thread reached first, with no subscriber of its
    /// own, was dropped for the whole process.
    #[test]
    fn a_line_another_thread_logged_first_is_still_captured() {
        fn line() {
            tracing::warn!("shared line");
        }
        let logs = capture_logs(|| {
            std::thread::spawn(line).join().unwrap();
            line();
        });
        assert_eq!(logs.matches("shared line").count(), 1, "{logs}");
    }

    /// Without another process doing the writing, a few of these runs fail
    /// with "Text file busy".
    #[cfg(unix)]
    #[test]
    fn a_written_program_runs_while_other_threads_start_programs() {
        let dir = tempfile::tempdir().unwrap();
        let run = |name: String| {
            let program = dir.path().join(name);
            for _ in 0..50 {
                write_executable(&program, "#!/bin/sh\nexit 7\n");
                let status = std::process::Command::new(&program).status().unwrap();
                assert_eq!(status.code(), Some(7));
            }
        };
        std::thread::scope(|scope| {
            for thread in 0..8 {
                let run = &run;
                scope.spawn(move || run(format!("p{thread}")));
            }
        });
    }

    #[test]
    fn test_env_guard_serializes_tests() {
        // Simply verify we can acquire the guard
        let _g = env_guard();
        // Guard should drop cleanly
    }

    #[test]
    fn test_set_env_var_sets_and_restores() {
        let _g = env_guard();

        // Use a unique key to avoid conflicts
        const KEY: &str = "SKRILLS_TEST_UTILS_TEST_VAR";

        // Ensure clean state
        std::env::remove_var(KEY);

        {
            let _guard = set_env_var(KEY, Some("test_value"));
            assert_eq!(std::env::var(KEY).ok(), Some("test_value".to_string()));
        }
        // After guard drops, should be restored (removed since it didn't exist)
        assert!(std::env::var(KEY).is_err());
    }

    #[test]
    fn test_set_env_var_restores_previous_value() {
        let _g = env_guard();

        const KEY: &str = "SKRILLS_TEST_RESTORE_VAR";
        std::env::set_var(KEY, "original");

        {
            let _guard = set_env_var(KEY, Some("changed"));
            assert_eq!(std::env::var(KEY).ok(), Some("changed".to_string()));
        }
        // After guard drops, should restore original
        assert_eq!(std::env::var(KEY).ok(), Some("original".to_string()));

        // Cleanup
        std::env::remove_var(KEY);
    }

    #[test]
    fn test_set_env_var_removes_when_none() {
        let _g = env_guard();

        const KEY: &str = "SKRILLS_TEST_REMOVE_VAR";
        std::env::set_var(KEY, "exists");

        {
            let _guard = set_env_var(KEY, None);
            assert!(std::env::var(KEY).is_err());
        }
        // After guard drops, original value restored
        assert_eq!(std::env::var(KEY).ok(), Some("exists".to_string()));

        // Cleanup
        std::env::remove_var(KEY);
    }

    #[test]
    fn temp_home_is_restored_before_its_directory_goes() {
        let home = TempHome::new();
        let path = home.path().to_path_buf();
        assert_eq!(std::env::var_os("HOME").as_deref(), Some(path.as_os_str()));
        assert_eq!(std::env::var_os("COPILOT_HOME"), None);
        drop(home);

        let _lock = env_guard();
        assert_ne!(std::env::var_os("HOME").as_deref(), Some(path.as_os_str()));
        assert!(!path.exists());
    }

    #[test]
    fn test_fixture_creates_directories() {
        let fixture = TestFixture::new().expect("fixture creation");
        assert!(fixture.claude_skills.exists());
        assert!(fixture.codex_skills.exists());
        assert!(fixture.copilot_skills.exists());
        assert!(fixture.claude_skills.is_dir());
        assert!(fixture.codex_skills.is_dir());
        assert!(fixture.copilot_skills.is_dir());
    }

    #[test]
    fn test_fixture_home_path() {
        let fixture = TestFixture::new().expect("fixture creation");
        let home = fixture.home_path();
        assert!(home.exists());
        assert!(home.join(".claude/skills").exists());
        assert!(home.join(".copilot/skills").exists());
    }

    #[test]
    fn test_fixture_create_skill() {
        let fixture = TestFixture::new().expect("fixture creation");
        let skill_dir = fixture
            .create_skill("test-skill", "# Test\nContent here")
            .expect("create skill");

        assert!(skill_dir.exists());
        assert!(skill_dir.join("SKILL.md").exists());

        let content = std::fs::read_to_string(skill_dir.join("SKILL.md")).unwrap();
        assert!(content.contains("Content here"));
    }

    #[test]
    fn test_fixture_create_skill_with_frontmatter() {
        let fixture = TestFixture::new().expect("fixture creation");
        let skill_dir = fixture
            .create_skill_with_frontmatter("fm-skill", "A test skill", "Body content")
            .expect("create skill");

        let content = std::fs::read_to_string(skill_dir.join("SKILL.md")).unwrap();
        assert!(content.contains("name: fm-skill"));
        assert!(content.contains("description: A test skill"));
        assert!(content.contains("Body content"));
    }

    #[test]
    fn test_fixture_home_guard() {
        let _g = env_guard();
        let fixture = TestFixture::new().expect("fixture creation");

        let original_home = std::env::var("HOME").ok();
        {
            let _home_guard = fixture.home_guard();
            let new_home = std::env::var("HOME").unwrap();
            assert_eq!(new_home, fixture.home_path().to_str().unwrap());
        }
        // Restored after guard drops
        assert_eq!(std::env::var("HOME").ok(), original_home);
    }

    #[cfg(unix)]
    #[test]
    fn set_env_var_restores_a_non_utf8_original() {
        use std::os::unix::ffi::OsStrExt;
        let _guard = env_guard();
        let original = std::ffi::OsStr::from_bytes(b"caf\xe9");
        std::env::set_var("SKRILLS_TEST_NON_UTF8", original);
        {
            let _var = set_env_var("SKRILLS_TEST_NON_UTF8", Some("plain"));
        }
        assert_eq!(
            std::env::var_os("SKRILLS_TEST_NON_UTF8").as_deref(),
            Some(original)
        );
        std::env::remove_var("SKRILLS_TEST_NON_UTF8");
    }
}
