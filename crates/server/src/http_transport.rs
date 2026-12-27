//! HTTP transport for remote MCP access.
//!
//! This module provides Streamable HTTP transport as an alternative to stdio,
//! allowing remote clients to connect to the MCP server over HTTP.
//!
//! ## Security Features
//!
//! - **Bearer Token Auth**: Validates `Authorization: Bearer <token>` header with constant-time comparison
//! - **TLS/HTTPS**: Supports TLS with custom certificates
//! - **CORS**: Configurable Cross-Origin Resource Sharing for browser clients
//! - **Host validation**: Every route answers 403 to a `Host` outside the
//!   loopback names and the operator's allow-list, closing DNS rebinding

use crate::api::{
    cleanup::{cleanup_routes, CleanupState},
    dashboard_routes, mcp_servers_routes,
    metrics::{metrics_routes, MetricsState},
    rules::{rules_routes, RulesState},
    skills::{skills_routes, ApiState},
};
use crate::app::SkillService;
use crate::load_import::import_loads_forever;
use anyhow::{anyhow, Context, Result};
use axum::http::uri::Authority;
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use subtle::ConstantTimeEq;
use tower_http::cors::{Any, CorsLayer};
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};

/// Header name for request ID.
const REQUEST_ID_HEADER: &str = "x-request-id";

/// Content-Security-Policy served with every response. The dashboard loads
/// its script and stylesheet from `/static/`, so inline script and style are
/// refused.
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'";

/// Configuration for HTTP transport security.
///
/// Note: `Debug` is manually implemented to prevent auth_token from being logged.
#[derive(Clone, Default)]
pub struct HttpSecurityConfig {
    /// Bearer token for authentication (None = no auth).
    pub auth_token: Option<String>,
    /// TLS certificate path (requires tls_key).
    pub tls_cert: Option<std::path::PathBuf>,
    /// TLS private key path (requires tls_cert).
    pub tls_key: Option<std::path::PathBuf>,
    /// Allowed CORS origins (empty = no CORS).
    pub cors_origins: Vec<String>,
    /// Extra `Host` authorities the server accepts, on top of the loopback
    /// names rmcp allows by default. Needed when clients address the server by
    /// any name other than localhost, 127.0.0.1 or ::1, since Host validation
    /// refuses the rest. Each entry is a bare authority (`host` or
    /// `host:port`), never a URL.
    pub allowed_hosts: Vec<String>,
}

// Custom Debug implementation that redacts auth_token to prevent credential leakage in logs.
impl std::fmt::Debug for HttpSecurityConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpSecurityConfig")
            .field(
                "auth_token",
                &self.auth_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("tls_cert", &self.tls_cert)
            .field("tls_key", &self.tls_key)
            .field("cors_origins", &self.cors_origins)
            .field("allowed_hosts", &self.allowed_hosts)
            .finish()
    }
}

impl HttpSecurityConfig {
    /// Returns true if TLS is configured.
    pub fn has_tls(&self) -> bool {
        self.tls_cert.is_some() && self.tls_key.is_some()
    }

    /// Returns true if auth is required.
    pub fn has_auth(&self) -> bool {
        self.auth_token.is_some()
    }
}

/// Bearer token authentication middleware.
///
/// Uses constant-time comparison to prevent timing attacks on the auth token.
async fn auth_middleware(
    expected_token: Arc<String>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> impl IntoResponse {
    let uri = req.uri().path();
    // The dashboard page and its assets hold no data, and a browser cannot
    // attach a token to a navigation. The page sends the token on every API
    // call it makes, so only the page itself is let through. The assets are
    // named one by one: an unknown `/static/` path reaches the MCP service.
    if matches!(*req.method(), Method::GET | Method::HEAD)
        && matches!(
            uri,
            "/" | "/static/dashboard.js" | "/static/style.css" | "/static/mascot.png"
        )
    {
        return next.run(req).await;
    }
    let request_id = req
        .headers()
        .get(REQUEST_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("-");

    // Check Authorization header
    if let Some(auth_header) = req.headers().get(header::AUTHORIZATION) {
        if let Ok(auth_str) = auth_header.to_str() {
            // The scheme is case-insensitive (RFC 7235 §2.1); the token is not.
            let bearer = auth_str
                .split_once(' ')
                .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
                .map(|(_, token)| token);
            if let Some(token) = bearer {
                // Constant-time comparison to prevent timing attacks.
                // Both tokens are converted to bytes and compared in constant time.
                // Note: ct_eq requires equal-length slices, so we pad the shorter
                // one with zeros and always compare. The length mismatch is folded
                // into the final result without leaking via a timing side-channel.
                let provided = token.as_bytes();
                let expected = expected_token.as_bytes();

                let max_len = provided.len().max(expected.len());
                let mut p_padded = vec![0u8; max_len];
                let mut e_padded = vec![0u8; max_len];
                p_padded[..provided.len()].copy_from_slice(provided);
                e_padded[..expected.len()].copy_from_slice(expected);

                let length_ok = subtle::Choice::from((provided.len() == expected.len()) as u8);
                let content_ok = p_padded.ct_eq(&e_padded);
                if (length_ok & content_ok).into() {
                    tracing::debug!(
                        target: "skrills::http::auth",
                        uri,
                        request_id,
                        "Auth successful"
                    );
                    return next.run(req).await;
                }
                tracing::warn!(
                    target: "skrills::http::auth",
                    uri,
                    request_id,
                    "Auth failed: invalid token"
                );
            } else {
                tracing::warn!(
                    target: "skrills::http::auth",
                    uri,
                    request_id,
                    "Auth failed: malformed Authorization header (expected 'Bearer <token>')"
                );
            }
        } else {
            tracing::warn!(
                target: "skrills::http::auth",
                uri,
                request_id,
                "Auth failed: Authorization header not valid UTF-8"
            );
        }
    } else {
        // Not a failed login: the dashboard page asks without a token first
        // and prompts for one on the 401.
        tracing::debug!(
            target: "skrills::http::auth",
            uri,
            request_id,
            "Auth failed: missing Authorization header"
        );
    }

    // Auth failed - return 401 with WWW-Authenticate header per RFC 7235 §4.1
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
        "Invalid or missing authorization token",
    )
        .into_response()
}

/// An authority to compare `Host` headers against: a host name with an
/// optional port.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct HostAuthority {
    host: String,
    port: Option<u16>,
}

impl HostAuthority {
    /// Whether this allow-list entry accepts the authority a client addressed.
    /// An entry without a port accepts any port, which is how rmcp reads its
    /// own list.
    fn accepts(&self, requested: &HostAuthority) -> bool {
        self.host == requested.host && (self.port.is_none() || self.port == requested.port)
    }
}

/// Lower-cases a host name and strips the brackets an IPv6 literal carries in
/// an authority, so `[::1]` and `::1` compare equal.
fn normalize_host(host: &str) -> String {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase()
}

/// Parses a `Host` header value or an allow-list entry.
///
/// Returns `None` for anything that is not an authority, which is what makes a
/// scheme in an allow-list entry a startup error rather than a silent 403: an
/// unparseable entry would otherwise be compared as a literal host name and
/// match nothing. A bare IPv6 literal is accepted because it is not a valid
/// authority yet appears in rmcp's own default list as `::1`.
fn parse_host_authority(raw: &str) -> Option<HostAuthority> {
    let raw = raw.trim();
    if let Ok(authority) = Authority::try_from(raw) {
        if !authority.host().is_empty() {
            return Some(HostAuthority {
                host: normalize_host(authority.host()),
                port: authority.port_u16(),
            });
        }
    }
    raw.parse::<std::net::IpAddr>().ok().map(|_| HostAuthority {
        host: normalize_host(raw),
        port: None,
    })
}

