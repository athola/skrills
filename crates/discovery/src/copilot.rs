//! Where Copilot CLI keeps its files.

use std::path::{Path, PathBuf};

/// The directory Copilot CLI reads: `COPILOT_HOME`, else `.copilot` under
/// `home` (docs.github.com/en/copilot/reference/copilot-cli-reference/cli-config-dir-reference).
///
/// An existing XDG `copilot` directory is kept so earlier syncs are not
/// orphaned. On macOS only an explicit `XDG_CONFIG_HOME` counts:
/// `dirs::config_dir()` is `~/Library/Application Support` there, which
/// Copilot never reads.
pub fn copilot_config_root(home: &Path) -> PathBuf {
    let non_empty = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let xdg_dir = match non_empty("XDG_CONFIG_HOME") {
        Some(dir) => Some(PathBuf::from(dir)),
        None if cfg!(target_os = "macos") => None,
        None => dirs::config_dir(),
    }
    .map(|dir| dir.join("copilot"));
    choose_copilot_root(non_empty("COPILOT_HOME").map(PathBuf::from), xdg_dir, home)
}

/// The lookup [`copilot_config_root`] applies, without reading the environment.
pub fn choose_copilot_root(
    copilot_home: Option<PathBuf>,
    xdg_dir: Option<PathBuf>,
    home: &Path,
) -> PathBuf {
    if let Some(dir) = copilot_home {
        return dir;
    }
    match xdg_dir {
        Some(dir) if dir.exists() => dir,
        _ => home.join(".copilot"),
    }
}
