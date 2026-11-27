//! PX repository and asset viewer server.
//!
//! Serves the pre-built static viewer (embedded at compile time, so end users
//! never need node or npm) together with a small read-only JSON API over Lore:
//!
//! | Route | Purpose |
//! |-------|---------|
//! | `GET /api/v1/info` | mode and version |
//! | `GET /api/v1/repos` | visible repositories |
//! | `GET /api/v1/branches?repo` | branches and tips |
//! | `GET /api/v1/head?repo&branch` | branch tip (cheap change poll) |
//! | `GET /api/v1/tree?repo&branch&path&depth` | leaf-scoped directory listing |
//! | `GET /api/v1/history?repo&branch` | recent revisions |
//! | `GET /api/v1/diff?repo&from&to` | per-path changes between revisions |
//! | `GET /api/v1/file?repo&address&name&download` | file bytes with safe headers |
//!
//! Two security modes share one router:
//! * **Local** (`px view`): loopback only, `Host` allowlist against DNS
//!   rebinding, and a one-time nonce exchanged for an `HttpOnly` cookie.
//! * **Cloud**: API only, gated by a shared internal bearer token; the caller
//!   (the Portals frontend) is responsible for end-user authorization.

pub mod backend;
pub mod content;
pub mod error;
pub mod gateway;

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;

use crate::backend::RepoBackend;
use crate::content::{file_headers, validate_repo_name};
use crate::error::ViewError;

const INDEX_HTML: &str = include_str!("../../../viewer/index.html");
const APP_JS: &str = include_str!("../../../viewer/app.js");
const API_JS: &str = include_str!("../../../viewer/api.js");
const STYLES_CSS: &str = include_str!("../../../viewer/styles.css");

const COOKIE_NAME: &str = "px_view";

/// How requests are authenticated.
#[derive(Clone)]
pub enum Security {
    /// Loopback viewer: `hosts` are the exact `Host` header values accepted.
    Local { nonce: String, hosts: Vec<String> },
    /// API-only server called by a trusted backend with a shared secret.
    Cloud { internal_token: String },
}

impl Security {
    fn mode(&self) -> &'static str {
        match self {
            Self::Local { .. } => "local",
            Self::Cloud { .. } => "cloud",
        }
    }
}

struct AppState {
    backend: Arc<dyn RepoBackend>,
    security: Security,
}

/// Constant-time string comparison (BLAKE3 hashes compare in constant time).
fn secrets_match(presented: &str, expected: &str) -> bool {
    blake3::hash(presented.as_bytes()) == blake3::hash(expected.as_bytes())
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.to_string())
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

fn query_param(query: Option<&str>, name: &str) -> Option<String> {
    query?
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.to_string())
}

async fn gate(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    let path = request.uri().path().to_string();
    let is_api = path.starts_with("/api/");
    match &state.security {
        Security::Cloud { internal_token } => {
            if !is_api {
                return StatusCode::NOT_FOUND.into_response();
            }
            let authorized = bearer_token(request.headers())
                .is_some_and(|presented| secrets_match(presented, internal_token));
            if !authorized {
                return ViewError::Unauthorized.into_response();
            }
            next.run(request).await
        }
        Security::Local { nonce, hosts } => {
            let host_allowed = request
                .headers()
                .get(header::HOST)
                .and_then(|host| host.to_str().ok())
                .is_some_and(|host| hosts.iter().any(|allowed| allowed == host));
            if !host_allowed {
                tracing::warn!("rejected request with unexpected Host header");
                return StatusCode::FORBIDDEN.into_response();
            }
            if let Some(presented) = query_param(request.uri().query(), "nonce")
                && !is_api
                && secrets_match(&presented, nonce)
            {
                let mut response = Redirect::to("/").into_response();
                response.headers_mut().insert(
                    header::SET_COOKIE,
                    HeaderValue::from_str(&format!(
                        "{COOKIE_NAME}={nonce}; HttpOnly; SameSite=Strict; Path=/"
                    ))
                    .expect("hex nonce is a valid header value"),
                );
                return response;
            }
            let has_cookie = cookie_value(request.headers(), COOKIE_NAME)
                .is_some_and(|presented| secrets_match(&presented, nonce));
            if !has_cookie {
                return if is_api {
                    ViewError::Unauthorized.into_response()
                } else {
                    (
                        StatusCode::UNAUTHORIZED,
                        "Open the link printed by `px view` to use the viewer.",
                    )
                        .into_response()
                };
            }
            next.run(request).await
        }
    }
}

#[derive(Deserialize)]
struct RepoQuery {
    repo: String,
    #[serde(default)]
    branch: String,
    #[serde(default)]
    path: String,
    depth: Option<u32>,
}

#[derive(Deserialize)]
struct DiffQuery {
    repo: String,
    from: String,
    to: String,
}

#[derive(Deserialize)]
struct FileQuery {
    repo: String,
    address: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    download: bool,
}

