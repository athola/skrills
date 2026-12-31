//! Plugin-cache asset walker for the Claude adapter.
//!
//! Split out of `claude/mod.rs`, the largest single trait method in the adapter
//! (~205 LOC) and pure recursion over the plugin cache layout
//! `cache/<marketplace>/<plugin>/<version>/`. It carries its own
//! filtering rules (synced vs skipped directories) which are easier
//! to read in isolation than embedded in the trait impl.
//!
//! The trait method [`super::ClaudeAdapter::read_plugin_assets`]
//! delegates here.

use crate::common::PluginAsset;
use crate::Result;

use std::fs;
use std::sync::LazyLock;

use walkdir::WalkDir;

use super::plugin_cache::latest_plugin_versions_listing;
use super::ClaudeAdapter;
use crate::adapters::utils::is_hidden_path;

/// Walk the plugin cache and return every asset file as a [`PluginAsset`].
///
/// In `full_mirror` mode (used for Cursor sync), include everything
/// except a small dev-noise list. Otherwise skip directories already
/// covered by other sync paths (`skills`, `commands`, `agents`) plus
/// the dev-noise list.
pub(super) fn read_plugin_assets_impl(
    adapter: &ClaudeAdapter,
    full_mirror: bool,
) -> Result<Vec<PluginAsset>> {
    read_plugin_assets_capped(adapter, full_mirror, MAX_PLUGIN_ASSET_TOTAL_BYTES)
}

/// Most bytes of plugin assets one read holds in memory. A full mirror loads
/// every cached plugin (bundled binaries, wheels) at once, in a server that
/// runs for a long time.
const MAX_PLUGIN_ASSET_TOTAL_BYTES: u64 = 512 * 1024 * 1024;

