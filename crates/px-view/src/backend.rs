//! Repository read backend for the viewer.
//!
//! [`RepoBackend`] is the seam the HTTP handlers depend on. The production
//! implementation, [`LoreRepoBackend`], reads through Lore's thin-client gRPC
//! API and streams file bytes through Lore's HTTP content endpoint. How a
//! repository-scoped token is obtained is delegated to an [`AccessResolver`]:
//! the signed-in Lore identity (local mode) or a service account exchanged at
//! the auth gateway (cloud mode).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use axum::body::Body;
use px_core::grpc_client::{LoreGrpcClient, TreeChange, TreeListing, proto_gen};
use serde::Serialize;
use tokio::sync::{Mutex, RwLock};

use crate::content::{validate_content_address, validate_repo_name, validate_tree_path};
use crate::error::ViewError;
use crate::gateway::GatewayClient;

const HISTORY_PAGE_LIMIT: usize = 25;
const MAX_TREE_DEPTH: u32 = 8;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RepoSummary {
    pub name: String,
    pub id: Option<String>,
    pub default_branch: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BranchSummary {
    pub name: String,
    pub latest: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HeadInfo {
    pub branch: String,
    pub tip: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RevisionSummary {
    pub number: u64,
    pub signature: String,
    pub message: Option<String>,
    pub author: Option<String>,
    pub timestamp: Option<u64>,
}

/// A streamed file body ready to return to the browser.
pub struct FileBody {
    pub content_length: Option<u64>,
    pub body: Body,
}

#[async_trait]
pub trait RepoBackend: Send + Sync + 'static {
    async fn repos(&self) -> Result<Vec<RepoSummary>, ViewError>;
    async fn branches(&self, repo: &str) -> Result<Vec<BranchSummary>, ViewError>;
    async fn head(&self, repo: &str, branch: &str) -> Result<HeadInfo, ViewError>;
    async fn tree(
        &self,
        repo: &str,
        branch: &str,
        path: &str,
        depth: u32,
    ) -> Result<TreeListing, ViewError>;
    async fn history(&self, repo: &str, branch: &str) -> Result<Vec<RevisionSummary>, ViewError>;
    async fn diff(&self, repo: &str, from: &str, to: &str) -> Result<Vec<TreeChange>, ViewError>;
    async fn file(&self, repo: &str, address: &str) -> Result<FileBody, ViewError>;
}

// ---------------------------------------------------------------------------
// Access resolution
// ---------------------------------------------------------------------------

/// Everything needed to read one repository.
#[derive(Clone)]
pub struct RepoAccess {
    pub id_hex: String,
    pub token: Option<String>,
    pub grpc_endpoint: String,
    pub http_origin: String,
    pub valid_until: Instant,
}

#[async_trait]
pub trait AccessResolver: Send + Sync + 'static {
    async fn resolve(&self, repo: &str) -> Result<RepoAccess, ViewError>;
    async fn repo_names(&self) -> Result<Vec<String>, ViewError>;
}

/// Convert a Lore remote URL (`lore://`, `lores://`, `grpc(s)://`, `http(s)://`)
/// to a gRPC endpoint URL (`http(s)://host[:port]`).
pub fn grpc_endpoint_from_remote(remote: &str) -> Result<String, ViewError> {
    let url = reqwest::Url::parse(remote)
        .map_err(|e| ViewError::Unavailable(format!("invalid Lore server URL: {e}")))?;
    let scheme = match url.scheme() {
        "lore" | "grpc" | "http" => "http",
        "lores" | "grpcs" | "https" => "https",
        other => {
            return Err(ViewError::Unavailable(format!(
                "unsupported Lore server scheme: {other}"
            )));
        }
    };
    let host = url
        .host_str()
        .ok_or_else(|| ViewError::Unavailable("Lore server URL has no host".into()))?;
    Ok(match url.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    })
}

fn http_origin_from_remote(remote: &str) -> Result<String, ViewError> {
    px_core::provider::http::default_origin(remote)
        .map_err(|e| ViewError::Unavailable(e.to_string()))
}

