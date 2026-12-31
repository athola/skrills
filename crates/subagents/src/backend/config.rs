use std::time::Duration;

use anyhow::{Context, Result};
use reqwest::Url;

#[derive(Debug, Clone)]
pub struct AdapterConfig {
    pub api_key: String,
    pub base_url: Url,
    pub model: String,
    pub timeout: Duration,
}

impl AdapterConfig {
    /// Reads the configuration field by field, so one bad setting does not
    /// discard the others. A missing key leaves `api_key` empty (the run
    /// then fails with the adapter's own key message). A malformed base URL
    /// falls back to `default_base`, is logged, and is returned as the error
    /// the adapter must fail its runs with, rather than silently calling the
    /// default endpoint with the operator's key.
    pub(crate) fn from_env_or_default(
        prefix: &str,
        default_model: &str,
        default_base: &str,
        default_timeout_ms: u64,
    ) -> (Self, Option<String>) {
        let api_key = std::env::var(format!("SKRILLS_{prefix}_API_KEY")).unwrap_or_default();
        let base_var = format!("SKRILLS_{prefix}_BASE_URL");
        let (base_url, error) = match std::env::var(&base_var) {
            Err(_) => (Url::parse(default_base), None),
            Ok(raw) => match Url::parse(&raw) {
                Ok(url) => (Ok(url), None),
                Err(e) => (
                    Url::parse(default_base),
                    Some(format!("invalid {base_var} url {raw:?}: {e}")),
                ),
            },
        };
        let base_url = base_url.expect("default API base must be a valid URL");
        if let Some(ref e) = error {
            tracing::warn!(error = %e, "adapter config invalid; API calls will fail");
        }
        let model_var = format!("SKRILLS_{prefix}_MODEL");
        let model = std::env::var(&model_var).unwrap_or_else(|_| default_model.to_string());
        let timeout_var = format!("SKRILLS_{prefix}_TIMEOUT_MS");
        let timeout_ms = parse_timeout_ms(
            &timeout_var,
            std::env::var(&timeout_var).ok(),
            default_timeout_ms,
        );
        (
            Self {
                api_key,
                base_url,
                model,
                timeout: Duration::from_millis(timeout_ms),
            },
            error,
        )
    }

    /// The HTTP client an adapter sends its runs with.
    pub(crate) fn http_client(&self) -> Result<reqwest::Client> {
        reqwest::Client::builder()
            .timeout(self.timeout)
            .build()
            .context("failed to build HTTP client")
    }
}

/// Reads a millisecond timeout, warning when a set value does not parse so a
/// setting such as `30s` is not ignored without a trace. Shared by every
/// timeout variable; 0 is rejected because it would time a run out at once.
pub(crate) fn parse_timeout_ms(var: &str, raw: Option<String>, default_ms: u64) -> u64 {
    match raw {
        None => default_ms,
        Some(raw) => match raw.trim().parse::<u64>() {
            Ok(ms) if ms > 0 => ms,
            _ => {
                tracing::warn!(
                    variable = var,
                    value = %raw,
                    default_ms,
                    "invalid timeout (expected a positive number of milliseconds); using the default"
                );
                default_ms
            }
        },
    }
}

/// Joins `path` onto `base`, treating `base` as a directory.
///
/// `Url::join` replaces the last path segment of a base without a trailing
/// slash, so `https://api.openai.com/v1` joined with `chat/completions` would
/// lose `v1`. The base is given a trailing slash first, and a failed join is
/// an error rather than a silent fall back to the bare base.
pub(crate) fn endpoint(base: &Url, path: &str) -> Result<Url> {
    let mut base = base.clone();
    if !base.path().ends_with('/') {
        let with_slash = format!("{}/", base.path());
        base.set_path(&with_slash);
    }
    base.join(path)
        .with_context(|| format!("cannot join {path:?} onto API base {base}"))
}

#[cfg(test)]
mod from_env_tests {
    use super::*;
    use skrills_test_utils::{env_guard, set_env_var};