/// [`read_plugin_assets_impl`] with the total budget as a parameter. Past
/// `max_total_bytes` the read stops and, in `full_mirror` mode, the batch
/// carries no manifest, so the mirror removes nothing it did not receive.
pub(super) fn read_plugin_assets_capped(
    adapter: &ClaudeAdapter,
    full_mirror: bool,
    max_total_bytes: u64,
) -> Result<Vec<PluginAsset>> {
    let cache_dir = adapter.config_root_ref().join("plugins/cache");
    if !cache_dir.exists() {
        return Ok(vec![]);
    }

    // In normal mode, skip dirs handled by other sync paths.
    // In full_mirror mode, include everything (for targets like Cursor
    // that need a complete plugin cache copy).
    let synced_dirs: &[&str] = if full_mirror {
        &[]
    } else {
        &["skills", "commands", "agents"]
    };
    // Directories to skip (not needed at runtime)
    let skip_dirs: &[&str] = if full_mirror {
        &["tests", ".venv", "__pycache__", "node_modules", ".git"]
    } else {
        &[
            "tests",
            ".venv",
            "__pycache__",
            "node_modules",
            ".git",
            ".claude-plugin",
            ".cursor-plugin",
        ]
    };

    let mut assets = Vec::new();
    let manifest_rel_path = std::path::Path::new(".claude-plugin").join("plugin.json");

    // One version per plugin, picked by the same rule as every other reader.
    let (versions, listing_complete) = latest_plugin_versions_listing(&cache_dir);
    let mut total_bytes: u64 = 0;
    let mut over_budget = false;
    'plugins: for version_dir in versions {
        let version_path = version_dir.path;
        let crate::common::PluginOrigin {
            plugin_name,
            publisher,
            version,
        } = version_dir.origin;
        let assets_before = assets.len();
        // Set when a file of this plugin could not be read, so the batch no
        // longer describes the whole plugin.
        let mut incomplete = false;

        // Walk the version directory collecting asset files
        for entry in WalkDir::new(&version_path)
            .min_depth(1)
            .max_depth(10)
            .follow_links(false)
        {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    tracing::warn!(
                        plugin = %plugin_name,
                        error = %e,
                        "Failed to read directory entry while scanning plugin assets"
                    );
                    incomplete = true;
                    continue;
                }
            };
            let path = entry.path();

            if !path.is_file() {
                continue;
            }
            // A link may point anywhere on disk; mirroring its target
            // would copy that file into another tool's plugin tree.
            if entry.path_is_symlink()
                && !crate::adapters::utils::is_path_contained(path, &version_path)
            {
                tracing::warn!(
                    path = %path.display(),
                    plugin = %plugin_name,
                    "Skipping plugin asset symlink that points outside the plugin"
                );
                continue;
            }
            if let Ok(meta) = fs::metadata(path) {
                if meta.len() > crate::adapters::utils::MAX_MODULE_FILE_BYTES {
                    tracing::warn!(
                        path = %path.display(),
                        plugin = %plugin_name,
                        bytes = meta.len(),
                        "Skipping plugin asset over the size limit"
                    );
                    continue;
                }
            }

            let rel_path = match path.strip_prefix(&version_path) {
                Ok(p) => p,
                Err(_) => continue,
            };

            // Skip hidden files, but in full_mirror mode, allow
            // .claude-plugin/ (plugin manifests needed by targets like Cursor)
            if is_hidden_path(rel_path)
                && (!full_mirror
                    || rel_path
                        .components()
                        .next()
                        .is_none_or(|c| c.as_os_str() != ".claude-plugin"))
            {
                continue;
            }

            // Check if this file is under a synced or skipped directory
            let top_component = rel_path
                .components()
                .next()
                .and_then(|c| c.as_os_str().to_str())
                .unwrap_or("");

            if synced_dirs.contains(&top_component) {
                continue; // Already synced by skills/commands/agents
            }
            if skip_dirs.contains(&top_component) {
                continue;
            }
            // Also check any ancestor for skip dirs (e.g., nested __pycache__)
            if rel_path.components().any(|c| {
                c.as_os_str()
                    .to_str()
                    .is_some_and(|s| skip_dirs.contains(&s))
            }) {
                continue;
            }

            // Bounded: a file that grew since the size check is not read whole.
            let content = match read_bounded(path, crate::adapters::utils::MAX_MODULE_FILE_BYTES) {
                Ok(Some(c)) => c,
                Ok(None) => {
                    tracing::warn!(
                        path = %path.display(),
                        plugin = %plugin_name,
                        "Skipping plugin asset over the size limit"
                    );
                    continue;
                }
                Err(e) => {
                    tracing::warn!(
                        path = %path.display(),
                        plugin = %plugin_name,
                        error = %e,
                        "Failed to read plugin asset file, skipping"
                    );
                    incomplete = true;
                    continue;
                }
            };

            total_bytes += content.len() as u64;
            if total_bytes > max_total_bytes {
                tracing::warn!(
                    limit = max_total_bytes,
                    "Plugin assets exceed the total size budget; the rest are not read this run"
                );
                over_budget = true;
                break 'plugins;
            }

            let executable = {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::metadata(path)
                        .map(|m| m.permissions().mode() & 0o111 != 0)
                        .unwrap_or(false)
                }
                #[cfg(not(unix))]
                {
                    false
                }
            };

            assets.push(PluginAsset::new(
                plugin_name.clone(),
                publisher.clone(),
                version.clone(),
                rel_path.to_path_buf(),
                content,
                executable,
            ));
        }

        if full_mirror && incomplete {
            // The manifest is what lets the mirror delete files the plugin no
            // longer ships. A file that failed to read this run is not one of
            // those, so this batch must not be taken as the whole plugin.
            tracing::warn!(
                plugin = %plugin_name,
                "Some plugin files could not be read; the mirror will not remove anything from this plugin this run"
            );
            let plugin_assets = assets.split_off(assets_before);
            assets.extend(
                plugin_assets
                    .into_iter()
                    .filter(|a| a.relative_path != manifest_rel_path),
            );
        } else if full_mirror {
            // Use a structurally-built path so the comparison is correct on
            // Windows (where `strip_prefix` produces backslash separators)
            // as well as Unix. A `to_string_lossy().contains("/")` check
            // would silently miss real Windows manifests and double-emit a
            // synthetic one.
            let has_manifest = assets[assets_before..]
                .iter()
                .any(|a| a.relative_path == manifest_rel_path);
            if !has_manifest && identity_is_loadable(&plugin_name, &version) {
                let description = derive_description(&version_path, &plugin_name);
                let manifest = synthesize_manifest(&plugin_name, &version, &description);
                tracing::info!(
                    plugin = %plugin_name,
                    version = %version,
                    "Synthesized .claude-plugin/plugin.json for manifest-less plugin"
                );
                assets.push(PluginAsset::new(
                    plugin_name.clone(),
                    publisher.clone(),
                    version.clone(),
                    manifest_rel_path.clone(),
                    manifest,
                    false,
                ));
            }
        }
    }

    if full_mirror && (!listing_complete || over_budget) {
        // A plugin cache directory that could not be listed hides plugins that
        // may still be installed; with no manifest in the batch, the mirror
        // neither sweeps nor prunes anything this run.
        tracing::warn!(
            "Part of the plugin cache could not be listed; the mirror will not remove anything this run"
        );
        assets.retain(|a| a.relative_path != manifest_rel_path);
    }

    Ok(assets)
}