/// Local mode: the signed-in Lore identity (`px auth login`) supplies tokens.
/// When the repository lives on a hosted portal, a denial triggers the portal
/// link handshake once — granting access through the account — before the
/// credential lookup retries.
pub struct LocalAccess {
    pub px_home: PathBuf,
    pub extra_repos: Vec<String>,
    linked: Mutex<HashMap<String, ()>>,
}

fn resolve_repo_access(repo: &str, server: &str) -> Result<RepoAccess, ViewError> {
    let id_hex = px_core::vcs_lore::remote_repository_id(server, repo)?;
    let http_origin = http_origin_from_remote(server)?;
    let token = px_core::vcs_lore::resolve_repository_token(&id_hex, &http_origin)?;
    if token.is_none() {
        return Err(ViewError::Forbidden(
            "No Lore credential for this repository; run `px auth login`".into(),
        ));
    }
    tracing::debug!(repo, id = id_hex, "resolved local repository access");
    Ok(RepoAccess {
        grpc_endpoint: grpc_endpoint_from_remote(server)?,
        http_origin,
        id_hex,
        token,
        valid_until: Instant::now() + Duration::from_secs(45),
    })
}

#[async_trait]
impl AccessResolver for LocalAccess {
    async fn resolve(&self, repo: &str) -> Result<RepoAccess, ViewError> {
        let repo = repo.to_string();
        let server = {
            let px_home = self.px_home.clone();
            let repo = repo.clone();
            tokio::task::spawn_blocking(move || {
                let default_server =
                    px_core::vcs_lore::LoreBackend::configured_server_url(&px_home);
                px_core::repo_config::repository_server(
                    &px_home.join(&repo),
                    &repo,
                    &default_server,
                )
            })
        }
        .await
        .map_err(|e| ViewError::Upstream(format!("credential lookup failed: {e}")))??;
        let attempt = {
            let repo = repo.clone();
            let server = server.clone();
            tokio::task::spawn_blocking(move || resolve_repo_access(&repo, &server))
        }
        .await
        .map_err(|e| ViewError::Upstream(format!("credential lookup failed: {e}")))?;
        match attempt {
            Ok(access) => Ok(access),
            Err(error) => {
                if px_core::portal_link::portal_origin_for_remote(&server).is_none() {
                    return Err(error);
                }
                // One link attempt per repo per process; the portal reconciles
                // account access as a side effect of the verified token.
                let mut linked = self.linked.lock().await;
                if linked.insert(repo.clone(), ()).is_some() {
                    return Err(error);
                }
                drop(linked);
                let outcome = px_core::portal_link::reconcile_for_remote(&server).await;
                tracing::debug!(?outcome, repo, "portal link after repository denial");
                let retry = {
                    let repo = repo.clone();
                    tokio::task::spawn_blocking(move || resolve_repo_access(&repo, &server))
                }
                .await
                .map_err(|e| ViewError::Upstream(format!("credential lookup failed: {e}")))?;
                retry.map_err(|_| error)
            }
        }
    }

    async fn repo_names(&self) -> Result<Vec<String>, ViewError> {
        let px_home = self.px_home.clone();
        let mut names = tokio::task::spawn_blocking(move || {
            px_core::resolver::Resolver::new(&px_home).list_repositories()
        })
        .await
        .map_err(|e| ViewError::Upstream(format!("repository scan failed: {e}")))??;
        names.extend(self.extra_repos.iter().cloned());
        names.sort();
        names.dedup();
        names.retain(|name| validate_repo_name(name).is_ok());
        Ok(names)
    }
}

/// Cloud mode: a platform service account (API key) exchanged at the gateway.
pub struct ServiceAccountAccess {
    pub gateway: GatewayClient,
    pub api_key: String,
    pub grpc_endpoint: String,
    pub http_origin: String,
    user_token: Mutex<Option<(String, Instant)>>,
}

