use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use px_core::grpc_client::{TreeChange, TreeEntry, TreeEntryKind, TreeListing};
use tower::ServiceExt;

use crate::backend::{
    BranchSummary, FileBody, HeadInfo, RepoBackend, RepoSummary, RevisionSummary,
};
use crate::error::ViewError;
use crate::{Security, router};

struct MockBackend;

#[async_trait]
impl RepoBackend for MockBackend {
    async fn repos(&self) -> Result<Vec<RepoSummary>, ViewError> {
        Ok(vec![RepoSummary {
            name: "demo".into(),
            id: None,
            default_branch: Some("main".into()),
        }])
    }
    async fn branches(&self, repo: &str) -> Result<Vec<BranchSummary>, ViewError> {
        if repo == "secret" {
            return Err(ViewError::Forbidden("nope".into()));
        }
        Ok(vec![BranchSummary {
            name: "main".into(),
            latest: "aa".into(),
        }])
    }
    async fn head(&self, _repo: &str, branch: &str) -> Result<HeadInfo, ViewError> {
        Ok(HeadInfo {
            branch: if branch.is_empty() {
                "main".into()
            } else {
                branch.into()
            },
            tip: "abcd".into(),
        })
    }
    async fn tree(
        &self,
        _repo: &str,
        _branch: &str,
        path: &str,
        depth: u32,
    ) -> Result<TreeListing, ViewError> {
        Ok(TreeListing {
            tip_signature_hex: format!("tip-{path}-{depth}"),
            entries: vec![TreeEntry {
                path: "a.png".into(),
                kind: TreeEntryKind::File,
                content_address: Some("00-00".into()),
            }],
        })
    }
    async fn history(&self, _repo: &str, _branch: &str) -> Result<Vec<RevisionSummary>, ViewError> {
        Ok(vec![RevisionSummary {
            number: 3,
            signature: "ff".into(),
            message: Some("hello".into()),
            author: None,
            timestamp: Some(1),
        }])
    }
    async fn diff(&self, _repo: &str, from: &str, to: &str) -> Result<Vec<TreeChange>, ViewError> {
        Ok(vec![TreeChange {
            path: format!("{from}->{to}"),
            path_from: None,
            action: "add".into(),
            kind: TreeEntryKind::File,
            content_from: None,
            content_to: Some("11".into()),
        }])
    }
    async fn file(&self, _repo: &str, address: &str) -> Result<FileBody, ViewError> {
        if address == "missing" {
            return Err(ViewError::NotFound("content not found".into()));
        }
        Ok(FileBody {
            content_length: Some(5),
            body: Body::from("bytes"),
        })
    }
}

const NONCE: &str = "0123456789abcdef0123456789abcdef";
const TOKEN: &str = "internal-token-with-at-least-32-characters";

fn local() -> axum::Router {
    router(
        Arc::new(MockBackend),
        Security::Local {
            nonce: NONCE.into(),
            hosts: vec!["127.0.0.1:4000".into()],
        },
    )
}

fn cloud() -> axum::Router {
    router(
        Arc::new(MockBackend),
        Security::Cloud {
            internal_token: TOKEN.into(),
        },
    )
}

fn local_request(uri: &str, cookie: bool) -> Request<Body> {
    let mut builder = Request::builder()
        .uri(uri)
        .header(header::HOST, "127.0.0.1:4000");
    if cookie {
        builder = builder.header(header::COOKIE, format!("px_view={NONCE}"));
    }
    builder.body(Body::empty()).unwrap()
}

fn cloud_request(uri: &str, token: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().uri(uri);
    if let Some(token) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    builder.body(Body::empty()).unwrap()
}