/// Reads at most `limit` bytes of `path`; `None` when the file is longer.
fn read_bounded(path: &std::path::Path, limit: u64) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let mut content = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut content)?;
    Ok((content.len() as u64 <= limit).then_some(content))
}

/// Build a minimal `plugin.json` body for plugins that ship without one.
///
/// Loaders only need name and version to recognize the plugin; the empty
/// component arrays make it explicit that this plugin contributes no
/// commands/skills/agents/hooks (matching the on-disk reality for
/// e.g. typescript-lsp / pyright-lsp, which are MCP-server-only).
fn synthesize_manifest(name: &str, version: &str, description: &str) -> Vec<u8> {
    let body = serde_json::json!({
        "name": name,
        "version": version,
        "description": description,
        "commands": [],
        "skills": [],
        "agents": [],
        "hooks": [],
    });
    // Serialization of a `serde_json::Value` built from primitive fields
    // cannot fail. Using `expect` instead of `unwrap_or_else` ensures any
    // future refactor that breaks this invariant surfaces loudly rather
    // than emitting a 1-byte file that masquerades as a valid manifest.
    let mut out =
        serde_json::to_vec_pretty(&body).expect("static JSON value cannot fail to serialize");
    out.push(b'\n');
    out
}

/// Longest plugin name or version, in characters, a synthesized manifest holds.
const MAX_IDENTITY_CHARS: usize = 256;

/// Whether a manifest can be synthesized from these two directory names, with
/// a warning when it cannot, or when the version is an odd one.
///
/// A refused plugin keeps its files in the batch but no manifest, so the
/// Cursor mirror deletes nothing from it and skips it if it was never loadable.
fn identity_is_loadable(name: &str, version: &str) -> bool {
    let problem = if name.chars().count() > MAX_IDENTITY_CHARS {
        "the plugin name is over 256 characters"
    } else if version.chars().count() > MAX_IDENTITY_CHARS {
        "the version is over 256 characters"
    } else if name
        .chars()
        .any(|c| c.is_control() || matches!(c, '"' | '\\'))
    {
        "the plugin name holds a quote, a backslash or a control character"
    } else {
        if !is_semver(version) && !is_commit_hash(version) {
            tracing::warn!(
                plugin = ?name,
                version = ?version,
                "The version directory of a manifest-less plugin is not a semantic version"
            );
        }
        return true;
    };
    tracing::warn!(
        plugin = ?name,
        version = ?version,
        "No plugin.json synthesized: {problem}"
    );
    false
}