/// Parses the effective `Host` allow-list, naming the first entry that is not
/// an authority.
///
/// Blank entries are skipped rather than rejected: a trailing comma in
/// `--allowed-hosts foo.example,` was harmless before the check existed, and
/// refusing to start over one would be a worse trade than ignoring it.
fn parse_host_allow_list(entries: &[String]) -> Result<Vec<HostAuthority>> {
    entries
        .iter()
        .filter(|entry| !entry.trim().is_empty())
        .map(|entry| {
            parse_host_authority(entry).ok_or_else(|| {
                anyhow!(
                    "invalid allowed host {entry:?}: expected a bare authority such as \
                     `skrills.internal` or `skrills.internal:8080`, with no scheme or path"
                )
            })
        })
        .collect()
}

/// rmcp's loopback names (localhost, 127.0.0.1, ::1) as a parsed allow-list,
/// for routers served without operator configuration.
pub(crate) fn loopback_host_allow_list() -> Vec<HostAuthority> {
    // rmcp's defaults are bare authorities; the test
    // `host_allow_list_parses_the_rmcp_defaults` pins that they all parse.
    StreamableHttpServerConfig::default()
        .allowed_hosts
        .iter()
        .filter_map(|entry| parse_host_authority(entry))
        .collect()
}

/// Builds the MCP transport config, extending rmcp's loopback `allowed_hosts`
/// with any the operator supplied and switching on `Origin` validation when
/// CORS origins were named.
///
/// The loopback default is what blocks DNS rebinding (RUSTSEC-2026-0189): a
/// page served from an attacker's domain that resolves to 127.0.0.1 still
/// sends its own name in `Host`. Operator hosts are appended rather than
/// substituted, so naming a LAN host to reach a non-loopback bind cannot
/// silently drop the loopback protection.
///
/// A wildcard in `cors_origins` leaves `allowed_origins` empty on purpose:
/// rmcp reads a non-empty list as "refuse every origin outside it", and `*`
/// matches nothing, so copying it over would refuse the browsers the operator
/// just allowed.
fn build_streamable_config(security: &HttpSecurityConfig) -> StreamableHttpServerConfig {
    let mut config = StreamableHttpServerConfig::default();
    config
        .allowed_hosts
        .extend(security.allowed_hosts.iter().cloned());
    if !security.cors_origins.iter().any(|origin| origin == "*") {
        config
            .allowed_origins
            .extend(security.cors_origins.iter().cloned());
    }
    config
}

/// The authority a client addressed, from `Host` or, over HTTP/2, from the
/// `:authority` pseudo-header hyper folds into the URI.
fn requested_authority(req: &axum::extract::Request) -> Option<HostAuthority> {
    match req.headers().get(header::HOST) {
        Some(host) => parse_host_authority(host.to_str().ok()?),
        None => req.uri().authority().map(|authority| HostAuthority {
            host: normalize_host(authority.host()),
            port: authority.port_u16(),
        }),
    }
}

/// `Host` validation for every route.
///
/// rmcp checks `Host` inside the MCP service, which left the dashboard and the
/// REST API answering a rebound name. This applies the same allow-list to the
/// whole router, so a page on an attacker's domain that resolves to the bind
/// address cannot read `/api/skills` either.
pub(crate) async fn host_middleware(
    allowed: Arc<Vec<HostAuthority>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let Some(requested) = requested_authority(&req) else {
        return (
            StatusCode::BAD_REQUEST,
            "Bad Request: missing or malformed Host header",
        )
            .into_response();
    };

    if allowed.iter().any(|entry| entry.accepts(&requested)) {
        return next.run(req).await;
    }

    tracing::warn!(
        target: "skrills::http::host",
        host = %requested.host,
        uri = req.uri().path(),
        "Refused a Host outside the allow-list (possible DNS rebinding attempt)"
    );
    (
        StatusCode::FORBIDDEN,
        "Forbidden: Host header is not allowed",
    )
        .into_response()
}

/// Adds the dashboard's Content-Security-Policy to every response.
pub(crate) async fn csp_middleware(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let mut response = next.run(req).await;
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    );
    response
}

/// Methods a browser MCP client uses: POST to send, GET for the SSE stream,
/// DELETE to end a session.
const CORS_METHODS: [Method; 4] = [Method::GET, Method::POST, Method::DELETE, Method::OPTIONS];

/// Request headers the streamable-HTTP transport reads besides the usual two.
fn cors_request_headers() -> [header::HeaderName; 5] {
    [
        header::CONTENT_TYPE,
        header::AUTHORIZATION,
        header::HeaderName::from_static("mcp-session-id"),
        header::HeaderName::from_static("mcp-protocol-version"),
        header::HeaderName::from_static("last-event-id"),
    ]
}

/// Builds CORS layer from allowed origins.
///
/// Invalid origins are logged as warnings and skipped. An empty result after
/// filtering invalid origins will disable CORS.
fn build_cors_layer(origins: &[String], has_auth: bool) -> CorsLayer {
    if origins.is_empty() {
        // No CORS - server-to-server only
        CorsLayer::new()
    } else if origins.iter().any(|o| o == "*") {
        // Wildcard CORS is worth a warning whether or not auth is on: without
        // a token any site a browser visits can drive the API, and with one it
        // can also reach the token.
        if has_auth {
            tracing::warn!(
                target: "skrills::http::cors",
                "Using wildcard CORS ('*') with authentication enabled. \
                 This may expose auth tokens to malicious sites. \
                 Consider specifying explicit origins instead."
            );
        } else {
            tracing::warn!(
                target: "skrills::http::cors",
                "Using wildcard CORS ('*') with authentication disabled. \
                 Any site a browser visits can drive this server's API. \
                 Consider specifying explicit origins instead."
            );
        }
        // Allow any origin
        CorsLayer::new()
            .allow_origin(Any)
            .allow_methods(CORS_METHODS)
            .allow_headers(cors_request_headers())
            .expose_headers([header::HeaderName::from_static("mcp-session-id")])
    } else {
        // Parse origins and log any failures
        let mut valid_origins = Vec::with_capacity(origins.len());
        for origin in origins {
            match origin.parse::<HeaderValue>() {
                Ok(header) => valid_origins.push(header),
                Err(e) => {
                    tracing::warn!(
                        target: "skrills::http::cors",
                        origin,
                        error = %e,
                        "Failed to parse CORS origin - it will be ignored. \
                         Browser requests from this origin will be rejected."
                    );
                }
            }
        }

        if valid_origins.is_empty() && !origins.is_empty() {
            tracing::warn!(
                target: "skrills::http::cors",
                "All CORS origins failed to parse. CORS will be disabled."
            );
        }

        CorsLayer::new()
            .allow_origin(valid_origins)
            .allow_methods(CORS_METHODS)
            .allow_headers(cors_request_headers())
            .expose_headers([header::HeaderName::from_static("mcp-session-id")])
    }
}

/// The router and TLS paths a server is about to run with, built before any
/// socket is touched so a configuration error fails startup without binding.
struct PreparedServer {
    app: axum::Router,
    tls: Option<(PathBuf, PathBuf)>,
    metrics: Arc<skrills_metrics::MetricsCollector>,
}

/// Opens the shared on-disk metrics store (`~/.skrills/metrics.db`), which
/// stdio `serve` processes also write. Falls back to an in-memory store, with
/// a warning, so a broken store never stops the server.
fn open_metrics_collector() -> Result<Arc<skrills_metrics::MetricsCollector>> {
    use skrills_metrics::MetricsCollector;
    let collector = MetricsCollector::persistent_default()
        .or_else(|e| {
            tracing::warn!(
                target: "skrills::http",
                error = %e,
                "could not open ~/.skrills/metrics.db; dashboard metrics will cover this run only"
            );
            MetricsCollector::in_memory()
        })
        .context("failed to create an in-memory SQLite metrics collector")?;
    Ok(Arc::new(collector))
}

