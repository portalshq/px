//! `px-view` — standalone viewer server.
//!
//! * `px-view local` serves the viewer on loopback using the signed-in Lore
//!   identity (the same code path as `px view`).
//! * `px-view cloud` runs the API-only server that the Portals frontend calls
//!   with a shared internal token; repository tokens come from a platform
//!   service account exchanged at the auth gateway.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use px_view::backend::{LoreRepoBackend, ServiceAccountAccess};
use px_view::gateway::GatewayClient;
use px_view::{Security, router, serve_local};

const MIN_INTERNAL_TOKEN_LEN: usize = 32;

#[derive(Parser)]
#[command(name = "px-view", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the viewer on loopback using the signed-in Lore identity.
    Local {
        /// Port to bind (0 chooses a free port).
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// PX home containing local repositories.
        #[arg(long, env = "PX_DIR")]
        px_home: Option<PathBuf>,
        /// Additional repository names to list.
        #[arg(long = "repo")]
        repos: Vec<String>,
    },
    /// Run the API-only server for the Portals frontend.
    Cloud {
        #[arg(long, env = "PX_VIEW_LISTEN", default_value = "0.0.0.0:3200")]
        listen: SocketAddr,
        #[arg(long, env = "PX_VIEW_INTERNAL_TOKEN", hide_env_values = true)]
        internal_token: String,
        #[arg(long, env = "PX_VIEW_SA_API_KEY", hide_env_values = true)]
        api_key: String,
        /// Auth gateway gRPC URL, e.g. https://auth.portals.works
        #[arg(long, env = "AUTH_GATEWAY_GRPC_URL")]
        gateway_url: String,
        /// Lore server URL, e.g. grpcs://lore.portals.works
        #[arg(long, env = "LORE_SERVER_URL")]
        lore_server: String,
        /// Explicit Lore HTTP origin when it differs from the default.
        #[arg(long, env = "LORE_HTTP_ORIGIN")]
        lore_http_origin: Option<String>,
    },
}

fn default_px_home() -> PathBuf {
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".px"))
        .unwrap_or_else(|| PathBuf::from(".px"))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("px_view=info")),
        )
        .with_target(false)
        .init();

    match Cli::parse().command {
        Command::Local {
            port,
            px_home,
            repos,
        } => {
            let backend = LoreRepoBackend::local(px_home.unwrap_or_else(default_px_home), repos)?;
            serve_local(Arc::new(backend), port, |address, nonce| {
                println!(
                    "px viewer: http://127.0.0.1:{}/?nonce={nonce}",
                    address.port()
                );
            })
            .await
        }
        Command::Cloud {
            listen,
            internal_token,
            api_key,
            gateway_url,
            lore_server,
            lore_http_origin,
        } => {
            if internal_token.len() < MIN_INTERNAL_TOKEN_LEN {
                bail!(
                    "PX_VIEW_INTERNAL_TOKEN must be at least {MIN_INTERNAL_TOKEN_LEN} characters"
                );
            }
            if api_key.trim().is_empty() {
                bail!("PX_VIEW_SA_API_KEY must not be empty");
            }
            let access = ServiceAccountAccess::new(
                GatewayClient::connect_lazy(&gateway_url)?,
                api_key,
                &lore_server,
                lore_http_origin,
            )?;
            let backend = LoreRepoBackend::new(Arc::new(access))?;
            let app = router(Arc::new(backend), Security::Cloud { internal_token });
            let listener = tokio::net::TcpListener::bind(listen)
                .await
                .with_context(|| format!("binding {listen}"))?;
            tracing::info!(%listen, "px-view cloud mode listening");
            axum::serve(listener, app).await?;
            Ok(())
        }
    }
}