/// Whether `version` follows <https://semver.org>, by the pattern it suggests.
fn is_semver(version: &str) -> bool {
    static SEMVER: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)",
            r"(-(0|[1-9][0-9]*|[0-9]*[a-zA-Z-][0-9a-zA-Z-]*)",
            r"(\.(0|[1-9][0-9]*|[0-9]*[a-zA-Z-][0-9a-zA-Z-]*))*)?",
            r"(\+[0-9a-zA-Z-]+(\.[0-9a-zA-Z-]+)*)?$",
        ))
        .expect("the pattern is a constant")
    });
    SEMVER.is_match(version)
}

/// Whether `version` is an abbreviated or full commit hash, which is how Claude
/// Code names the version directory of a plugin that declares no version.
fn is_commit_hash(version: &str) -> bool {
    (7..=40).contains(&version.len())
        && version
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Most bytes of a README read to find its first line of prose.
const MAX_README_BYTES: u64 = 64 * 1024;

/// Pull a one-line description from README.md (first non-empty,
/// non-heading paragraph). Falls back to a generic string so the
/// manifest always has a `description` field.
fn derive_description(version_path: &std::path::Path, plugin_name: &str) -> String {
    let readme = version_path.join("README.md");
    match open_inside_plugin(&readme, version_path).and_then(first_prose_line) {
        Ok(prose) => {
            if prose.invalid_utf8 {
                tracing::warn!(
                    path = %readme.display(),
                    "README.md is not valid UTF-8; unreadable characters are replaced"
                );
            }
            if let Some(line) = prose.line {
                return line;
            }
        }
        // Plenty of plugins ship no README.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            tracing::warn!(path = %readme.display(), error = %e, "Could not read README.md");
        }
    }
    tracing::debug!(plugin = %plugin_name, "No README prose; using the generic description");
    format!("Plugin '{plugin_name}' (manifest synthesized by skrills sync)")
}

/// Open `path` for reading if it is a regular file inside `plugin_dir`.
///
/// A link that leads elsewhere would copy a line of some other file into the
/// manifest, and opening a pipe would block until something wrote to it.
fn open_inside_plugin(
    path: &std::path::Path,
    plugin_dir: &std::path::Path,
) -> std::io::Result<fs::File> {
    let refuse = |why| Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, why));
    // Follows links, so a dangling one is `NotFound`.
    let metadata = fs::metadata(path)?;
    if !crate::adapters::utils::is_path_contained(path, plugin_dir) {
        return refuse("it is a link that points outside the plugin");
    }
    if !metadata.is_file() {
        return refuse("it is not a regular file");
    }
    fs::File::open(path)
}

/// What [`first_prose_line`] found.
struct Prose {
    /// The line, cut to 280 characters to keep manifests compact.
    line: Option<String>,
    invalid_utf8: bool,
}

