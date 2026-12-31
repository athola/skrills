//! Platform-routing helpers for sync operations.

use crate::{Platform, SyncEndpoint};

/// Whether a sync into `to` asks the source for its complete plugin tree
/// (manifests and skill bodies included) instead of only the files no other
/// artifact type covers. The value for [`crate::SyncParams::full_plugin_mirror`].
///
/// Cursor discovers installed plugins under `plugins/local/<plugin>/`, so a
/// Cursor target takes a full mirror. The orchestrator then drops plugin skills
/// from the flat copy on its own, because only it knows which skills carry a
/// `plugin_origin` and whether the source can read the plugin cache at all.
/// Skills with no plugin origin are absent from the mirror, so the skill sync
/// stays on for every target.
///
/// ```
/// use skrills_sync::{full_plugin_mirror, Platform};
///
/// assert!(full_plugin_mirror(&Platform::Cursor.into()));
/// assert!(!full_plugin_mirror(&Platform::Codex.into()));
/// ```
#[must_use]
pub fn full_plugin_mirror(to: &SyncEndpoint) -> bool {
    *to == SyncEndpoint::Builtin(Platform::Cursor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_cursor_target_takes_the_full_mirror() {
        for platform in Platform::ALL {
            assert_eq!(
                full_plugin_mirror(&platform.into()),
                platform == Platform::Cursor,
                "{platform}"
            );
        }
        assert!(!full_plugin_mirror(&SyncEndpoint::Custom(
            "windsurf".into()
        )));
    }
}