impl ServiceAccountAccess {
    pub fn new(
        gateway: GatewayClient,
        api_key: String,
        lore_server: &str,
        http_origin: Option<String>,
    ) -> Result<Self, ViewError> {
        Ok(Self {
            gateway,
            api_key,
            grpc_endpoint: grpc_endpoint_from_remote(lore_server)?,
            http_origin: match http_origin {
                Some(origin) => origin,
                None => http_origin_from_remote(lore_server)?,
            },
            user_token: Mutex::new(None),
        })
    }

    async fn user_token(&self) -> Result<String, ViewError> {
        let mut cached = self.user_token.lock().await;
        if let Some((token, valid_until)) = cached.as_ref()
            && Instant::now() < *valid_until
        {
            return Ok(token.clone());
        }
        let exchanged = self.gateway.exchange_api_key(&self.api_key).await?;
        let valid_until = Instant::now() + lifetime_until(exchanged.expires_at);
        *cached = Some((exchanged.user_token.clone(), valid_until));
        Ok(exchanged.user_token)
    }

    fn lore_client(&self, token: &str) -> Result<LoreGrpcClient, ViewError> {
        Ok(LoreGrpcClient::builder()
            .endpoint(&self.grpc_endpoint)
            .token(token)
            .build()?)
    }
}