    /// M314: a malformed base URL keeps the key, model and timeout and is
    /// reported, instead of a fallback that drops them all.
    #[test]
    fn malformed_base_url_keeps_the_other_settings_and_is_reported() {
        let _lock = env_guard();
        let _key = set_env_var("SKRILLS_TESTPFX_API_KEY", Some("k"));
        let _base = set_env_var("SKRILLS_TESTPFX_BASE_URL", Some("not a url"));
        let _model = set_env_var("SKRILLS_TESTPFX_MODEL", Some("m1"));
        let _timeout = set_env_var("SKRILLS_TESTPFX_TIMEOUT_MS", Some("1234"));
        let (config, error) =
            AdapterConfig::from_env_or_default("TESTPFX", "dflt", "https://x.test/v1/", 5);
        assert_eq!(config.api_key, "k");
        assert_eq!(config.model, "m1");
        assert_eq!(config.timeout, Duration::from_millis(1234));
        assert!(error.unwrap().contains("SKRILLS_TESTPFX_BASE_URL"));
    }

    /// M319: one parser for every timeout: trimmed, and 0 is rejected
    /// (it timed a CLI run out instantly).
    #[test]
    fn timeout_parser_trims_and_rejects_zero() {
        assert_eq!(parse_timeout_ms("V", Some(" 500 ".into()), 7), 500);
        assert_eq!(parse_timeout_ms("V", Some("0".into()), 7), 7);
        assert_eq!(parse_timeout_ms("V", Some("30s".into()), 7), 7);
        assert_eq!(parse_timeout_ms("V", None, 7), 7);
    }

    #[test]
    fn missing_key_is_not_a_config_error() {
        let _lock = env_guard();
        let _key = set_env_var("SKRILLS_TESTPFX_API_KEY", None);
        let _base = set_env_var("SKRILLS_TESTPFX_BASE_URL", None);
        let _model = set_env_var("SKRILLS_TESTPFX_MODEL", None);
        let _timeout = set_env_var("SKRILLS_TESTPFX_TIMEOUT_MS", None);
        let (config, error) =
            AdapterConfig::from_env_or_default("TESTPFX", "dflt", "https://x.test/v1/", 5);
        assert!(config.api_key.is_empty());
        assert_eq!(config.base_url.as_str(), "https://x.test/v1/");
        assert_eq!(config.model, "dflt");
        assert_eq!(config.timeout, Duration::from_millis(5));
        assert!(error.is_none());
    }

    #[test]
    fn a_valid_base_url_replaces_the_default() {
        let _lock = env_guard();
        let _base = set_env_var("SKRILLS_TESTPFX_BASE_URL", Some("https://custom.test/v2"));
        let (config, error) =
            AdapterConfig::from_env_or_default("TESTPFX", "dflt", "https://x.test/v1/", 5);
        assert_eq!(config.base_url.as_str(), "https://custom.test/v2");
        assert!(error.is_none());
    }
}

#[cfg(test)]
mod endpoint_tests {
    use super::*;

    #[test]
    fn endpoint_keeps_a_version_segment_without_trailing_slash() {
        let base = Url::parse("https://api.openai.com/v1").unwrap();
        assert_eq!(
            endpoint(&base, "chat/completions").unwrap().as_str(),
            "https://api.openai.com/v1/chat/completions"
        );
    }

    #[test]
    fn endpoint_accepts_a_base_with_trailing_slash() {
        let base = Url::parse("https://api.anthropic.com/v1/").unwrap();
        assert_eq!(
            endpoint(&base, "messages").unwrap().as_str(),
            "https://api.anthropic.com/v1/messages"
        );
    }

    #[test]
    fn endpoint_on_a_bare_host() {
        let base = Url::parse("https://proxy.local").unwrap();
        assert_eq!(
            endpoint(&base, "messages").unwrap().as_str(),
            "https://proxy.local/messages"
        );
    }

    #[test]
    fn endpoint_fails_on_a_base_that_cannot_hold_a_path() {
        let base = Url::parse("mailto:someone@example.com").unwrap();
        assert!(endpoint(&base, "messages").is_err());
    }

    #[test]
    fn unparseable_timeout_falls_back_to_the_default() {
        assert_eq!(parse_timeout_ms("X", Some("30s".into()), 500), 500);
        assert_eq!(parse_timeout_ms("X", Some("250".into()), 500), 250);
        assert_eq!(parse_timeout_ms("X", None, 500), 500);
    }
}