/// The first line that is neither blank nor a heading within the first
/// [`MAX_README_BYTES`] of `reader`.
fn first_prose_line(reader: impl std::io::Read) -> std::io::Result<Prose> {
    use std::io::Read;
    let mut bytes = Vec::new();
    reader.take(MAX_README_BYTES).read_to_end(&mut bytes)?;
    if let Err(e) = std::str::from_utf8(&bytes) {
        // `error_len` is `None` when the input ends inside a character. At the
        // cap that is our own cut, not a fault in the file.
        if e.error_len().is_none() && bytes.len() as u64 == MAX_README_BYTES {
            bytes.truncate(e.valid_up_to());
        }
    }
    let text = String::from_utf8_lossy(&bytes);
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.chars().take(280).collect());
    Ok(Prose {
        line,
        invalid_utf8: matches!(text, std::borrow::Cow::Owned(_)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// Counts the bytes taken from an endless source.
    struct Counting<R> {
        inner: R,
        read: u64,
    }

    impl<R: Read> Read for Counting<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.read += n as u64;
            Ok(n)
        }
    }

    #[test]
    fn a_huge_readme_is_read_only_up_to_the_cap() {
        let mut source = Counting {
            inner: b"# Big\n\nFirst prose.\n".chain(std::io::repeat(b'x')),
            read: 0,
        };

        let prose = first_prose_line(&mut source).unwrap();

        assert_eq!(prose.line.as_deref(), Some("First prose."));
        assert_eq!(source.read, MAX_README_BYTES);
    }

    #[test]
    fn prose_past_the_cap_is_not_found() {
        let headings = "# h\n".repeat(MAX_README_BYTES as usize / 4);
        let prose = first_prose_line(format!("{headings}Late.\n").as_bytes()).unwrap();
        assert_eq!(prose.line, None);
    }

    /// The cap falls inside a crab. That must not read as a broken file.
    #[test]
    fn a_character_cut_by_the_cap_is_not_invalid_utf8() {
        let text = format!("ab{}", "🦀".repeat(MAX_README_BYTES as usize / 4));
        let prose = first_prose_line(text.as_bytes()).unwrap();
        assert!(!prose.invalid_utf8);
        assert_eq!(prose.line.unwrap().chars().count(), 280);
    }

    #[test]
    fn a_short_file_that_ends_inside_a_character_is_invalid_utf8() {
        let prose = first_prose_line(&b"crab \xf0\x9f"[..]).unwrap();
        assert!(prose.invalid_utf8);
    }

    #[cfg(unix)]
    #[test]
    fn a_readme_linked_from_outside_the_plugin_is_not_read() {
        let tmp = tempfile::tempdir().unwrap();
        let plugin = tmp.path().join("plugin");
        fs::create_dir(&plugin).unwrap();
        fs::write(tmp.path().join("private.txt"), "Private line.\n").unwrap();
        std::os::unix::fs::symlink("../private.txt", plugin.join("README.md")).unwrap();

        let mut description = String::new();
        let logs = skrills_test_utils::capture_logs(|| {
            description = derive_description(&plugin, "demo");
        });

        assert!(!description.contains("Private"), "{description}");
        assert!(logs.contains("outside the plugin"), "{logs}");
    }

    #[cfg(unix)]
    #[test]
    fn a_readme_linked_from_inside_the_plugin_is_read() {
        let plugin = tempfile::tempdir().unwrap();
        fs::write(plugin.path().join("INTRO.md"), "Inside line.\n").unwrap();
        std::os::unix::fs::symlink("INTRO.md", plugin.path().join("README.md")).unwrap();

        assert_eq!(derive_description(plugin.path(), "demo"), "Inside line.");
    }

    /// Opening a pipe with no writer blocks, so this would hang.
    #[cfg(unix)]
    #[test]
    fn a_readme_that_is_a_pipe_is_not_opened() {
        let plugin = tempfile::tempdir().unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(plugin.path().join("README.md"))
            .status()
            .unwrap();
        assert!(made.success());

        assert!(derive_description(plugin.path(), "demo").contains("synthesized"));
    }

    /// A file system caps names at 255 bytes, so this cannot be a fixture.
    #[test]
    fn oversized_names_and_versions_are_refused() {
        assert!(identity_is_loadable(&"n".repeat(256), "1.0.0"));
        assert!(!identity_is_loadable(&"n".repeat(257), "1.0.0"));
        assert!(!identity_is_loadable("n", &"1".repeat(257)));
    }

    #[test]
    fn names_with_characters_a_loader_cannot_resolve_are_refused() {
        for name in ["a\"b", "a\\b", "a\nb", "a\u{7f}b"] {
            assert!(!identity_is_loadable(name, "1.0.0"), "{name:?}");
        }
        assert!(identity_is_loadable("typescript-lsp", "1.0.0"));
    }

    #[test]
    fn semver_and_commit_hashes_are_told_from_other_names() {
        for version in ["1.0.0", "0.10.2-rc.1", "2.0.0+sha.5114f85"] {
            assert!(is_semver(version), "{version}");
        }
        for version in ["HEAD", "1.0", "01.0.0", "v1.0.0", "1.0.0-01", ""] {
            assert!(!is_semver(version), "{version}");
        }
        assert!(is_commit_hash("921c90ff926e"));
        assert!(!is_commit_hash("HEAD"));
        assert!(!is_commit_hash("unknown"));
    }
}