/// `/api/mcp-servers` lists every configured MCP server's command, args and
/// env names. Without a token anyone who can reach the port could read that
/// inventory, so the route answers 403 unless auth is on.
fn mcp_servers_router(has_auth: bool) -> axum::Router {
    if has_auth {
        return mcp_servers_routes();
    }
    tracing::info!(
        target: "skrills::http",
        "/api/mcp-servers is disabled because no auth token is set"
    );
    axum::Router::new().route(
        "/api/mcp-servers",
        axum::routing::get(|| async {
            (
                StatusCode::FORBIDDEN,
                axum::Json(serde_json::json!({
                    "error": "the MCP server list needs an auth token (--auth-token or [serve] auth_token)"
                })),
            )
        }),
    )
}

/// Live MCP sessions one HTTP server keeps. Each idles for rmcp's five-minute
/// keep-alive, so without a bound a client looping `initialize` grows the
/// server without limit.
const MAX_HTTP_SESSIONS: usize = 64;

/// Builds the routes and layers shared by every serve entry point.
fn prepare_server<F>(
    service_factory: F,
    security: HttpSecurityConfig,
    skill_dirs: Vec<std::path::PathBuf>,
) -> Result<PreparedServer>
where
    F: Fn() -> Result<SkillService, std::io::Error> + Send + Sync + 'static,
{
    // An empty token would turn auth on and then match `Bearer ` followed by
    // nothing, so it is refused rather than read as "no auth".
    if security
        .auth_token
        .as_deref()
        .is_some_and(|token| token.trim().is_empty())
    {
        return Err(anyhow!(
            "the auth token is empty; set a non-empty token or leave it unset to disable auth"
        ));
    }

    // The effective Host allow-list is parsed once here so an entry rmcp could
    // not match becomes a startup error instead of a 403 on every request.
    let config = build_streamable_config(&security);
    let allowed_hosts = Arc::new(parse_host_allow_list(&config.allowed_hosts)?);

    // Create session manager for stateful connections
    let session_manager = Arc::new(LocalSessionManager::default());

    // One collector for the dashboard's metrics API and every MCP session,
    // so the skills served, validated and synced here show up there.
    let metrics_collector = open_metrics_collector()?;
    let session_metrics = metrics_collector.clone();

    // The first session builds the service; later ones share its skill cache
    // and subagent service instead of rescanning every skill root.
    let shared: parking_lot::Mutex<Option<SkillService>> = parking_lot::Mutex::new(None);
    let sessions = session_manager.clone();
    let service_factory = move || {
        // A write-locked map is mid-update; admitting one more is harmless.
        if let Ok(live) = sessions.sessions.try_read() {
            if live.len() >= MAX_HTTP_SESSIONS {
                tracing::warn!(
                    target: "skrills::http",
                    limit = MAX_HTTP_SESSIONS,
                    "Refused a new MCP session: too many live sessions"
                );
                return Err(std::io::Error::other(format!(
                    "too many MCP sessions (limit {MAX_HTTP_SESSIONS})"
                )));
            }
        }
        let mut slot = shared.lock();
        if let Some(base) = slot.as_ref() {
            return Ok(base.new_session());
        }
        let base = service_factory()?.with_metrics(session_metrics.clone());
        let session = base.new_session();
        *slot = Some(base);
        Ok(session)
    };

    // Create the streamable HTTP service
    let http_service = StreamableHttpService::new(service_factory, session_manager, config);

    // Build CORS layer (passes auth status for security warnings)
    let cors_layer = build_cors_layer(&security.cors_origins, security.has_auth());

    // Extract TLS config before potential move of auth_token.
    // Uses pattern matching instead of unwrap() to avoid relying on has_tls() invariant.
    let tls = match (&security.tls_cert, &security.tls_key) {
        (Some(cert), Some(key)) => Some((cert.clone(), key.clone())),
        _ => None,
    };

    // Build dashboard and API routes
    let api_state = Arc::new(ApiState::new(skill_dirs));
    let metrics_state = Arc::new(MetricsState {
        collector: metrics_collector.clone(),
    });

    // Discover rules for rules API
    let home = dirs::home_dir().unwrap_or_else(|| {
        tracing::warn!(
            target: "skrills::http",
            "Could not determine home directory; rule discovery may miss user-level rules"
        );
        PathBuf::new()
    });
    let project_dir = std::env::current_dir().ok();
    let rules = skrills_discovery::discover_rules(&home, project_dir.as_deref());
    let rules_state = Arc::new(RulesState {
        rules: Arc::new(rules),
    });

    // Serve the dashboard stylesheet and picture, embedded at compile time.
    // The stylesheet is a file rather than an inline block so the CSP needs no
    // 'unsafe-inline'; the script is served the same way by `dashboard_routes`.
    let static_router = axum::Router::new()
        .route(
            "/static/style.css",
            axum::routing::get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "text/css")],
                    include_str!("../static/style.css"),
                )
            }),
        )
        .route(
            "/static/mascot.png",
            axum::routing::get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../static/mascot.png").as_slice(),
                )
            }),
        );

    // Request ID layers: SetRequestIdLayer generates UUID, PropagateRequestIdLayer copies to response
    let request_id_header = axum::http::HeaderName::from_static(REQUEST_ID_HEADER);
    let cleanup_state = Arc::new(CleanupState {
        skills: api_state.clone(),
        metrics: metrics_collector.clone(),
    });
    let mut app = axum::Router::new()
        .merge(dashboard_routes())
        .merge(cleanup_routes(cleanup_state))
        .merge(skills_routes(api_state))
        .merge(metrics_routes(metrics_state))
        .merge(rules_routes(rules_state))
        .merge(mcp_servers_router(security.has_auth()))
        .merge(static_router)
        .fallback_service(http_service)
        .layer(axum::middleware::from_fn(csp_middleware));

    if let Some(token) = security.auth_token {
        let token = Arc::new(token);
        app = app.layer(axum::middleware::from_fn(move |req, next| {
            let token = token.clone();
            auth_middleware(token, req, next)
        }));
    }

    // Layer order, outermost first: request id, Host, CORS, auth, CSP, routes.
    // CORS sits outside auth because a browser preflight carries no
    // Authorization header and would otherwise be answered with 401. Host
    // validation sits outside CORS so a rebound name is refused even on a
    // preflight.
    let app = app
        .layer(cors_layer)
        .layer(axum::middleware::from_fn(move |req, next| {
            host_middleware(allowed_hosts.clone(), req, next)
        }))
        .layer(PropagateRequestIdLayer::new(request_id_header.clone()))
        .layer(SetRequestIdLayer::new(request_id_header, MakeRequestUuid));

    Ok(PreparedServer {
        app,
        tls,
        metrics: metrics_collector,
    })
}

/// Logs the startup line and the non-loopback warning for `addr`.
fn log_startup(addr: SocketAddr, security: &HttpSecurityConfig) {
    let protocol = if security.has_tls() { "HTTPS" } else { "HTTP" };
    let auth_status = if security.has_auth() {
        "enabled"
    } else {
        "disabled"
    };
    let cors_status = if security.cors_origins.is_empty() {
        "disabled".to_string()
    } else if security.cors_origins.iter().any(|o| o == "*") {
        "allow-all".to_string()
    } else {
        format!("{} origins", security.cors_origins.len())
    };

    tracing::info!(
        target: "skrills::http",
        bind = %addr,
        protocol,
        auth = auth_status,
        cors = cors_status,
        allowed_hosts = ?build_streamable_config(security).allowed_hosts,
        "Starting MCP server"
    );

    // A non-loopback bind is reached under some other name, and every request
    // carrying that name is refused until it is listed.
    if !addr.ip().is_loopback() && security.allowed_hosts.is_empty() {
        tracing::warn!(
            target: "skrills::http",
            bind = %addr,
            "Bound a non-loopback address with no --allowed-hosts. Requests naming \
             anything other than localhost, 127.0.0.1 or ::1 will be refused with 403."
        );
    }
}

