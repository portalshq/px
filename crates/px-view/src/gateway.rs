//! Minimal client for the Portals auth gateway (`epic_urc.UrcAuthApi`).
//!
//! Only the two unary token-exchange RPCs used by cloud mode are implemented.
//! Their messages are defined inline with `prost` to match
//! `lore-proto/auth_api.proto`; this avoids a second proto build step.

use std::time::Duration;

use tonic::Request;
use tonic::client::Grpc;
use tonic::codec::ProstCodec;
use tonic::metadata::MetadataValue;
use tonic::transport::{Channel, ClientTlsConfig, Endpoint};

use crate::error::ViewError;

#[derive(Clone, PartialEq, prost::Message)]
pub struct ExchangeApiKeyRequest {
    #[prost(string, tag = "1")]
    pub api_key: String,
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct UserToken {
    #[prost(string, tag = "1")]
    pub user_token: String,
    #[prost(int64, tag = "2")]
    pub expires_at: i64,
    #[prost(string, tag = "3")]
    pub user_id: String,
    #[prost(string, tag = "4")]
    pub user_name: String,
    #[prost(string, optional, tag = "5")]
    pub refresh_token: Option<String>,
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct ExchangeApiKeyResponse {
    #[prost(message, optional, tag = "1")]
    pub user_token: Option<UserToken>,
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct MultiresourceTokenRequest {
    #[prost(string, repeated, tag = "1")]
    pub resource_id: Vec<String>,
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct MultiresourceTokenResponse {
    #[prost(message, optional, tag = "1")]
    pub token: Option<UserToken>,
}

/// Lore's ReBAC resource id for a repository: `urc-` + 32 lowercase hex chars.
pub fn repository_resource_id(repository_id_hex: &str) -> String {
    format!("urc-{repository_id_hex}")
}

#[derive(Clone)]
pub struct GatewayClient {
    channel: Channel,
}

impl GatewayClient {
    /// Connect lazily to the gateway gRPC endpoint (`http(s)://host:port`).
    pub fn connect_lazy(endpoint_url: &str) -> Result<Self, ViewError> {
        let mut endpoint = Endpoint::from_shared(endpoint_url.to_string())
            .map_err(|e| ViewError::Unavailable(format!("invalid gateway endpoint: {e}")))?
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(10));
        if endpoint.uri().scheme_str() == Some("https") {
            endpoint = endpoint
                .tls_config(ClientTlsConfig::new().with_enabled_roots())
                .map_err(|e| ViewError::Unavailable(format!("gateway TLS config: {e}")))?;
        }
        Ok(Self {
            channel: endpoint.connect_lazy(),
        })
    }

    /// Exchange a service-account API key for a user token.
    pub async fn exchange_api_key(&self, api_key: &str) -> Result<UserToken, ViewError> {
        let response: tonic::Response<ExchangeApiKeyResponse> = self
            .unary(
                "/epic_urc.UrcAuthApi/ExchangeAPIKeyForUserToken",
                ExchangeApiKeyRequest {
                    api_key: api_key.to_string(),
                },
                None,
            )
            .await?;
        response
            .into_inner()
            .user_token
            .filter(|token| !token.user_token.is_empty())
            .ok_or_else(|| ViewError::Upstream("gateway returned no user token".into()))
    }

    /// Exchange a user token for a token scoped to exactly one repository.
    pub async fn repository_token(
        &self,
        user_token: &str,
        repository_id_hex: &str,
    ) -> Result<UserToken, ViewError> {
        let response: tonic::Response<MultiresourceTokenResponse> = self
            .unary(
                "/epic_urc.UrcAuthApi/ExchangeUserTokenForMultiresourceToken",
                MultiresourceTokenRequest {
                    resource_id: vec![repository_resource_id(repository_id_hex)],
                },
                Some(user_token),
            )
            .await?;
        response
            .into_inner()
            .token
            .filter(|token| !token.user_token.is_empty())
            .ok_or_else(|| ViewError::Forbidden("gateway denied repository access".into()))
    }

    async fn unary<Req, Res>(
        &self,
        path: &'static str,
        message: Req,
        bearer: Option<&str>,
    ) -> Result<tonic::Response<Res>, ViewError>
    where
        Req: prost::Message + 'static,
        Res: prost::Message + Default + 'static,
    {
        let mut request = Request::new(message);
        if let Some(token) = bearer {
            let mut value: MetadataValue<_> = format!("Bearer {token}")
                .parse()
                .map_err(|_| ViewError::Upstream("invalid token metadata".into()))?;
            value.set_sensitive(true);
            request.metadata_mut().insert("authorization", value);
        }
        let mut grpc = Grpc::new(self.channel.clone());
        grpc.ready()
            .await
            .map_err(|e| ViewError::Unavailable(format!("gateway unavailable: {e}")))?;
        grpc.unary(
            request,
            path.parse().expect("static gRPC path"),
            ProstCodec::<Req, Res>::default(),
        )
        .await
        .map_err(|status| match status.code() {
            tonic::Code::Unauthenticated | tonic::Code::PermissionDenied => {
                ViewError::Forbidden(format!("gateway: {}", status.message()))
            }
            tonic::Code::Unavailable => {
                ViewError::Unavailable(format!("gateway unavailable: {}", status.message()))
            }
            code => ViewError::Upstream(format!("gateway ({code}): {}", status.message())),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    #[test]
    fn resource_id_uses_urc_prefix() {
        assert_eq!(
            repository_resource_id("0194b726b34e72b0b45550b88a967076"),
            "urc-0194b726b34e72b0b45550b88a967076"
        );
    }

    #[test]
    fn user_token_wire_format_round_trips() {
        let response = ExchangeApiKeyResponse {
            user_token: Some(UserToken {
                user_token: "jwt".into(),
                expires_at: 42,
                user_id: "sa-1".into(),
                user_name: "svc".into(),
                refresh_token: None,
            }),
        };
        let decoded = ExchangeApiKeyResponse::decode(response.encode_to_vec().as_slice()).unwrap();
        assert_eq!(decoded, response);
        let request = MultiresourceTokenRequest {
            resource_id: vec!["urc-1".into()],
        };
        assert_eq!(
            MultiresourceTokenRequest::decode(request.encode_to_vec().as_slice()).unwrap(),
            request
        );
    }

    #[test]
    fn rejects_malformed_endpoint() {
        assert!(GatewayClient::connect_lazy("not a url").is_err());
    }
}