/// Whether `value` is a Lore repository id (32 lowercase hex characters).
pub fn is_repository_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Remaining validity of a token expiring at `expires_at` (epoch seconds or
/// milliseconds), minus a safety margin; never less than five seconds.
pub fn lifetime_until(expires_at: i64) -> Duration {
    let expires_seconds = if expires_at > 1_000_000_000_000 {
        expires_at / 1000
    } else {
        expires_at
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Duration::from_secs((expires_seconds - now - 30).max(5) as u64)
}

#[async_trait]
impl AccessResolver for ServiceAccountAccess {
    async fn resolve(&self, repo: &str) -> Result<RepoAccess, ViewError> {
        let user_token = self.user_token().await?;
        // Cloud callers address repositories by id; the gateway token
        // exchange below is what authorizes access to that id.
        let id_hex = if is_repository_id(repo) {
            repo.to_string()
        } else {
            let repository = self
                .lore_client(&user_token)?
                .get_repository_by_name(repo)
                .await?;
            hex::encode(&repository.id)
        };
        let scoped = self.gateway.repository_token(&user_token, &id_hex).await?;
        Ok(RepoAccess {
            id_hex,
            valid_until: Instant::now() + lifetime_until(scoped.expires_at),
            token: Some(scoped.user_token),
            grpc_endpoint: self.grpc_endpoint.clone(),
            http_origin: self.http_origin.clone(),
        })
    }

    async fn repo_names(&self) -> Result<Vec<String>, ViewError> {
        let user_token = self.user_token().await?;
        Ok(self.lore_client(&user_token)?.list_repositories().await?)
    }
}

// ---------------------------------------------------------------------------
// Lore-backed implementation
// ---------------------------------------------------------------------------

struct CachedRepo {
    access: RepoAccess,
    client: LoreGrpcClient,
}

pub struct LoreRepoBackend {
    resolver: Arc<dyn AccessResolver>,
    http: reqwest::Client,
    cache: RwLock<HashMap<String, Arc<CachedRepo>>>,
}

impl LoreRepoBackend {
    pub fn new(resolver: Arc<dyn AccessResolver>) -> Result<Self, ViewError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .user_agent(concat!("px-view/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| ViewError::Unavailable(format!("HTTP client: {e}")))?;
        Ok(Self {
            resolver,
            http,
            cache: RwLock::new(HashMap::new()),
        })
    }

    /// Local mode: the signed-in Lore identity supplies repository tokens.
    pub fn local(px_home: PathBuf, extra_repos: Vec<String>) -> Result<Self, ViewError> {
        Self::new(Arc::new(LocalAccess {
            px_home,
            extra_repos,
            linked: Mutex::new(HashMap::new()),
        }))
    }

    async fn repo(&self, repo: &str) -> Result<Arc<CachedRepo>, ViewError> {
        validate_repo_name(repo)?;
        if let Some(cached) = self.cache.read().await.get(repo)
            && Instant::now() < cached.access.valid_until
        {
            return Ok(cached.clone());
        }
        let access = self.resolver.resolve(repo).await?;
        let id_bytes = hex::decode(&access.id_hex)
            .map_err(|_| ViewError::Upstream("repository id is not hex".into()))?;
        let mut builder = LoreGrpcClient::builder()
            .endpoint(&access.grpc_endpoint)
            .repository_id(id_bytes);
        if let Some(token) = &access.token {
            builder = builder.token(token);
        }
        let cached = Arc::new(CachedRepo {
            client: builder.build()?,
            access,
        });
        self.cache
            .write()
            .await
            .insert(repo.to_string(), cached.clone());
        Ok(cached)
    }

    async fn branch_identifier(
        &self,
        cached: &CachedRepo,
        branch: &str,
    ) -> Result<
        (
            String,
            proto_gen::lore::model::v1::RevisionIdentifier,
            Vec<u8>,
        ),
        ViewError,
    > {
        let name = if branch.is_empty() {
            let id = hex::decode(&cached.access.id_hex)
                .map_err(|_| ViewError::Upstream("repository id is not hex".into()))?;
            let repository = cached.client.get_repository_by_id(&id).await?;
            if repository.default_branch_name.is_empty() {
                "main".to_string()
            } else {
                repository.default_branch_name
            }
        } else {
            branch.to_string()
        };
        let found = cached.client.get_branch_by_name(&name).await?;
        Ok((
            name,
            proto_gen::lore::model::v1::RevisionIdentifier {
                branch_id: found.id,
                number: 0,
            },
            found.latest.to_vec(),
        ))
    }
}

fn decode_signature(value: &str) -> Result<Vec<u8>, ViewError> {
    let valid = !value.is_empty() && value.len() <= 128 && value.len().is_multiple_of(2);
    valid
        .then(|| hex::decode(value).ok())
        .flatten()
        .ok_or_else(|| ViewError::BadRequest("signature must be hex".into()))
}

#[async_trait]
impl RepoBackend for LoreRepoBackend {
    async fn repos(&self) -> Result<Vec<RepoSummary>, ViewError> {
        Ok(self
            .resolver
            .repo_names()
            .await?
            .into_iter()
            .map(|name| RepoSummary {
                name,
                id: None,
                default_branch: None,
            })
            .collect())
    }

    async fn branches(&self, repo: &str) -> Result<Vec<BranchSummary>, ViewError> {
        let cached = self.repo(repo).await?;
        Ok(cached
            .client
            .list_branches()
            .await?
            .into_iter()
            .map(|branch| BranchSummary {
                name: branch.name,
                latest: hex::encode(&branch.latest),
            })
            .collect())
    }

    async fn head(&self, repo: &str, branch: &str) -> Result<HeadInfo, ViewError> {
        let cached = self.repo(repo).await?;
        let (name, _, latest) = self.branch_identifier(&cached, branch).await?;
        Ok(HeadInfo {
            branch: name,
            tip: hex::encode(latest),
        })
    }

    async fn tree(
        &self,
        repo: &str,
        branch: &str,
        path: &str,
        depth: u32,
    ) -> Result<TreeListing, ViewError> {
        validate_tree_path(path)?;
        let depth = depth.clamp(1, MAX_TREE_DEPTH);
        let cached = self.repo(repo).await?;
        let (_, identifier, _) = self.branch_identifier(&cached, branch).await?;
        Ok(cached
            .client
            .list_tree(identifier, Some(path.to_string()), Some(depth))
            .await?)
    }

    async fn history(&self, repo: &str, branch: &str) -> Result<Vec<RevisionSummary>, ViewError> {
        let cached = self.repo(repo).await?;
        let (_, identifier, _) = self.branch_identifier(&cached, branch).await?;
        let items: Vec<_> = cached
            .client
            .list_revisions(identifier)
            .await?
            .into_iter()
            .take(HISTORY_PAGE_LIMIT)
            .collect();
        let mut details = tokio::task::JoinSet::new();
        for (index, item) in items.iter().enumerate() {
            let client = cached.client.clone();
            let signature = item.signature.to_vec();
            details.spawn(async move {
                (
                    index,
                    client.revision_info_at_signature(signature).await.ok(),
                )
            });
        }
        let mut revisions: Vec<RevisionSummary> = items
            .iter()
            .map(|item| RevisionSummary {
                number: item.number,
                signature: hex::encode(&item.signature),
                message: None,
                author: None,
                timestamp: None,
            })
            .collect();
        while let Some(joined) = details.join_next().await {
            if let Ok((index, Some(info))) = joined {
                revisions[index].message = Some(info.commit_message);
                revisions[index].author = Some(info.created_by);
                revisions[index].timestamp = Some(info.timestamp);
            }
        }
        Ok(revisions)
    }

    async fn diff(&self, repo: &str, from: &str, to: &str) -> Result<Vec<TreeChange>, ViewError> {
        let from = decode_signature(from)?;
        let to = decode_signature(to)?;
        let cached = self.repo(repo).await?;
        Ok(cached.client.diff_revisions(from, to).await?)
    }

    async fn file(&self, repo: &str, address: &str) -> Result<FileBody, ViewError> {
        validate_content_address(address)?;
        let cached = self.repo(repo).await?;
        let origin = px_core::provider::http::validate_origin(&cached.access.http_origin)
            .map_err(|e| ViewError::Unavailable(e.to_string()))?;
        let url = origin
            .join(&format!(
                "/v1/repository/{}/content/{address}",
                cached.access.id_hex
            ))
            .map_err(|e| ViewError::Upstream(format!("content URL: {e}")))?;
        let mut request = self.http.get(url);
        if let Some(token) = &cached.access.token {
            request = request.bearer_auth(token);
        }
        let response = request
            .send()
            .await
            .map_err(|e| ViewError::Upstream(format!("content request failed: {e}")))?;
        match response.status().as_u16() {
            200 => Ok(FileBody {
                content_length: response.content_length(),
                body: Body::from_stream(response.bytes_stream()),
            }),
            401 | 403 => Err(ViewError::Forbidden("repository access denied".into())),
            404 => Err(ViewError::NotFound("content not found".into())),
            status => Err(ViewError::Upstream(format!(
                "content endpoint returned HTTP {status}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grpc_endpoint_conversion() {
        assert_eq!(
            grpc_endpoint_from_remote("lore://127.0.0.1:41337").unwrap(),
            "http://127.0.0.1:41337"
        );
        assert_eq!(
            grpc_endpoint_from_remote("grpcs://lore.portals.works").unwrap(),
            "https://lore.portals.works"
        );
        assert_eq!(
            grpc_endpoint_from_remote("lores://host:9000/repo").unwrap(),
            "https://host:9000"
        );
        assert!(grpc_endpoint_from_remote("ftp://host").is_err());
        assert!(grpc_endpoint_from_remote("nonsense").is_err());
    }

    #[test]
    fn lifetime_has_floor_and_handles_milliseconds() {
        assert_eq!(lifetime_until(0), Duration::from_secs(5));
        let future_seconds = (SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 3600) as i64;
        let seconds = lifetime_until(future_seconds).as_secs();
        let millis = lifetime_until(future_seconds * 1000).as_secs();
        assert!((3560..=3600).contains(&seconds), "{seconds}");
        assert!((3560..=3600).contains(&millis), "{millis}");
    }

    #[test]
    fn repository_ids_are_32_lowercase_hex() {
        assert!(is_repository_id("0194b726b34e72b0b45550b88a967076"));
        assert!(!is_repository_id("0194B726B34E72B0B45550B88A967076"));
        assert!(!is_repository_id("my-repo"));
        assert!(!is_repository_id("0194b726"));
    }

    #[test]
    fn signatures_must_be_even_length_hex() {
        assert!(decode_signature("00ff").is_ok());
        assert!(decode_signature("").is_err());
        assert!(decode_signature("abc").is_err());
        assert!(decode_signature("zz").is_err());
    }
}