/// Starts the MCP server over HTTP transport with security configuration.
///
/// Binds `bind_addr`, moving to one of the next nine ports when it is taken
/// (for HTTP and HTTPS alike), unless an `allowed_hosts` entry names a port. Callers that need to know the port in advance,
/// such as tests, should bind themselves and use [`serve_http_on_listener`].
///
/// # Arguments
/// * `service_factory` - Factory function to create SkillService instances
/// * `bind_addr` - Socket address to bind (e.g., "127.0.0.1:3000")
/// * `security` - Security configuration (auth, TLS, CORS)
/// * `skill_dirs` - Directories to scan for skills (used by dashboard API)
/// * `open_browser` - Whether to open the dashboard in the default browser after binding
pub async fn serve_http_with_security<F>(
    service_factory: F,
    bind_addr: &str,
    security: HttpSecurityConfig,
    skill_dirs: Vec<std::path::PathBuf>,
    open_browser: bool,
) -> Result<()>
where
    F: Fn() -> Result<SkillService, std::io::Error> + Send + Sync + 'static,
{
    let addr: SocketAddr = bind_addr
        .parse()
        .with_context(|| format!("invalid bind address: {bind_addr}"))?;

    let prepared = prepare_server(service_factory, security.clone(), skill_dirs)?;
    let (listener, bound) = if port_fallback_allowed(&security) {
        bind_with_fallback(addr).await?
    } else {
        let listener = tokio::net::TcpListener::bind(addr).await.with_context(|| {
            format!(
                "failed to bind to {addr}; not trying other ports because --allowed-hosts \
                 names a port, which another port would not match"
            )
        })?;
        with_bound_addr(listener)?
    };
    log_startup(bound, &security);
    run_prepared(prepared, listener, open_browser).await
}

/// Starts the MCP server on a listener the caller already bound.
///
/// Behaves like [`serve_http_with_security`] except that it never binds: the
/// server answers on exactly `listener`'s address. Binding first and handing
/// the listener over removes the gap in which another process could take a
/// port that was probed and released.
pub async fn serve_http_on_listener<F>(
    service_factory: F,
    listener: tokio::net::TcpListener,
    security: HttpSecurityConfig,
    skill_dirs: Vec<std::path::PathBuf>,
    open_browser: bool,
) -> Result<()>
where
    F: Fn() -> Result<SkillService, std::io::Error> + Send + Sync + 'static,
{
    let addr = listener
        .local_addr()
        .context("failed to read the listener's address")?;
    log_startup(addr, &security);
    let prepared = prepare_server(service_factory, security, skill_dirs)?;
    run_prepared(prepared, listener, open_browser).await
}

/// Serves a prepared router on `listener`, with TLS when configured.
async fn run_prepared(
    prepared: PreparedServer,
    listener: tokio::net::TcpListener,
    open_browser: bool,
) -> Result<()> {
    let serve = async {
        match prepared.tls {
            Some((cert_path, key_path)) => {
                serve_with_tls(prepared.app, listener, &cert_path, &key_path, open_browser).await
            }
            None => serve_without_tls(prepared.app, listener, open_browser).await,
        }
    };
    let Some(home) = dirs::home_dir() else {
        return serve.await;
    };
    // Runs beside the server and stops with it.
    let import = async {
        import_loads_forever(home, prepared.metrics).await;
        std::future::pending::<std::convert::Infallible>().await
    };
    tokio::select! {
        result = serve => result,
        never = import => match never {},
    }
}

/// Pairs a listener with the address it is actually bound to, which differs
/// from the requested one for port 0.
fn with_bound_addr(
    listener: tokio::net::TcpListener,
) -> Result<(tokio::net::TcpListener, SocketAddr)> {
    let addr = listener
        .local_addr()
        .context("failed to read the bound address")?;
    Ok((listener, addr))
}

/// Whether `serve` may move to another port when the requested one is taken.
/// Not when an allowed host names a port: requests would carry the new port
/// and every one would be refused.
fn port_fallback_allowed(security: &HttpSecurityConfig) -> bool {
    !security
        .allowed_hosts
        .iter()
        .filter_map(|entry| parse_host_authority(entry))
        .any(|authority| authority.port.is_some())
}

/// Try to bind to the given address, falling back to up to 9 subsequent ports on conflict.
///
/// Returns the listener and the address it is bound to (for port 0, the port
/// the OS picked).
async fn bind_with_fallback(addr: SocketAddr) -> Result<(tokio::net::TcpListener, SocketAddr)> {
    const MAX_PORT_ATTEMPTS: u16 = 10;

    // Try the requested port first
    match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => return with_bound_addr(listener),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            tracing::warn!(
                target: "skrills::http",
                bind = %addr,
                "Port {} in use, trying alternatives",
                addr.port()
            );
        }
        Err(e) => return Err(e).with_context(|| format!("failed to bind to {addr}")),
    }

    // Try subsequent ports
    for offset in 1..MAX_PORT_ATTEMPTS {
        let try_port = match addr.port().checked_add(offset) {
            Some(p) => p,
            None => break,
        };
        let try_addr = SocketAddr::new(addr.ip(), try_port);
        match tokio::net::TcpListener::bind(try_addr).await {
            Ok(listener) => {
                tracing::info!(
                    target: "skrills::http",
                    original = %addr.port(),
                    actual = %try_port,
                    "Bound to fallback port"
                );
                return with_bound_addr(listener);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(e) => return Err(e).with_context(|| format!("failed to bind to {try_addr}")),
        }
    }

    Err(anyhow::anyhow!(
        "could not bind to {} or any of the next {} ports",
        addr,
        MAX_PORT_ATTEMPTS - 1
    ))
}

/// Open a URL in the default browser.
fn open_in_browser(url: &str) {
    // Every Unix other than macOS (Linux, the BSDs, illumos) uses the
    // freedesktop opener.
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = "xdg-open";
    #[cfg(windows)]
    let cmd = "explorer";
    #[cfg(not(any(unix, windows)))]
    {
        tracing::warn!(
            target: "skrills::http",
            url,
            "Cannot open browser: unsupported platform"
        );
    }
    #[cfg(any(unix, windows))]
    spawn_browser(cmd, url);
}

/// Runs `cmd url` and reports a failed launch or a non-zero exit.
#[cfg(any(unix, windows))]
fn spawn_browser(cmd: &str, url: &str) {
    match std::process::Command::new(cmd).arg(url).spawn() {
        Ok(mut child) => {
            // Check if the browser command exits with an error (e.g., no DISPLAY)
            std::thread::spawn(move || {
                if let Ok(status) = child.wait() {
                    if !status.success() {
                        eprintln!(
                            "Browser command exited with {}",
                            status
                                .code()
                                .map(|c| format!("code {c}"))
                                .unwrap_or_else(|| "signal".to_string())
                        );
                    }
                }
            });
        }
        Err(e) => {
            tracing::warn!(
                target: "skrills::http",
                error = %e,
                url,
                "Failed to open browser; open manually"
            );
        }
    }
}

/// The URL to open in a browser for a server bound to `addr`.
///
/// A wildcard bind (`0.0.0.0` or `::`) is not an address a browser can visit,
/// and the Host check accepts loopback names, so it maps to `localhost`.
fn browser_url(scheme: &str, addr: SocketAddr) -> String {
    if addr.ip().is_unspecified() {
        format!("{scheme}://localhost:{}", addr.port())
    } else {
        format!("{scheme}://{addr}")
    }
}

/// Serve HTTP without TLS.
async fn serve_without_tls(
    app: axum::Router,
    listener: tokio::net::TcpListener,
    open_browser: bool,
) -> Result<()> {
    let actual_addr = listener
        .local_addr()
        .context("failed to read bound address")?;

    tracing::info!(
        target: "skrills::http",
        bind = %actual_addr,
        "MCP HTTP server listening"
    );

    if open_browser {
        open_in_browser(&browser_url("http", actual_addr));
    }

    axum::serve(listener, app)
        .await
        .context("HTTP server error")?;

    Ok(())
}

