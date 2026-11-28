//! Portals account link handshake.
//!
//! When px talks to a hosted deployment (`lore.<portal domain>`), the signed-in
//! Lore identity can be linked to a Portals account so the account's repository
//! access rules reconcile automatically — `px sync`, `px view`, and API-key
//! automation then just work without a separate web sign-in.
//!
//! The handshake posts the identity-level user token to
//! `{portal}/api/account/identity/link`; the portal verifies it against the
//! auth gateway (`VerifyUser`), binds the gateway subject to the application
//! user, and reconciles repository relationships. All failures are reported to
//! the caller as [`LinkOutcome::Skipped`] or an error only at the HTTP layer —
//! the handshake never blocks px operations.
use std::time::Duration;

use crate::error::PxError;

const LINK_ROUTE: &str = "/api/account/identity/link";
const LINK_TIMEOUT: Duration = Duration::from_secs(15);

/// What the link attempt did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkOutcome {
    /// The portal accepted the token and reconciled access.
    Linked,
    /// The token is valid but no Portals account uses this identity (pure px user).
    NoAccount,
    /// Nothing to do: the remote is not a hosted portal, or no credential exists.
    Skipped,
    /// The portal is reachable but refused the token (expired or revoked session).
    Rejected,
}

/// Derive the Portals portal origin from a Lore remote URL.
///
/// `lore(s)://lore.<domain>` and `grpc(s)://lore.<domain>` map to
/// `https://<domain>`; every other host (on-prem, IP literals, local) returns
/// `None` so the handshake never fires against a self-hosted server.
pub fn portal_origin_for_remote(remote: &str) -> Option<String> {
    let url = reqwest::Url::parse(remote).ok()?;
    let host = url.host_str()?;
    let domain = host.strip_prefix("lore.")?;
    if domain.is_empty() || !domain.contains('.') {
        return None;
    }
    Some(format!("https://{domain}"))
}

/// POST the caller's identity-level user token to the portal's link endpoint.
/// Returns the outcome; transport failures surface as `Err`.
pub async fn link_identity(portal_origin: &str, user_token: &str) -> Result<LinkOutcome, PxError> {
    let url = format!("{}{}", portal_origin.trim_end_matches('/'), LINK_ROUTE);
    let client = reqwest::Client::builder()
        .timeout(LINK_TIMEOUT)
        .user_agent(concat!("px/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| PxError::Other(format!("portal link client: {e}")))?;
    let response = client
        .post(&url)
        .bearer_auth(user_token)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|e| PxError::Other(format!("portal link request failed: {e}")))?;
    match response.status().as_u16() {
        200 => Ok(LinkOutcome::Linked),
        401 | 403 => Ok(LinkOutcome::Rejected),
        404 => Ok(LinkOutcome::NoAccount),
        status => Err(PxError::Other(format!(
            "portal link returned HTTP {status}"
        ))),
    }
}

/// Derive the portal origin for `remote` and, when an identity credential
/// exists, run the handshake. Used after `px auth login` and when a repository
/// read is denied, so access reconciles without extra commands.
pub async fn reconcile_for_remote(remote: &str) -> Result<LinkOutcome, PxError> {
    let Some(portal_origin) = portal_origin_for_remote(remote) else {
        return Ok(LinkOutcome::Skipped);
    };
    let http_origin = crate::provider::http::default_origin(remote)
        .map_err(|e| PxError::Other(format!("lore HTTP origin: {e}")))?;
    let token = match crate::vcs_lore::resolve_identity_token(&http_origin) {
        Ok(Some(token)) => token,
        Ok(None) => return Ok(LinkOutcome::Skipped),
        Err(_) => return Ok(LinkOutcome::Skipped),
    };
    link_identity(&portal_origin, &token).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_origin_only_for_lore_hosted_domains() {
        assert_eq!(
            portal_origin_for_remote("grpcs://lore.portals.works"),
            Some("https://portals.works".to_string())
        );
        assert_eq!(
            portal_origin_for_remote("lores://lore.acme.example.com"),
            Some("https://acme.example.com".to_string())
        );
        assert_eq!(portal_origin_for_remote("lore://127.0.0.1:41337"), None);
        assert_eq!(portal_origin_for_remote("lores://example.com"), None);
        assert_eq!(portal_origin_for_remote("lores://lore.localhost"), None);
        assert_eq!(portal_origin_for_remote("not a url"), None);
    }
}
