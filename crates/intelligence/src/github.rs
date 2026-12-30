//! Requests to GitHub: hosts, timeouts, size limits and the token.

use std::time::Duration;

use anyhow::Result;
use reqwest::header::AUTHORIZATION;

const GITHUB_API_BASE: &str = "https://api.github.com";
const GITHUB_RAW_BASE: &str = "https://raw.githubusercontent.com";

/// Whole-request timeout for GitHub calls.
pub(crate) const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
/// Connect timeout for GitHub calls.
const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Largest response body read from GitHub. Search pages and SKILL.md files
/// are far smaller; anything bigger is refused rather than buffered.
pub(crate) const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
/// How much of an error body is echoed into the error message.
const MAX_ERROR_BODY_CHARS: usize = 2048;

/// Read a base-URL override from the environment.
///
/// Only test builds honour it. In a release build a stray
/// `GITHUB_API_BASE_URL` would otherwise redirect every search, with the
/// `GITHUB_TOKEN` bearer header, to an arbitrary (possibly plain-http) host.
#[cfg(test)]
fn base_url_override(var: &str) -> Option<String> {
    std::env::var(var).ok()
}

#[cfg(not(test))]
fn base_url_override(_var: &str) -> Option<String> {
    None
}

/// The GitHub API base URL (overridable in tests only).
pub(crate) fn github_api_base() -> String {
    base_url_override("GITHUB_API_BASE_URL").unwrap_or_else(|| GITHUB_API_BASE.to_string())
}

/// The raw content base URL (overridable in tests only).
pub(crate) fn raw_content_base() -> String {
    base_url_override("GITHUB_RAW_BASE_URL").unwrap_or_else(|| GITHUB_RAW_BASE.to_string())
}

/// A client with request and connect timeouts.
pub(crate) fn build_client(timeout: Duration) -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(HTTP_CONNECT_TIMEOUT.min(timeout))
        .user_agent(concat!("skrills-intelligence/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

/// Read a response body, refusing it once it grows past `max_bytes`.
pub(crate) async fn read_bytes_capped(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>> {
    if let Some(len) = response.content_length() {
        if len > max_bytes as u64 {
            anyhow::bail!("response body of {len} bytes exceeds the {max_bytes}-byte limit");
        }
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > max_bytes {
            anyhow::bail!("response body exceeds the {max_bytes}-byte limit");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// [`read_bytes_capped`] as text, with invalid UTF-8 replaced.
pub(crate) async fn read_body_capped(
    response: reqwest::Response,
    max_bytes: usize,
) -> Result<String> {
    let body = read_bytes_capped(response, max_bytes).await?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Shorten an error body before it is echoed into a message.
pub(crate) fn truncate_for_message(body: &str) -> String {
    if body.chars().count() <= MAX_ERROR_BODY_CHARS {
        body.to_string()
    } else {
        let head: String = body.chars().take(MAX_ERROR_BODY_CHARS).collect();
        format!("{head}... (truncated)")
    }
}

/// True when `url` has the same scheme, host and port as `base`.
pub(crate) fn same_origin(url: &reqwest::Url, base: &str) -> bool {
    match reqwest::Url::parse(base) {
        Ok(base) => {
            url.scheme() == base.scheme()
                && url.host_str() == base.host_str()
                && url.port_or_known_default() == base.port_or_known_default()
        }
        Err(_) => false,
    }
}

fn github_token() -> Option<String> {
    let raw = std::env::var("GITHUB_TOKEN").ok()?;
    let token = raw.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

pub(crate) fn apply_github_auth(builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    match github_token() {
        Some(token) => builder.header(AUTHORIZATION, format!("Bearer {token}")),
        None => builder,
    }
}