/// Serve HTTPS with TLS.
async fn serve_with_tls(
    app: axum::Router,
    listener: tokio::net::TcpListener,
    cert_path: &Path,
    key_path: &Path,
    open_browser: bool,
) -> Result<()> {
    use axum_server::tls_rustls::RustlsConfig;

    let tls_config = RustlsConfig::from_pem_file(cert_path, key_path)
        .await
        .with_context(|| {
            format!(
                "failed to load TLS config from cert={} key={}",
                cert_path.display(),
                key_path.display()
            )
        })?;

    let actual_addr = listener
        .local_addr()
        .context("failed to read bound address")?;

    tracing::info!(
        target: "skrills::http",
        bind = %actual_addr,
        cert = %cert_path.display(),
        "MCP HTTPS server listening (TLS enabled)"
    );

    if open_browser {
        open_in_browser(&browser_url("https", actual_addr));
    }

    let listener = listener
        .into_std()
        .context("failed to hand the bound socket to the TLS server")?;
    axum_server::from_tcp_rustls(listener, tls_config)
        .context("failed to start the TLS server on the bound socket")?
        .serve(app.into_make_service())
        .await
        .context("HTTPS server error")?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The loopback allowlist is what stops a rebound attacker domain from
    /// driving a locally bound MCP server (RUSTSEC-2026-0189), so it must be
    /// on with no configuration at all.
    #[test]
    fn streamable_config_allows_only_loopback_hosts_by_default() {
        let config = build_streamable_config(&HttpSecurityConfig::default());

        assert_eq!(
            config.allowed_hosts,
            vec![
                "localhost".to_string(),
                "127.0.0.1".to_string(),
                "::1".to_string()
            ],
            "default Host allowlist should be loopback only"
        );
    }

    /// Binding a non-loopback address (`--http 0.0.0.0:8080`) is documented,
    /// and Host validation rejects it unless the operator names the host.
    #[test]
    fn streamable_config_accepts_operator_supplied_hosts() {
        let config = build_streamable_config(&HttpSecurityConfig {
            allowed_hosts: vec!["skrills.internal:8080".to_string()],
            ..Default::default()
        });

        assert!(
            config
                .allowed_hosts
                .contains(&"skrills.internal:8080".to_string()),
            "operator host should be accepted, got {:?}",
            config.allowed_hosts
        );
    }

    /// Naming an extra host must not be a way to switch the loopback
    /// protection off by accident.
    #[test]
    fn streamable_config_keeps_loopback_when_hosts_are_added() {
        let config = build_streamable_config(&HttpSecurityConfig {
            allowed_hosts: vec!["example.com".to_string()],
            ..Default::default()
        });

        for loopback in ["localhost", "127.0.0.1", "::1"] {
            assert!(
                config.allowed_hosts.iter().any(|h| h == loopback),
                "{loopback} should survive an operator-supplied host, got {:?}",
                config.allowed_hosts
            );
        }
    }

    /// rmcp skips `Origin` validation while the list is empty, so naming CORS
    /// origins has to reach the transport for the check to run at all.
    #[test]
    fn streamable_config_carries_cors_origins_as_allowed_origins() {
        let config = build_streamable_config(&HttpSecurityConfig {
            cors_origins: vec!["https://app.example".to_string()],
            ..Default::default()
        });

        assert_eq!(config.allowed_origins, vec!["https://app.example"]);
    }

    /// `*` matches no origin in rmcp, so copying it into the list would turn
    /// "allow every browser" into "refuse every browser".
    #[test]
    fn streamable_config_leaves_origins_unset_for_wildcard_cors() {
        let config = build_streamable_config(&HttpSecurityConfig {
            cors_origins: vec!["*".to_string()],
            ..Default::default()
        });

        assert!(
            config.allowed_origins.is_empty(),
            "wildcard CORS should leave Origin validation off, got {:?}",
            config.allowed_origins
        );
    }

    /// The loopback names rmcp defaults to have to survive the parser, or a
    /// plain `skrills serve --http` would refuse to start.
    #[test]
    fn host_allow_list_parses_the_rmcp_defaults() {
        let defaults = build_streamable_config(&HttpSecurityConfig::default()).allowed_hosts;

        let parsed = parse_host_allow_list(&defaults).expect("rmcp defaults should parse");

        assert_eq!(
            parsed,
            vec![
                HostAuthority {
                    host: "localhost".to_string(),
                    port: None
                },
                HostAuthority {
                    host: "127.0.0.1".to_string(),
                    port: None
                },
                HostAuthority {
                    host: "::1".to_string(),
                    port: None
                },
            ]
        );
    }

    #[test]
    fn host_allow_list_parses_authorities_with_and_without_ports() {
        let parsed = parse_host_allow_list(&[
            "skrills.internal".to_string(),
            "skrills.internal:8080".to_string(),
            "[::1]:3000".to_string(),
        ])
        .expect("bare authorities should parse");

        assert_eq!(
            parsed,
            vec![
                HostAuthority {
                    host: "skrills.internal".to_string(),
                    port: None
                },
                HostAuthority {
                    host: "skrills.internal".to_string(),
                    port: Some(8080)
                },
                HostAuthority {
                    host: "::1".to_string(),
                    port: Some(3000)
                },
            ]
        );
    }

    /// An entry written by analogy with `cors_origins` matched nothing and left
    /// every client with a 403, so it has to be named at startup instead.
    #[test]
    fn host_allow_list_rejects_entries_that_are_not_authorities() {
        for bad in ["https://skrills.internal:8080", "skrills.internal/mcp"] {
            let Err(error) = parse_host_allow_list(&[bad.to_string()]) else {
                panic!("{bad} should be rejected");
            };

            let error = error.to_string();
            assert!(
                error.contains(bad),
                "the error should name the entry, got: {error}"
            );
        }
    }

    /// A trailing comma in `--allowed-hosts foo.example,` cost nothing before
    /// the entries were parsed, and should not start costing a failed startup.
    #[test]
    fn host_allow_list_skips_blank_entries() {
        let parsed =
            parse_host_allow_list(&["foo.example".to_string(), String::new(), "  ".to_string()])
                .expect("a blank entry should be ignored, not rejected");

        assert_eq!(
            parsed,
            vec![HostAuthority {
                host: "foo.example".to_string(),
                port: None
            }]
        );
    }

    /// An entry without a port is a host name, not a demand that the client
    /// omit the port it connected on.
    #[test]
    fn host_entry_without_port_accepts_any_port() {
        let entry = parse_host_authority("skrills.internal").unwrap();

        assert!(entry.accepts(&parse_host_authority("skrills.internal:8080").unwrap()));
        assert!(entry.accepts(&parse_host_authority("SKRILLS.INTERNAL").unwrap()));
        assert!(!entry.accepts(&parse_host_authority("other.internal:8080").unwrap()));
    }

    #[test]
    fn host_entry_with_port_rejects_another_port() {
        let entry = parse_host_authority("skrills.internal:8080").unwrap();

        assert!(entry.accepts(&parse_host_authority("skrills.internal:8080").unwrap()));
        assert!(!entry.accepts(&parse_host_authority("skrills.internal:9090").unwrap()));
        assert!(!entry.accepts(&parse_host_authority("skrills.internal").unwrap()));
    }

    /// `--open` on a wildcard bind used to hand the browser `0.0.0.0:port`.
    #[test]
    fn browser_url_maps_a_wildcard_bind_to_localhost() {
        assert_eq!(
            browser_url("http", "0.0.0.0:3000".parse().unwrap()),
            "http://localhost:3000"
        );
        assert_eq!(
            browser_url("https", "[::]:3000".parse().unwrap()),
            "https://localhost:3000"
        );
        assert_eq!(
            browser_url("http", "127.0.0.1:3000".parse().unwrap()),
            "http://127.0.0.1:3000"
        );
        assert_eq!(
            browser_url("https", "[::1]:8443".parse().unwrap()),
            "https://[::1]:8443"
        );
    }

    #[test]
    fn security_config_defaults() {
        let config = HttpSecurityConfig::default();
        assert!(!config.has_tls());
        assert!(!config.has_auth());
    }

    #[test]
    fn security_config_with_auth() {
        let config = HttpSecurityConfig {
            auth_token: Some("test-token".to_string()),
            ..Default::default()
        };
        assert!(config.has_auth());
        assert!(!config.has_tls());
    }

    #[test]
    fn security_config_with_tls() {
        let config = HttpSecurityConfig {
            tls_cert: Some("/path/to/cert.pem".into()),
            tls_key: Some("/path/to/key.pem".into()),
            ..Default::default()
        };
        assert!(config.has_tls());
        assert!(!config.has_auth());
    }

    mod cors_layer_tests {
        use super::*;
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        async fn preflight(origins: &[String], origin: &str) -> axum::response::Response {
            let app = axum::Router::new()
                .route("/test", axum::routing::get(|| async { "OK" }))
                .layer(build_cors_layer(origins, false));
            let req = Request::builder()
                .method(Method::OPTIONS)
                .uri("/test")
                .header(header::ORIGIN, origin)
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
                .body(Body::empty())
                .unwrap();
            app.oneshot(req).await.unwrap()
        }

        fn allow_origin(response: &axum::response::Response) -> Option<&str> {
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|v| v.to_str().ok())
        }

        /// Browser MCP clients send the streamable-HTTP session headers,
        /// close sessions with DELETE and must read `mcp-session-id`.
        #[tokio::test]
        async fn preflight_allows_the_mcp_session_headers_and_delete() {
            let app = axum::Router::new()
                .route("/mcp", axum::routing::delete(|| async { "OK" }))
                .layer(build_cors_layer(&["http://app.example".to_string()], false));
            let req = Request::builder()
                .method(Method::OPTIONS)
                .uri("/mcp")
                .header(header::ORIGIN, "http://app.example")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "DELETE")
                .header(
                    header::ACCESS_CONTROL_REQUEST_HEADERS,
                    "mcp-session-id,mcp-protocol-version,last-event-id",
                )
                .body(Body::empty())
                .unwrap();
            let response = app.oneshot(req).await.unwrap();
            let get = |name| {
                response
                    .headers()
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_ascii_lowercase()
            };
            assert!(get(header::ACCESS_CONTROL_ALLOW_METHODS).contains("delete"));
            let allowed = get(header::ACCESS_CONTROL_ALLOW_HEADERS);
            for name in ["mcp-session-id", "mcp-protocol-version", "last-event-id"] {
                assert!(allowed.contains(name), "{name} not in {allowed}");
            }

            let req = Request::builder()
                .method(Method::DELETE)
                .uri("/mcp")
                .header(header::ORIGIN, "http://app.example")
                .body(Body::empty())
                .unwrap();
            let app = axum::Router::new()
                .route("/mcp", axum::routing::delete(|| async { "OK" }))
                .layer(build_cors_layer(&["http://app.example".to_string()], false));
            let response = app.oneshot(req).await.unwrap();
            let exposed = response
                .headers()
                .get(header::ACCESS_CONTROL_EXPOSE_HEADERS)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            assert!(exposed.contains("mcp-session-id"), "{exposed}");
        }

        #[tokio::test]
        async fn no_origins_grants_no_cross_origin_access() {
            let response = preflight(&[], "http://app.example").await;
            assert_eq!(allow_origin(&response), None);
        }

        #[tokio::test]
        async fn wildcard_allows_any_origin() {
            let response = preflight(&["*".to_string()], "http://anything.example").await;
            assert_eq!(allow_origin(&response), Some("*"));
        }

        #[tokio::test]
        async fn listed_origin_is_allowed_and_others_are_not() {
            let origins = [
                "http://localhost:3000".to_string(),
                "https://app.example.com".to_string(),
            ];
            let allowed = preflight(&origins, "https://app.example.com").await;
            assert_eq!(allow_origin(&allowed), Some("https://app.example.com"));
            let allowed_methods = allowed
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_METHODS)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string();
            assert!(allowed_methods.contains("GET"), "{allowed_methods}");

            let refused = preflight(&origins, "https://evil.example").await;
            assert_eq!(allow_origin(&refused), None);
        }

        #[tokio::test]
        async fn unparseable_origins_are_skipped() {
            let origins = ["bad\norigin".to_string(), "http://ok.example".to_string()];
            let response = preflight(&origins, "http://ok.example").await;
            assert_eq!(allow_origin(&response), Some("http://ok.example"));
        }
    }

    #[test]
    fn security_config_debug_redacts_token() {
        let config = HttpSecurityConfig {
            auth_token: Some("super-secret-token".to_string()),
            ..Default::default()
        };
        let debug_output = format!("{:?}", config);
        assert!(!debug_output.contains("super-secret"));
        assert!(debug_output.contains("[REDACTED]"));
    }

    // Auth middleware integration tests using axum's test utilities
    mod auth_middleware_tests {
        use super::*;
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        fn test_app(token: &str) -> axum::Router {
            let token = Arc::new(token.to_string());
            axum::Router::new()
                .route("/test", axum::routing::get(|| async { "OK" }))
                .layer(axum::middleware::from_fn(move |req, next| {
                    let token = token.clone();
                    auth_middleware(token, req, next)
                }))
        }

        /// Only the dashboard's own files are public: any other path under
        /// `/static/` falls through to the MCP service.
        #[tokio::test]
        async fn only_the_dashboard_assets_skip_auth() {
            for (path, public) in [
                ("/", true),
                ("/static/dashboard.js", true),
                ("/static/style.css", true),
                ("/static/mascot.png", true),
                ("/static/nope", false),
            ] {
                let req = Request::builder().uri(path).body(Body::empty()).unwrap();
                let status = test_app("secret-token")
                    .oneshot(req)
                    .await
                    .unwrap()
                    .status();
                assert_eq!(
                    status != StatusCode::UNAUTHORIZED,
                    public,
                    "{path}: {status}"
                );
            }
        }

        #[derive(Clone, Default)]
        struct Captured(Arc<std::sync::Mutex<Vec<u8>>>);

        impl std::io::Write for Captured {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        /// A refused token shows at the default log level. A request without
        /// one does not: the dashboard page sends those before it prompts.
        #[tokio::test]
        async fn a_failed_login_is_a_warning_and_a_missing_token_is_not() {
            for (header, warned) in [
                (Some("Bearer wrong-token"), Some("invalid token")),
                (Some("secret-token"), Some("malformed")),
                (None, None),
            ] {
                let log = Captured::default();
                let writer = log.clone();
                let subscriber = tracing_subscriber::fmt()
                    .with_max_level(tracing::Level::INFO)
                    .with_writer(move || writer.clone())
                    .finish();
                let guard = tracing::subscriber::set_default(subscriber);
                let mut req = Request::builder().uri("/test");
                if let Some(header) = header {
                    req = req.header("Authorization", header);
                }
                let req = req.body(Body::empty()).unwrap();
                let response = test_app("secret-token").oneshot(req).await.unwrap();
                drop(guard);

                assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
                let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
                match warned {
                    Some(reason) => {
                        assert!(log.contains("WARN") && log.contains(reason), "{log}");
                        assert!(!log.contains("wrong-token"), "{log}");
                    }
                    None => assert!(log.is_empty(), "{log}"),
                }
            }
        }

        #[tokio::test]
        async fn auth_success_with_valid_token() {
            let app = test_app("secret-token");
            let req = Request::builder()
                .uri("/test")
                .header("Authorization", "Bearer secret-token")
                .body(Body::empty())
                .unwrap();

            let response = app.oneshot(req).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }

        #[tokio::test]
        async fn auth_fails_with_missing_header() {
            let app = test_app("secret-token");
            let req = Request::builder().uri("/test").body(Body::empty()).unwrap();

            let response = app.oneshot(req).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }

        #[tokio::test]
        async fn auth_fails_with_invalid_token() {
            let app = test_app("secret-token");
            let req = Request::builder()
                .uri("/test")
                .header("Authorization", "Bearer wrong-token")
                .body(Body::empty())
                .unwrap();

            let response = app.oneshot(req).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }

        #[tokio::test]
        async fn auth_fails_with_malformed_header() {
            let app = test_app("secret-token");
            // Missing "Bearer " prefix
            let req = Request::builder()
                .uri("/test")
                .header("Authorization", "secret-token")
                .body(Body::empty())
                .unwrap();

            let response = app.oneshot(req).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }

        #[tokio::test]
        async fn auth_fails_with_basic_auth() {
            let app = test_app("secret-token");
            // Basic auth instead of Bearer
            let req = Request::builder()
                .uri("/test")
                .header("Authorization", "Basic dXNlcjpwYXNz")
                .body(Body::empty())
                .unwrap();

            let response = app.oneshot(req).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }

        /// RFC 7235: the auth scheme is case-insensitive; the token is not.
        #[tokio::test]
        async fn auth_accepts_the_bearer_scheme_in_any_case() {
            for header_value in ["bearer secret-token", "BEARER secret-token"] {
                let req = Request::builder()
                    .uri("/test")
                    .header("Authorization", header_value)
                    .body(Body::empty())
                    .unwrap();
                let response = test_app("secret-token").oneshot(req).await.unwrap();
                assert_eq!(response.status(), StatusCode::OK, "{header_value}");
            }
        }

        #[tokio::test]
        async fn auth_is_case_sensitive() {
            let app = test_app("Secret-Token");
            // Same token but different case
            let req = Request::builder()
                .uri("/test")
                .header("Authorization", "Bearer secret-token")
                .body(Body::empty())
                .unwrap();

            let response = app.oneshot(req).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
    }

    // TLS configuration tests
    mod tls_tests {
        use super::*;

        #[tokio::test]
        async fn tls_config_with_nonexistent_cert() {
            use axum_server::tls_rustls::RustlsConfig;
            use std::path::PathBuf;

            let cert_path = PathBuf::from("/nonexistent/cert.pem");
            let key_path = PathBuf::from("/nonexistent/key.pem");

            let result = RustlsConfig::from_pem_file(&cert_path, &key_path).await;
            assert!(result.is_err());
        }

        #[tokio::test]
        async fn tls_config_with_invalid_pem() {
            use axum_server::tls_rustls::RustlsConfig;
            use std::io::Write;

            // Create temp files with invalid PEM content
            let mut cert_file = tempfile::NamedTempFile::new().unwrap();
            let mut key_file = tempfile::NamedTempFile::new().unwrap();

            writeln!(cert_file, "not a valid certificate").unwrap();
            writeln!(key_file, "not a valid key").unwrap();

            let result = RustlsConfig::from_pem_file(cert_file.path(), key_file.path()).await;
            assert!(result.is_err());
        }

        #[test]
        fn security_config_requires_both_cert_and_key() {
            // Only cert, no key
            let config = HttpSecurityConfig {
                tls_cert: Some("/path/to/cert.pem".into()),
                tls_key: None,
                ..Default::default()
            };
            assert!(!config.has_tls());

            // Only key, no cert
            let config = HttpSecurityConfig {
                tls_cert: None,
                tls_key: Some("/path/to/key.pem".into()),
                ..Default::default()
            };
            assert!(!config.has_tls());

            // Both present
            let config = HttpSecurityConfig {
                tls_cert: Some("/path/to/cert.pem".into()),
                tls_key: Some("/path/to/key.pem".into()),
                ..Default::default()
            };
            assert!(config.has_tls());
        }

        /// Moving to another port breaks a port-qualified `--allowed-hosts`
        /// entry: every request then names a refused authority.
        #[test]
        fn port_fallback_is_off_when_an_allowed_host_names_a_port() {
            let with = |hosts: &[&str]| HttpSecurityConfig {
                allowed_hosts: hosts.iter().map(|h| h.to_string()).collect(),
                ..Default::default()
            };
            assert!(port_fallback_allowed(&with(&[])));
            assert!(port_fallback_allowed(&with(&["skrills.internal"])));
            assert!(!port_fallback_allowed(&with(&["skrills.internal:8080"])));
            assert!(!port_fallback_allowed(&with(&["a.example", "[::1]:3000"])));
        }

        #[tokio::test]
        async fn bind_with_fallback_binds_to_free_port() {
            // Grab an ephemeral port to discover a free one, then release it
            let tmp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = tmp.local_addr().unwrap();
            drop(tmp);

            let (listener, actual) = bind_with_fallback(addr).await.unwrap();
            assert_eq!(actual, addr, "should bind to the original port when free");
            drop(listener);
        }

        /// `serve --http 127.0.0.1:0` asks the OS for a port; the address
        /// returned (and logged) must be the one actually bound, not `:0`.
        #[tokio::test]
        async fn bind_with_fallback_reports_the_bound_port_for_port_zero() {
            let requested: SocketAddr = "127.0.0.1:0".parse().unwrap();

            let (listener, actual) = bind_with_fallback(requested).await.unwrap();

            assert_ne!(
                actual.port(),
                0,
                "port 0 is not an address a client can reach"
            );
            assert_eq!(actual, listener.local_addr().unwrap());
        }

        #[tokio::test]
        async fn bind_with_fallback_falls_back_when_port_occupied() {
            // Occupy a port
            let blocker = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let blocked_addr = blocker.local_addr().unwrap();

            // Ask for the occupied port, should fall back to blocked_port + 1..+9
            let (listener, actual) = bind_with_fallback(blocked_addr).await.unwrap();
            assert_ne!(
                actual.port(),
                blocked_addr.port(),
                "should NOT bind to the occupied port"
            );
            assert!(
                actual.port() > blocked_addr.port() && actual.port() <= blocked_addr.port() + 10,
                "fallback port should be within +1..+10 range"
            );

            drop(listener);
            drop(blocker);
        }

        #[tokio::test]
        async fn bind_with_fallback_errors_when_all_ports_occupied() {
            // Occupy 10 consecutive ports (the original + 9 fallbacks). The
            // base comes from the OS; if another process holds one of the
            // ten, try another base rather than skip, so the test can never
            // pass without running.
            let mut held = None;
            for _ in 0..50 {
                let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let base_port = probe.local_addr().unwrap().port();
                drop(probe);
                if base_port > u16::MAX - 10 {
                    continue;
                }
                let mut blockers = Vec::with_capacity(10);
                for offset in 0..10u16 {
                    let addr = SocketAddr::new("127.0.0.1".parse().unwrap(), base_port + offset);
                    match tokio::net::TcpListener::bind(addr).await {
                        Ok(l) => blockers.push(l),
                        Err(_) => break,
                    }
                }
                if blockers.len() == 10 {
                    held = Some((base_port, blockers));
                    break;
                }
            }
            let (base_port, blockers) = held.expect("could not hold 10 consecutive ports");
            let base_addr = SocketAddr::new("127.0.0.1".parse().unwrap(), base_port);

            let result = bind_with_fallback(base_addr).await;
            assert!(
                result.is_err(),
                "should error when original port and all fallbacks are occupied"
            );

            drop(blockers);
        }
    }

    /// Tests over the full router `prepare_server` builds, with HOME pointed
    /// at a temp dir so nothing touches the developer's ~/.skrills.
    mod prepared_router_tests {
        use super::*;
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        /// Builds the served router and answers `requests` on a current-thread
        /// runtime, holding the env lock for the whole run.
        fn respond(
            auth_token: Option<&str>,
            requests: Vec<Request<Body>>,
        ) -> Vec<axum::response::Response> {
            let _g = crate::test_support::env_guard();
            let home = tempfile::tempdir().unwrap();
            let _home = crate::test_support::set_env_var("HOME", home.path().to_str());
            let security = HttpSecurityConfig {
                auth_token: auth_token.map(str::to_string),
                ..Default::default()
            };
            let prepared = prepare_server(
                || Err(std::io::Error::other("no MCP session in this test")),
                security,
                Vec::new(),
            )
            .unwrap();
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let mut responses = Vec::new();
                for req in requests {
                    responses.push(prepared.app.clone().oneshot(req).await.unwrap());
                }
                responses
            })
        }

        fn get(path: &str, bearer: Option<&str>) -> Request<Body> {
            let mut builder = Request::builder().uri(path).header("Host", "127.0.0.1");
            if let Some(token) = bearer {
                builder = builder.header("Authorization", format!("Bearer {token}"));
            }
            builder.body(Body::empty()).unwrap()
        }

        /// SA-2: MCP server inventories (commands, args, env names) are not
        /// served by a server anyone on the network can reach without a token.
        #[test]
        fn mcp_servers_route_is_refused_without_auth() {
            let mut responses = respond(None, vec![get("/api/mcp-servers", None)]);
            let response = responses.remove(0);
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            let body = body_text(response);
            assert!(!body.contains("servers"), "no inventory in: {body}");
        }

        fn body_text(response: axum::response::Response) -> String {
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let bytes = rt
                .block_on(http_body_util::BodyExt::collect(response.into_body()))
                .unwrap()
                .to_bytes();
            String::from_utf8_lossy(&bytes).into_owned()
        }

        /// RT-21: the dashboard reads the shared on-disk store, which other
        /// skrills processes (stdio serve) also write.
        #[test]
        fn metrics_use_the_on_disk_store_under_home() {
            let _g = crate::test_support::env_guard();
            let home = tempfile::tempdir().unwrap();
            let _home = crate::test_support::set_env_var("HOME", home.path().to_str());

            let collector = open_metrics_collector().unwrap();

            assert!(matches!(
                collector.storage_mode(),
                skrills_metrics::StorageMode::Persistent(p)
                    if p == &home.path().join(".skrills/metrics.db")
            ));
        }

        #[test]
        fn metrics_fall_back_to_memory_when_the_store_cannot_be_opened() {
            let _g = crate::test_support::env_guard();
            let home = tempfile::tempdir().unwrap();
            // A file where the .skrills directory should be.
            std::fs::write(home.path().join(".skrills"), "not a directory").unwrap();
            let _home = crate::test_support::set_env_var("HOME", home.path().to_str());

            let collector = open_metrics_collector().unwrap();

            assert!(matches!(
                collector.storage_mode(),
                skrills_metrics::StorageMode::InMemory
            ));
        }

        /// SB-27: the dashboard's script and stylesheet are files, so the CSP
        /// needs no `'unsafe-inline'`, which would let an injected inline
        /// script run.
        #[test]
        fn csp_forbids_inline_script_and_style() {
            let responses = respond(None, vec![get("/", None)]);
            let csp = responses[0]
                .headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .expect("CSP header")
                .to_str()
                .unwrap()
                .to_string();
            assert!(!csp.contains("unsafe-inline"), "{csp}");
            assert!(csp.contains("script-src 'self'"), "{csp}");
            assert!(csp.contains("style-src 'self'"), "{csp}");
        }

        #[test]
        fn dashboard_loads_its_script_from_a_static_file() {
            let mut responses = respond(
                None,
                vec![get("/", None), get("/static/dashboard.js", None)],
            );
            let script = responses.pop().unwrap();
            let page = responses.pop().unwrap();

            assert_eq!(page.status(), StatusCode::OK);
            let html = body_text(page);
            assert!(
                html.contains(r#"<script src="/static/dashboard.js""#),
                "the page should load the script by URL: {html}"
            );
            assert!(
                !html.contains("fetch("),
                "no script body should be inlined in the page"
            );
            assert!(!html.contains("<style"), "no inline stylesheet");

            assert_eq!(script.status(), StatusCode::OK);
            let content_type = script
                .headers()
                .get(header::CONTENT_TYPE)
                .unwrap()
                .to_str()
                .unwrap()
                .to_string();
            assert!(
                content_type.starts_with("text/javascript"),
                "{content_type}"
            );
            assert!(body_text(script).contains("apiFetch('/api/mcp-servers')"));
        }

        fn initialize_request() -> Request<Body> {
            let body = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": {"name": "test", "version": "0"}
                }
            });
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header("Host", "127.0.0.1")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .body(Body::from(body.to_string()))
                .unwrap()
        }

        /// Each `initialize` used to build a full `SkillService` (snapshot
        /// load, dependency graph, subagent registry); sessions now share
        /// one, and their number is bounded.
        #[test]
        fn sessions_share_one_service_and_are_capped() {
            let _g = crate::test_support::env_guard();
            let home = tempfile::tempdir().unwrap();
            let _home = crate::test_support::set_env_var("HOME", home.path().to_str());
            let built = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let counter = built.clone();
            let prepared = prepare_server(
                move || {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    SkillService::new_with_ttl(Vec::new(), std::time::Duration::from_secs(60))
                        .map_err(std::io::Error::other)
                },
                HttpSecurityConfig::default(),
                Vec::new(),
            )
            .unwrap();
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap();
            let statuses = rt.block_on(async move {
                let mut statuses = Vec::new();
                for _ in 0..=MAX_HTTP_SESSIONS {
                    let response = prepared
                        .app
                        .clone()
                        .oneshot(initialize_request())
                        .await
                        .unwrap();
                    statuses.push(response.status());
                }
                statuses
            });
            assert_eq!(built.load(std::sync::atomic::Ordering::SeqCst), 1);
            let (last, first) = statuses.split_last().unwrap();
            assert!(first.iter().all(|s| *s == StatusCode::OK), "{first:?}");
            assert_ne!(
                *last,
                StatusCode::OK,
                "session {} was admitted",
                MAX_HTTP_SESSIONS + 1
            );
        }

        /// An empty token would switch auth on yet match `Bearer ` with
        /// nothing after it.
        #[test]
        fn a_blank_auth_token_is_a_startup_error() {
            let _g = crate::test_support::env_guard();
            let home = tempfile::tempdir().unwrap();
            let _home = crate::test_support::set_env_var("HOME", home.path().to_str());
            for token in ["", "   "] {
                let security = HttpSecurityConfig {
                    auth_token: Some(token.to_string()),
                    ..Default::default()
                };
                let Err(error) = prepare_server(
                    || Err(std::io::Error::other("no MCP session in this test")),
                    security,
                    Vec::new(),
                ) else {
                    panic!("blank token {token:?} was accepted");
                };
                assert!(error.to_string().contains("auth token"), "{error}");
            }
        }

        /// With auth on, the page and its assets must load without a token
        /// (a browser cannot attach one to a navigation); the API stays gated
        /// and the page sends the token itself.
        #[test]
        fn dashboard_page_loads_without_a_token_and_the_api_stays_gated() {
            let mut responses = respond(
                Some("tok"),
                vec![
                    get("/", None),
                    get("/static/dashboard.js", None),
                    get("/static/style.css", None),
                    get("/api/skills", None),
                    get("/api/skills", Some("tok")),
                ],
            );
            let statuses: Vec<_> = responses.iter().map(|r| r.status()).collect();
            assert_eq!(
                statuses,
                [
                    StatusCode::OK,
                    StatusCode::OK,
                    StatusCode::OK,
                    StatusCode::UNAUTHORIZED,
                    StatusCode::OK
                ]
            );
            let script = body_text(responses.remove(1));
            assert!(script.contains("'Authorization'"), "script sends no token");
            assert!(
                !script.contains(" fetch('/api"),
                "every API call must go through the token-carrying helper"
            );
        }

        #[test]
        fn mcp_servers_route_requires_the_token_when_auth_is_on() {
            let responses = respond(
                Some("tok"),
                vec![
                    get("/api/mcp-servers", None),
                    get("/api/mcp-servers", Some("tok")),
                ],
            );
            assert_eq!(responses[0].status(), StatusCode::UNAUTHORIZED);
            assert_eq!(responses[1].status(), StatusCode::OK);
        }
    }
}