#[derive(Deserialize)]
struct OnlyRepo {
    repo: String,
}

async fn info(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "mode": state.security.mode(),
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn repos(State(state): State<Arc<AppState>>) -> Result<Json<serde_json::Value>, ViewError> {
    Ok(Json(
        serde_json::json!({ "repos": state.backend.repos().await? }),
    ))
}

async fn branches(
    State(state): State<Arc<AppState>>,
    Query(query): Query<OnlyRepo>,
) -> Result<Json<serde_json::Value>, ViewError> {
    validate_repo_name(&query.repo)?;
    Ok(Json(
        serde_json::json!({ "branches": state.backend.branches(&query.repo).await? }),
    ))
}

async fn head(
    State(state): State<Arc<AppState>>,
    Query(query): Query<RepoQuery>,
) -> Result<Json<serde_json::Value>, ViewError> {
    validate_repo_name(&query.repo)?;
    Ok(Json(
        serde_json::to_value(state.backend.head(&query.repo, &query.branch).await?)
            .expect("head serializes"),
    ))
}

async fn tree(
    State(state): State<Arc<AppState>>,
    Query(query): Query<RepoQuery>,
) -> Result<Json<serde_json::Value>, ViewError> {
    validate_repo_name(&query.repo)?;
    let listing = state
        .backend
        .tree(
            &query.repo,
            &query.branch,
            &query.path,
            query.depth.unwrap_or(1),
        )
        .await?;
    Ok(Json(serde_json::json!({
        "tip": listing.tip_signature_hex,
        "path": query.path,
        "entries": listing.entries,
    })))
}

async fn history(
    State(state): State<Arc<AppState>>,
    Query(query): Query<RepoQuery>,
) -> Result<Json<serde_json::Value>, ViewError> {
    validate_repo_name(&query.repo)?;
    Ok(Json(serde_json::json!({
        "revisions": state.backend.history(&query.repo, &query.branch).await?,
    })))
}

async fn diff(
    State(state): State<Arc<AppState>>,
    Query(query): Query<DiffQuery>,
) -> Result<Json<serde_json::Value>, ViewError> {
    validate_repo_name(&query.repo)?;
    Ok(Json(serde_json::json!({
        "changes": state.backend.diff(&query.repo, &query.from, &query.to).await?,
    })))
}

async fn file(
    State(state): State<Arc<AppState>>,
    Query(query): Query<FileQuery>,
) -> Result<Response, ViewError> {
    validate_repo_name(&query.repo)?;
    let body = state.backend.file(&query.repo, &query.address).await?;
    let mut headers = file_headers(&query.name, query.download);
    if let Some(length) = body.content_length {
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    }
    Ok((StatusCode::OK, headers, body.body).into_response())
}

async fn static_asset(request: Request) -> Response {
    let (content_type, body) = match request.uri().path() {
        "/" | "/index.html" => ("text/html; charset=utf-8", INDEX_HTML),
        "/app.js" => ("text/javascript; charset=utf-8", APP_JS),
        "/api.js" => ("text/javascript; charset=utf-8", API_JS),
        "/styles.css" => ("text/css; charset=utf-8", STYLES_CSS),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let mut response = Response::new(Body::from(body));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
             img-src 'self' blob: data:; media-src 'self' blob:; connect-src 'self'; \
             frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

/// Build the viewer router for a backend and security mode.
pub fn router(backend: Arc<dyn RepoBackend>, security: Security) -> Router {
    let state = Arc::new(AppState { backend, security });
    Router::new()
        .route("/api/v1/info", get(info))
        .route("/api/v1/repos", get(repos))
        .route("/api/v1/branches", get(branches))
        .route("/api/v1/head", get(head))
        .route("/api/v1/tree", get(tree))
        .route("/api/v1/history", get(history))
        .route("/api/v1/diff", get(diff))
        .route("/api/v1/file", get(file))
        .fallback(static_asset)
        .layer(middleware::from_fn_with_state(state.clone(), gate))
        .with_state(state)
}

/// A random 128-bit hex nonce for a local viewer session.
pub fn generate_nonce() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Run a local viewer on loopback until the process is stopped. Returns the
/// bound address and nonce through `on_ready` so the caller can print or open
/// the session URL before serving begins.
pub async fn serve_local(
    backend: Arc<dyn RepoBackend>,
    port: u16,
    on_ready: impl FnOnce(std::net::SocketAddr, &str),
) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let address = listener.local_addr()?;
    let nonce = generate_nonce();
    let security = Security::Local {
        nonce: nonce.clone(),
        hosts: vec![
            format!("127.0.0.1:{}", address.port()),
            format!("localhost:{}", address.port()),
        ],
    };
    on_ready(address, &nonce);
    axum::serve(listener, router(backend, security)).await?;
    Ok(())
}

#[cfg(test)]
mod tests;