async fn json(response: axum::response::Response) -> serde_json::Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn local_rejects_unexpected_host_even_with_cookie() {
    let request = Request::builder()
        .uri("/api/v1/info")
        .header(header::HOST, "evil.example:4000")
        .header(header::COOKIE, format!("px_view={NONCE}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        local().oneshot(request).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn local_requires_session_cookie_for_api_and_pages() {
    let api = local()
        .oneshot(local_request("/api/v1/repos", false))
        .await
        .unwrap();
    assert_eq!(api.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(json(api).await["code"], "UNAUTHORIZED");
    let page = local().oneshot(local_request("/", false)).await.unwrap();
    assert_eq!(page.status(), StatusCode::UNAUTHORIZED);
    let wrong = Request::builder()
        .uri("/api/v1/repos")
        .header(header::HOST, "127.0.0.1:4000")
        .header(header::COOKIE, "px_view=wrong")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        local().oneshot(wrong).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn local_nonce_is_exchanged_for_http_only_cookie() {
    let response = local()
        .oneshot(local_request(&format!("/?nonce={NONCE}"), false))
        .await
        .unwrap();
    assert!(response.status().is_redirection());
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.contains(&format!("px_view={NONCE}")));
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
    let wrong = local()
        .oneshot(local_request("/?nonce=bad", false))
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    // The nonce cannot be presented to the API in a query string.
    let api = local()
        .oneshot(local_request(
            &format!("/api/v1/repos?nonce={NONCE}"),
            false,
        ))
        .await
        .unwrap();
    assert_eq!(api.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn local_serves_static_viewer_with_strict_headers() {
    let page = local().oneshot(local_request("/", true)).await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let csp = page.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap();
    assert!(csp.contains("script-src 'self'") && csp.contains("frame-ancestors 'none'"));
    assert_eq!(page.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    for asset in ["/app.js", "/api.js", "/styles.css"] {
        let response = local().oneshot(local_request(asset, true)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{asset}");
    }
    let missing = local().oneshot(local_request("/nope", true)).await.unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn cloud_requires_exact_internal_token_and_serves_no_pages() {
    for token in [None, Some("wrong"), Some("")] {
        let response = cloud()
            .oneshot(cloud_request("/api/v1/repos", token))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    let ok = cloud()
        .oneshot(cloud_request("/api/v1/repos", Some(TOKEN)))
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let page = cloud()
        .oneshot(cloud_request("/", Some(TOKEN)))
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::NOT_FOUND);
    let info = json(
        cloud()
            .oneshot(cloud_request("/api/v1/info", Some(TOKEN)))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(info["mode"], "cloud");
}

#[tokio::test]
async fn json_endpoints_return_backend_data() {
    let app = || cloud();
    let call = |uri: &'static str| async move {
        json(
            app()
                .oneshot(cloud_request(uri, Some(TOKEN)))
                .await
                .unwrap(),
        )
        .await
    };
    assert_eq!(call("/api/v1/repos").await["repos"][0]["name"], "demo");
    assert_eq!(
        call("/api/v1/branches?repo=demo").await["branches"][0]["name"],
        "main"
    );
    assert_eq!(call("/api/v1/head?repo=demo").await["branch"], "main");
    let tree = call("/api/v1/tree?repo=demo&path=dir&depth=2").await;
    assert_eq!(tree["tip"], "tip-dir-2");
    assert_eq!(tree["entries"][0]["kind"], "file");
    assert_eq!(call("/api/v1/tree?repo=demo").await["tip"], "tip--1");
    assert_eq!(
        call("/api/v1/history?repo=demo").await["revisions"][0]["number"],
        3
    );
    assert_eq!(
        call("/api/v1/diff?repo=demo&from=aa&to=bb").await["changes"][0]["path"],
        "aa->bb"
    );
}

#[tokio::test]
async fn invalid_input_and_backend_errors_map_to_statuses() {
    let get = |uri: &'static str| async move {
        cloud()
            .oneshot(cloud_request(uri, Some(TOKEN)))
            .await
            .unwrap()
    };
    assert_eq!(
        get("/api/v1/head?repo=../x").await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        get("/api/v1/branches?repo=secret").await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get("/api/v1/file?repo=demo&address=missing").await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(get("/api/v1/tree").await.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn file_endpoint_applies_safe_serving_headers() {
    let image = cloud()
        .oneshot(cloud_request(
            "/api/v1/file?repo=demo&address=00-00&name=dir/a.png",
            Some(TOKEN),
        ))
        .await
        .unwrap();
    assert_eq!(image.headers()[header::CONTENT_TYPE], "image/png");
    assert!(
        image.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .starts_with("inline")
    );
    assert_eq!(image.headers()[header::CONTENT_LENGTH], "5");
    assert_eq!(
        image.into_body().collect().await.unwrap().to_bytes(),
        "bytes"
    );

    let html = cloud()
        .oneshot(cloud_request(
            "/api/v1/file?repo=demo&address=00-00&name=x.html",
            Some(TOKEN),
        ))
        .await
        .unwrap();
    assert_eq!(
        html.headers()[header::CONTENT_TYPE],
        "application/octet-stream"
    );
    assert!(
        html.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .starts_with("attachment")
    );
    assert_eq!(html.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");

    let forced = cloud()
        .oneshot(cloud_request(
            "/api/v1/file?repo=demo&address=00-00&name=a.png&download=true",
            Some(TOKEN),
        ))
        .await
        .unwrap();
    assert!(
        forced.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .starts_with("attachment")
    );
}

#[test]
fn nonce_is_random_hex() {
    let first = crate::generate_nonce();
    assert_eq!(first.len(), 32);
    assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(first, crate::generate_nonce());
}

#[test]
fn error_codes_and_statuses_are_stable() {
    for (error, status, code) in [
        (
            ViewError::BadRequest("x".into()),
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
        ),
        (
            ViewError::Unauthorized,
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
        ),
        (
            ViewError::Forbidden("x".into()),
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
        ),
        (
            ViewError::NotFound("x".into()),
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
        ),
        (
            ViewError::Upstream("x".into()),
            StatusCode::BAD_GATEWAY,
            "UPSTREAM_ERROR",
        ),
        (
            ViewError::Unavailable("x".into()),
            StatusCode::SERVICE_UNAVAILABLE,
            "UNAVAILABLE",
        ),
    ] {
        assert_eq!(error.status(), status);
        assert_eq!(error.code(), code);
    }
    use px_core::error::PxError;
    assert!(matches!(
        ViewError::from(PxError::PermissionDenied("x".into())),
        ViewError::Forbidden(_)
    ));
    assert!(matches!(
        ViewError::from(PxError::RefNotFound("x".into())),
        ViewError::NotFound(_)
    ));
    assert!(matches!(
        ViewError::from(PxError::GrpcError("x".into())),
        ViewError::Upstream(_)
    ));
}
