//! REST API endpoints for the skrills visualization dashboard.

pub mod cleanup;
pub mod cold_window;
pub mod mcp_servers;
pub mod metrics;
pub mod rules;
pub mod skills;

pub use cleanup::cleanup_routes;
pub use cold_window::{cold_window_routes, ColdWindowDashboardState};
pub use mcp_servers::mcp_servers_routes;
pub use metrics::metrics_routes;
pub use rules::rules_routes;
pub use skills::skills_routes;

use axum::{
    response::{Html, IntoResponse},
    routing::get,
    Router,
};

/// How the import of skill loads is going.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ScanStatus {
    /// Whether every transcript has been read once. Until then, a skill
    /// without a load may only be waiting for its transcript.
    pub complete: bool,
    /// RFC 3339 time of the latest scan, or null before the first.
    pub last_scan_at: Option<String>,
    /// Why the latest scan failed, or null if it did not.
    pub last_error: Option<String>,
}

impl From<skrills_metrics::LoadScanStatus> for ScanStatus {
    fn from(status: skrills_metrics::LoadScanStatus) -> Self {
        Self {
            complete: status.first_completed_at.is_some(),
            last_scan_at: status.last_scan_at.and_then(rfc3339),
            last_error: status.last_error,
        }
    }
}

/// A Unix time as RFC 3339 in UTC, or `None` when it is out of range.
pub(crate) fn rfc3339(secs: u64) -> Option<String> {
    time::OffsetDateTime::from_unix_timestamp(i64::try_from(secs).ok()?)
        .ok()?
        .format(&time::format_description::well_known::Rfc3339)
        .ok()
}

/// The CLI directories this process's environment selects.
pub(crate) fn cli_dirs() -> skrills_intelligence::CliDirs {
    skrills_intelligence::CliDirs::from_env(&dirs::home_dir().unwrap_or_default())
}

/// Replace the user's home directory prefix with `~` to avoid leaking absolute paths.
pub(crate) fn strip_home_prefix(path: &std::path::Path) -> String {
    match dirs::home_dir() {
        Some(home) => replace_home(path, &home),
        None => path.display().to_string(),
    }
}

/// Render `path` with a leading `home` replaced by `~`, matching whole path
/// components so `/home/al` does not swallow part of `/home/alice`.
fn replace_home(path: &std::path::Path, home: &std::path::Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Serve the Leptos dashboard HTML.
async fn dashboard_handler() -> impl IntoResponse {
    Html(crate::ui::render_dashboard())
}

/// Serve the dashboard script. It is a file rather than an inline block so
/// the Content-Security-Policy can refuse inline script.
async fn dashboard_script_handler() -> impl IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/javascript; charset=utf-8",
        )],
        crate::ui::DASHBOARD_JS,
    )
}

/// Create dashboard UI routes: the page at `/` and its script at
/// `/static/dashboard.js`.
pub fn dashboard_routes() -> Router {
    Router::new()
        .route("/", get(dashboard_handler))
        .route("/static/dashboard.js", get(dashboard_script_handler))
}

#[cfg(test)]
mod tests {
    use super::replace_home;
    use std::path::Path;

    #[test]
    fn home_prefix_matches_whole_components() {
        let home = Path::new("/home/al");
        assert_eq!(
            replace_home(Path::new("/home/alice/skills/x"), home),
            "/home/alice/skills/x"
        );
        assert_eq!(
            replace_home(Path::new("/home/al/skills/x"), home),
            format!("~{}skills/x", std::path::MAIN_SEPARATOR)
        );
        assert_eq!(replace_home(home, home), "~");
    }
}
