#![allow(dead_code)]
//! PX CLI — command-line interface for the PX protocol.
//!
//! Commands:
//!   init         — Initialize a repository repository and/or configure provider
//!   configure    — Configure version-control backend (replaces choose/backend)
//!   doctor       — Run diagnostics and repair
//!   status       — Show system status
//!   sync         — Sync with remote
//!   create       — Create an entity manifest
//!   resolve      — Resolve a PX URI (with optional fragment query)
//!   query        — Query a subtree from a manifest
//!   commit       — Commit changes to a manifest
//!   history      — View commit history for an entity
//!   list         — List entities or repositories
//!   branch       — Create or list branches
//!   tag          — Create or list tags
//!   pull         — Clone or pull a repository from a remote
//!   push         — Push a repository to a remote (alias: publish)
//!   remote       — Manage remotes on a repository
//!   head         — Show current HEAD (alias: head-hash)
//!   sign/verify  — Stub (hidden, future Ed25519)

use anyhow::{Context, Result};
use clap::Parser;
use px_cli::{
    AuthCmd, BackendCmd, ChooseCmd, Cli, Commands, ConfigureArgs, ConfigureCmd, RemoteCmd,
};
use px_core::{
    commit::Change,
    mutation::{self, StageOutcome},
    provider::{ProviderFactory, ProviderManager, ProviderType},
    repository::Repository,
    resolver::{PresignOptions, ResolveOptions, ResolveResult, ResolveSource, Resolver},
    server::{LoreInstaller, PxDoctor, ServerManager},
    types::EntityType,
    uri::PxUri,
    vcs_lore::LoreBackend,
};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

mod feedback_cmd;
mod license_cmd;
mod plugin_cmd;
mod record_cmd;
mod view_cmd;

/// Expand a path, resolving a leading `~` to the user's home directory.
/// Supports both Unix (HOME) and Windows (USERPROFILE) environments.
fn expand_path(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if s.starts_with('~') {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .unwrap_or_else(|| {
                // Fallback: keep path as-is if no home env var is available
                std::ffi::OsString::from("")
            });

        if !home.is_empty() {
            let rest = s.strip_prefix('~').unwrap_or("");
            return PathBuf::from(home).join(rest.trim_start_matches('/'));
        }
    }
    path.to_path_buf()
}

fn command_label(command: &Commands) -> String {
    let debug = format!("{command:?}");
    let variant = debug.split([' ', '{']).next().unwrap_or("px");
    let mut label = String::new();
    for (index, character) in variant.chars().enumerate() {
        if character.is_uppercase() && index != 0 {
            label.push('-');
        }
        label.extend(character.to_lowercase());
    }
    label
}

/// Return `true` if `s` looks like a URL rather than a repository name.
///
/// Repository names are simple identifiers (`[a-zA-Z0-9_-]+`).
/// Everything else (contains `@`, `://`, `/`, special characters, etc.) is a URL.
fn looks_like_url(s: &str) -> bool {
    !s.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Determine output format for a command.
///
/// Priority:
///   1. `--format` flag (honored when terminal; default remains as-set)
///   2. `PX_OUTPUT` env var (explicit override regardless of terminal state)
///   3. Auto-detection: if stdout is not a terminal (piped), use JSON
fn resolve_output_format(requested: &str) -> String {
    // Env var takes highest priority
    if let Ok(env_val) = std::env::var("PX_OUTPUT") {
        let val = env_val.trim().to_lowercase();
        if val == "json" || val == "yaml" {
            return val;
        }
    }

    // Auto-detect piped output
    if !std::io::stdout().is_terminal() {
        return "json".to_string();
    }

    // Default to what was requested (honor --format flag)
    requested.to_string()
}

/// Emit a human-friendly or machine-readable message depending on stdout.
fn emit(msg: impl AsRef<str>) {
    let msg = msg.as_ref();
    if std::io::stdout().is_terminal() {
        println!("{msg}");
    } else {
        // Piped/agent output → JSON structured log
        let entry = serde_json::json!({
            "level": "info",
            "message": msg,
        });
        println!(
            "{}",
            serde_json::to_string(&entry).unwrap_or_else(|_| msg.to_string())
        );
    }
}

/// Report a completed mutation without contaminating structured stdout.
fn emit_action(msg: impl AsRef<str>) {
    eprintln!("{}", msg.as_ref());
}

fn main() -> Result<()> {
    // Windows executables commonly start with a 1 MiB main-thread stack. Clap's
    // generated command parser plus this large command dispatcher can exceed it.
    std::thread::Builder::new()
        .name("px-cli".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(run_cli)?
        .join()
        .expect("px CLI thread panicked")
}

fn run_cli() -> Result<()> {
    let cli = Cli::parse();
    let command = command_label(&cli.command);
    let is_piped = !std::io::stdout().is_terminal();

    // Initialize tracing — silent by default, verbose with -v
    let filter = if cli.verbose {
        "px_core=trace,px_cli=trace"
    } else {
        "px_core=warn,px_cli=warn"
    };
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();

    // Resolve base directory: -d flag > $PX_DIR > ~/.px
    let base_dir = cli
        .base_dir
        .or_else(|| std::env::var("PX_DIR").ok().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("~/.px"));
    let base_dir = expand_path(&base_dir);

    // Server-backed reads are the default. Keep the selector in one place so
    // every CLI-created Resolver observes the same source without widening all
    // command function signatures.
    if cli.local {
        unsafe { std::env::set_var("PX_RESOLVE_SOURCE", "local") };
    } else if cli.remote {
        unsafe { std::env::set_var("PX_RESOLVE_SOURCE", "remote") };
    } else {
        unsafe { std::env::remove_var("PX_RESOLVE_SOURCE") };
    }

    // Ensure the base directory exists (e.g. ~/.px/)
    std::fs::create_dir_all(&base_dir)
        .with_context(|| format!("failed to create base directory '{}'", base_dir.display()))?;

    // If an installer was force-killed between replacing PX binaries, skills,
    // and the optimizer, prevent the mixed installation from being used until
    // the signed installer resumes it. The installer sets this private
    // process marker only while replaying its idempotent transaction.
    if base_dir.join("installer-transaction/STATE").exists()
        && std::env::var_os("PX_INSTALL_TRANSACTION").as_deref() != Some(std::ffi::OsStr::new("1"))
    {
        anyhow::bail!(
            "a PX installation was interrupted; rerun the signed PX installer to finish it"
        );
    }

    let result = match cli.command {
        Commands::Plugin { cmd } => plugin_cmd::run(&base_dir, cmd),
        Commands::Auth { cmd } => cmd_auth(cmd, &base_dir),
        Commands::View {
            repos,
            port,
            no_browser,
        } => view_cmd::run(&base_dir, repos, port, no_browser),
        Commands::Init {
            repository,
            provider,
            remote_url,
            workspace_id,
            remote,
            reset,
        } => cmd_init(
            &base_dir,
            repository.as_deref(),
            provider,
            remote_url,
            workspace_id,
            remote.as_deref(),
            reset,
        ),
        Commands::License { cmd } => license_cmd::run(&base_dir, cmd),
        Commands::Install { target } => cmd_install(&base_dir, &target),
        Commands::Configure { args } => cmd_configure(&base_dir, args),
        Commands::Choose { cmd } => {
            eprintln!("warning: `px choose` is deprecated — use `px configure`");
            cmd_choose(&base_dir, cmd)
        }
        Commands::Backend { cmd } => {
            eprintln!("warning: `px backend` is deprecated — use `px configure`");
            cmd_backend(&base_dir, cmd)
        }
        Commands::Doctor { repair } => cmd_doctor(&base_dir, repair),
        Commands::Status { repository } => cmd_status(&base_dir, repository.as_deref()),
        Commands::Sync {
            repository,
            skip_missing,
            force,
        } => cmd_sync(&base_dir, &repository, skip_missing, force),
        Commands::Create {
            entity_type,
            entity_id,
            repository,
            name,
            author,
            properties,
            message,
        } => cmd_create(
            &base_dir,
            &repository,
            &entity_type,
            &entity_id,
            &name,
            &author,
            &properties,
            message.as_deref(),
        ),
        Commands::Resolve {
            uri,
            path,
            branch,
            commit,
            //     tag,
            format,
            provenance,
            include_blobs,
        } => cmd_resolve(
            &base_dir,
            &uri,
            path,
            branch,
            commit,
            &format,
            provenance,
            include_blobs,
        ),
        Commands::Presign {
            uri,
            representation,
            branch,
            commit,
            ttl_seconds,
            http_url,
            token_env,
            download,
            output,
        } => cmd_presign(
            &base_dir,
            &uri,
            &representation,
            branch,
            commit,
            ttl_seconds,
            http_url,
            token_env,
            download,
            output,
        ),
        Commands::Query { uri, path, format } => cmd_query(&base_dir, &uri, &path, &format),
        Commands::Commit {
            target,
            message,
            author,
        } => cmd_commit(&base_dir, &target, &message, &author),
        Commands::History { uri, limit } => cmd_history(&base_dir, &uri, limit),
        Commands::List {
            repository,
            entity_type,
        } => cmd_list(&base_dir, repository.as_deref(), entity_type.as_deref()),
        Commands::Branch { repository, name } => {
            cmd_branch(&base_dir, &repository, name.as_deref())
        }
        Commands::Set {
            uri,
            values,
            message,
            author,
        } => cmd_set(&base_dir, &uri, &values, message.as_deref(), &author),
        Commands::Unset {
            uri,
            keys,
            message,
            author,
        } => cmd_unset(&base_dir, &uri, &keys, message.as_deref(), &author),
        Commands::Add {
            uri,
            key,
            file,
            format,
            replace,
            message,
            author,
        } => cmd_add_repr(
            &base_dir,
            &uri,
            &key,
            &file,
            &format,
            replace,
            message.as_deref(),
            &author,
        ),
        Commands::Record {
            uri,
            branch,
            output,
            prompt,
            negative_prompt,
            provider,
            model,
            parameters,
            model_parameters,
            input_refs,
            job_id,
            provenance_json,
            replace,
            message,
            author,
        } => record_cmd::run(
            &base_dir,
            record_cmd::Arguments {
                uri,
                branch,
                output,
                prompt,
                negative_prompt,
                provider,
                model,
                parameters,
                model_parameters,
                input_refs,
                job_id,
                provenance_json,
                replace,
                message,
                author,
            },
        ),
        Commands::RecordFeedback { input } => feedback_cmd::run(&base_dir, &input),
        Commands::Revert {
            repository,
            commit,
            author,
        } => cmd_revert(&base_dir, &repository, &commit, &author),
        Commands::Pull {
            url_or_name,
            skip_missing,
        } => cmd_pull(&base_dir, &url_or_name, skip_missing),
        Commands::Push {
            repository,
            remote,
            branch,
            force,
        } => cmd_push(&base_dir, &repository, &remote, branch.as_deref(), force),
        Commands::Remote(cmd) => cmd_remote(&base_dir, cmd),
        Commands::Sign { uri } => cmd_sign(&uri),
        Commands::Verify { uri } => cmd_verify(&uri),
        Commands::Switch { repository, name } => cmd_switch(&base_dir, &repository, &name),
        Commands::Head { repository, branch } => {
            cmd_head_hash(&base_dir, &repository, branch.as_deref())
        }
        Commands::Validate { uri, file } => {
            cmd_validate(&base_dir, uri.as_deref(), file.as_deref())
        }
        Commands::Schema { name, format } => cmd_schema(&name, &format),
        Commands::Diff {
            uri,
            base_branch,
            candidate_branch,
            base_commit,
            candidate_commit,
            format,
        } => cmd_diff(
            &base_dir,
            &uri,
            base_branch,
            candidate_branch,
            base_commit,
            candidate_commit,
            &format,
        ),
        Commands::Merge {
            base,
            current,
            proposed,
            format,
        } => cmd_merge(&base, &current, &proposed, &format),
        Commands::ContentHash { file } => cmd_content_hash(&file),
    };

    if let Err(err) = result {
        let rendered = if cli.verbose {
            let mut detail = format!("{err:?}");
            for cause in err.chain() {
                if let Some(px_core::PxError::LoreFailure { details, .. }) =
                    cause.downcast_ref::<px_core::PxError>()
                {
                    detail.push('\n');
                    detail.push_str(details);
                }
            }
            detail
        } else {
            format!("{err:#}")
        };
        if is_piped {
            let error_json = serde_json::json!({
                "level": "error",
                "error": rendered,
                "code": "CLI_ERROR",
            });
            eprintln!("{}", serde_json::to_string(&error_json).unwrap());
        } else {
            if cli.verbose {
                eprintln!("{rendered}");
            } else {
                eprintln!("✗ {command} failed: {rendered}");
            }
        }
        std::process::exit(1);
    }
    Ok(())
}

/// Delegate authentication to Lore so Px and Lore share one OS-keyring-backed
/// credential store. Login deliberately inherits stdio for browser/device-code
/// interaction; repository commands remain noninteractive.
///
/// The remote is derived from the active provider, not hard-coded to Portals
/// Cloud. Lore then discovers the advertised authentication endpoint from the
/// server, keeping self-hosted and cloud login on the same protocol.
fn interactive_login_args(remote: String, no_browser: bool) -> Vec<String> {
    let mut args = vec!["auth".into(), "login".into(), remote];
    if no_browser {
        args.push("--no-browser".into());
    }
    args
}

fn api_key_login_args(remote: String) -> Vec<String> {
    vec![
        "auth".into(),
        "login".into(),
        "--token-type".into(),
        "api-key".into(),
        "--token-stdin".into(),
        remote,
    ]
}

fn logout_args(remote: String) -> Vec<String> {
    vec![
        "auth".into(),
        "logout".into(),
        "--remote-url".into(),
        remote,
    ]
}

fn cmd_auth(cmd: AuthCmd, base_dir: &Path) -> Result<()> {
    use px_core::provider::portals_cloud::PORTALS_CLOUD_URL as CLOUD_REMOTE;
    let mut provider_manager = ProviderManager::new(base_dir);
    let remote = provider_manager
        .load_configured_provider()?
        .and_then(|provider| provider.lore_url_base().ok())
        .unwrap_or_else(|| CLOUD_REMOTE.to_string());
    let (args, stdin_secret): (Vec<String>, Option<String>) = match cmd {
        AuthCmd::Login {
            api_key,
            api_key_env,
            no_browser,
        } => {
            if api_key {
                let token = std::env::var(&api_key_env).with_context(|| {
                    format!(
                        "{api_key_env} is not set; inject a revocable service-account API key into CI"
                    )
                })?;
                (api_key_login_args(remote.clone()), Some(token))
            } else {
                (interactive_login_args(remote.clone(), no_browser), None)
            }
        }
        // `list` deliberately omits --with-token.
        AuthCmd::Status => (vec!["auth".into(), "list".into()], None),
        AuthCmd::Logout => (logout_args(remote.clone()), None),
    };
    let operation = args.get(1).map(String::as_str).unwrap_or("unknown");
    let binary = px_core::vcs_lore::LoreProcessRunner::binary();
    let mut command = std::process::Command::new(&binary);
    command.args(&args);
    if stdin_secret.is_some() {
        command.stdin(std::process::Stdio::piped());
    }
    let mut child = command
        .spawn()
        .with_context(|| {
            format!(
                "failed to execute `{binary} auth {operation}`; install a compatible Lore CLI and ensure it is on PATH"
            )
        })?;
    if let Some(secret) = stdin_secret {
        let mut stdin = child
            .stdin
            .take()
            .context("failed to open Lore authentication stdin")?;
        stdin
            .write_all(secret.as_bytes())
            .context("failed to send API key to Lore over stdin")?;
    }
    let status = child
        .wait()
        .context("failed while waiting for Lore authentication")?;

    if status.success() {
        if operation == "login" {
            link_identity_after_login(&remote);
        }
        return Ok(());
    }

    anyhow::bail!(
        "Lore authentication failed (exit {}); run `px auth login` in an interactive terminal and retry",
        status.code().unwrap_or(-1)
    )
}

/// Best-effort link to the hosting Portals portal so repository access granted
/// through the account reconciles to this identity without a web sign-in.
/// Only hosted remotes (`lore.<domain>`) participate; failures stay silent so
/// a missing portal never breaks `px auth login`.
fn link_identity_after_login(remote: &str) {
    let outcome = get_tokio_runtime().block_on(px_core::portal_link::reconcile_for_remote(remote));
    match outcome {
        Ok(px_core::portal_link::LinkOutcome::Linked) => {
            emit("✓ Linked identity to your Portals account for repository access.");
        }
        Ok(outcome) => {
            tracing::debug!(?outcome, remote, "portal identity link did not apply");
        }
        Err(error) => {
            tracing::debug!(%error, remote, "portal identity link failed");
        }
    }
}

#[cfg(test)]
mod auth_command_tests {
    use super::*;

    const REMOTE: &str = "lore://andresb.example:41337";

    #[test]
    fn interactive_login_uses_configured_remote() {
        assert_eq!(
            interactive_login_args(REMOTE.into(), true),
            ["auth", "login", REMOTE, "--no-browser"]
        );
    }

    #[test]
    fn api_key_login_discovers_auth_from_configured_remote() {
        assert_eq!(
            api_key_login_args(REMOTE.into()),
            [
                "auth",
                "login",
                "--token-type",
                "api-key",
                "--token-stdin",
                REMOTE
            ]
        );
    }

    #[test]
    fn logout_discovers_auth_from_configured_remote() {
        assert_eq!(
            logout_args(REMOTE.into()),
            ["auth", "logout", "--remote-url", REMOTE]
        );
    }
}

/// Prompt the user to select a provider type
fn prompt_for_provider() -> Result<String> {
    println!("Select where to store your projects:\n");
    println!("  1. Local          Free. Installs local services.");
    println!("  2. Portals Cloud  Sync and collaborate online.\n");
    print!("Enter choice [1-2]: ");
    io::stdout().flush()?;

    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    let choice = input.trim();

    match choice {
        "1" => Ok("local".to_string()),
        "2" => Ok("portals-cloud".to_string()),
        _ => {
            // Accept direct provider names as well
            if choice == "local" || choice == "portals-cloud" || choice == "remote" {
                Ok(choice.to_string())
            } else {
                anyhow::bail!("Invalid choice. Please enter 1, 2, or a provider name.")
            }
        }
    }
}

/// Get LoreBackend with precedence: env vars > provider config > defaults
fn get_lore_backend(base_dir: &Path) -> LoreBackend {
    LoreBackend::from_px_home(base_dir)
}

/// Open a repository, honoring the optional version-control backend.
///
/// When a version-control backend is configured (valid `provider.toml`), the
/// repository is opened in versioned mode and VCS operations are available.
/// Otherwise the repository is opened in unversioned mode: filesystem
/// reads/writes work, but VCS-only operations fail with an informative
/// [`PxError::BackendNotConfigured`] error.
fn open_repo(base_dir: &Path, repository: &str) -> Result<Repository> {
    px_core::repo_config::validate_repository_name(repository)?;
    let repo_path = base_dir.join(repository);
    let vcs: Option<Box<dyn px_core::vcs::VcsBackend>> = Some(Box::new(get_lore_backend(base_dir)));
    Repository::open_optional(&repo_path, vcs).map_err(|e| anyhow::anyhow!(e))
}

/// Return a configured VCS backend for CLI-initiated VCS operations, or a
/// clear error when none is configured.
fn require_backend(base_dir: &Path, operation: &str) -> Result<Box<dyn px_core::vcs::VcsBackend>> {
    let _ = operation;
    Ok(Box::new(get_lore_backend(base_dir)))
}

fn cmd_init(
    base_dir: &Path,
    repository: Option<&str>,
    provider_opt: Option<String>,
    remote_url: Option<String>,
    workspace_id: Option<String>,
    remote: Option<&str>,
    reset: bool,
) -> Result<()> {
    // ── Step 0: Reset provider config if requested ────────
    if reset {
        let config_path = base_dir.join("provider.toml");
        if config_path.exists() {
            std::fs::remove_file(&config_path).context("failed to reset provider configuration")?;
            emit("✓ Reset provider configuration.");
        }
    }

    // ── Step 1: Check if provider is configured ────────
    let mut provider_manager = ProviderManager::new(base_dir);
    let provider_configured = provider_manager.load_configured_provider()?.is_some();

    // ── Step 2: Configure provider if requested or on first run ────────
    let should_configure_provider = provider_opt.is_some()
        || (!provider_configured && (repository.is_some() || repository.is_none()));

    if should_configure_provider {
        let provider_str = if let Some(p) = provider_opt {
            p
        } else {
            prompt_for_provider()?
        };

        let provider_type = ProviderType::parse_from_str(&provider_str)
            .context(format!("invalid provider type '{provider_str}'"))?;

        let factory = ProviderFactory::new(base_dir);
        let provider = match provider_type {
            ProviderType::Local => factory.create_provider(ProviderType::Local)?,
            ProviderType::PortalsCloud => factory.create_provider(ProviderType::PortalsCloud)?,
            ProviderType::Remote => {
                let url = remote_url
                    .as_ref()
                    .context("remote provider requires --remote-url")?;
                let ws_id = workspace_id
                    .as_ref()
                    .context("remote provider requires --workspace-id")?;
                factory.create_remote_provider(url, ws_id)?
            }
        };

        provider_manager.set_active_provider(provider.clone());
        provider_manager
            .save_provider_config(provider.as_ref())
            .context("failed to save provider configuration")?;

        // Initialize and verify the provider
        match provider_type {
            ProviderType::Local => emit("Setting up local services..."),
            ProviderType::PortalsCloud => emit("Connecting to Portals Cloud..."),
            ProviderType::Remote => emit("Configuring remote provider..."),
        }

        let rt = get_tokio_runtime();
        rt.block_on(provider.initialize())
            .context("failed to initialize provider")?;

        emit(format!(
            "✓ Ready. PX is configured with {}.",
            provider.name()
        ));
    }

    // ── Step 3: Initialize repository repository if name given ───────────
    if let Some(universe_name) = repository {
        let provider_type = provider_manager
            .active_provider()
            .map(|p| p.provider_type())
            .unwrap_or(ProviderType::Local);

        // Install dependencies based on provider type
        let installer = LoreInstaller::new(None);
        match provider_type {
            ProviderType::Local => {
                emit("Installing Lore dependencies...");
                installer.install_all()?;
                emit("✓ Lore CLI and server installed.");
            }
            _ => {
                emit("Installing Lore CLI...");
                installer.install_cli()?;
                emit("✓ Lore CLI installed.");
            }
        }

        // For Local provider, ensure the server is running before init
        if provider_type == ProviderType::Local {
            emit("Starting local Lore server...");
            let rt = get_tokio_runtime();
            let server_manager = ServerManager::new(base_dir);
            rt.block_on(server_manager.ensure_running())?;
            emit("✓ Local Lore server is running.");
        }

        cmd_init_universe(base_dir, universe_name, remote)?;
    } else if !should_configure_provider {
        // No repository, no --provider → nothing to do
        anyhow::bail!("Usage: px init <repository>  or  px init --provider <type>");
    }

    Ok(())
}

fn cmd_init_universe(base_dir: &Path, repository: &str, remote: Option<&str>) -> Result<()> {
    px_core::repo_config::validate_repository_name(repository)?;
    // 1. Create a temporary path for atomic initialization
    // Use a non-dot, valid resource_id prefix so LoreBackend::init (which derives
    // repo_id from path.file_name()) never creates grpcs://…/.__px_init_… on the
    // remote — that name is rejected by store.validate_resource (dot-prefix).
    // The temp is still hidden from `px list` because it is renamed atomically
    // to `base_dir/<repository>` on success; the dot was never needed for listing.
    let tmp_suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    // Use repository name in tmp so LoreBackend::init (which derives repo_id from
    // path.file_name()) creates the intended remote, not a generic px_init_… .
    // Still atomic: tmp is created then renamed to final. Sanitize to valid id.
    let safe_repo = repository
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>();
    let tmp_path = base_dir.join(format!("{}_{}", safe_repo, tmp_suffix));

    // 2. Perform initialization in temporary path
    emit("Creating repository repository...");
    let vcs: Option<Box<dyn px_core::vcs::VcsBackend>> =
        if px_core::provider::version_control_configured(base_dir) {
            Some(Box::new(LoreBackend::from_px_home(base_dir)))
        } else {
            None
        };
    let result = Repository::init_optional(&tmp_path, repository, vcs);

    match result {
        Ok(_repo) => {
            // 3. Success: rename to final destination
            let final_path = base_dir.join(repository);
            std::fs::rename(&tmp_path, &final_path).context(format!(
                "failed to move initialized repository to {}",
                final_path.display()
            ))?;

            emit(format!(
                "✓ Initialized repository '{repository}' at {}",
                final_path.display()
            ));

            if final_path.join(".lore").is_dir() {
                LoreBackend::update_checkout_path(&final_path)?;
            }
            if let Some(url) = remote {
                let repo = open_repo(base_dir, repository)?;
                px_core::repo_config::set_remote(&final_path, repository, url, "custom")?;
                repo.add_remote("origin", url)
                    .context(format!("failed to add remote origin '{url}'"))?;
                emit(format!("  Added remote 'origin' → {url}"));
            }
            Ok(())
        }
        Err(e) => {
            // 4. Failure: clean up temporary path
            std::fs::remove_dir_all(&tmp_path).ok();
            Err(e.into())
        }
    }
}

fn cmd_install(base_dir: &Path, target: &str) -> Result<()> {
    match target {
        "uv" => {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let mut installer = px_plugin::uv::UvInstaller::new(base_dir);
            if let Some(path) = std::env::var_os("PX_UV_PATH") {
                installer = installer.with_override(path.into());
            }
            let path = runtime
                .block_on(installer.ensure())
                .map_err(anyhow::Error::msg)?;
            println!("{}", serde_json::json!({"uv":path,"available":true}));
        }
        "lore" => {
            let installer = LoreInstaller::new(None);
            emit("Installing Lore CLI and server...");
            installer.install_all()?;
            emit("✓ Lore CLI and server installed successfully.");
        }
        "mcp" => {
            emit("px-mcp-server is bundled with the standard PX installer.");
            emit("To repair a missing MCP server, rerun:");
            emit("  curl -fsSL https://portals.works/api/px/download | bash");
            emit("");
            emit("To use with Codex, add to your config:");
            emit(r#"  "mcpServers": { "px": { "command": "px-mcp-server" } }"#);
        }
        _ => anyhow::bail!(
            "Unknown target '{}'. Available: 'lore', 'mcp', 'uv'",
            target
        ),
    }
    Ok(())
}

fn cmd_choose(base_dir: &Path, cmd: ChooseCmd) -> Result<()> {
    match cmd {
        ChooseCmd::Backend {
            provider,
            remote_url,
            workspace_id,
            reset,
        } => {
            if reset {
                let config_path = base_dir.join("provider.toml");
                if config_path.exists() {
                    std::fs::remove_file(&config_path)
                        .context("failed to reset provider configuration")?;
                    emit("✓ Reset provider configuration.");
                }
            }
            let provider_type = ProviderType::parse_from_str(&provider)
                .context(format!("invalid provider type '{provider}'"))?;

            let factory = ProviderFactory::new(base_dir);
            let provider = match provider_type {
                ProviderType::Local => factory.create_provider(ProviderType::Local)?,
                ProviderType::PortalsCloud => {
                    factory.create_provider(ProviderType::PortalsCloud)?
                }
                ProviderType::Remote => {
                    let url = remote_url
                        .as_ref()
                        .context("remote provider requires --remote-url")?;
                    let ws_id = workspace_id
                        .as_ref()
                        .context("remote provider requires --workspace-id")?;
                    factory.create_remote_provider(url, ws_id)?
                }
            };

            let mut provider_manager = ProviderManager::new(base_dir);
            provider_manager.set_active_provider(provider.clone());
            provider_manager
                .save_provider_config(provider.as_ref())
                .context("failed to save provider configuration")?;

            // Initialize and verify the provider
            let rt = get_tokio_runtime();
            rt.block_on(provider.initialize())
                .context("failed to initialize provider")?;

            emit(format!("✓ Switched to {}.", provider.name()));
            emit(format!("  Type: {}", provider_type.as_str()));
            if let Some(url) = &remote_url {
                emit(format!("  Remote URL: {}", url));
            }
            if let Some(ws_id) = &workspace_id {
                emit(format!("  Workspace ID: {}", ws_id));
            }
        }
    }
    Ok(())
}

fn cmd_backend(base_dir: &Path, cmd: BackendCmd) -> Result<()> {
    match cmd {
        BackendCmd::Configure {
            backend,
            endpoint,
            workspace_id,
            initial_commit,
            no_initial_commit,
        } => {
            if initial_commit && no_initial_commit {
                anyhow::bail!("--initial-commit and --no-initial-commit are mutually exclusive");
            }

            let provider_type = match backend.as_str() {
                "local" => ProviderType::Local,
                "remote" => ProviderType::Remote,
                other => {
                    anyhow::bail!("Unknown backend '{}'. Available: 'local', 'remote'", other)
                }
            };

            let factory = ProviderFactory::new(base_dir);
            let provider = match provider_type {
                ProviderType::Local => factory.create_provider(ProviderType::Local)?,
                ProviderType::Remote => {
                    let url = endpoint
                        .as_ref()
                        .context("remote backend requires --endpoint <url>")?;
                    let ws_id = workspace_id
                        .clone()
                        .unwrap_or_else(|| "default".to_string());
                    factory.create_remote_provider(url, &ws_id)?
                }
                ProviderType::PortalsCloud => {
                    anyhow::bail!("'portals-cloud' is not supported as a `px backend` backend")
                }
            };

            let mut provider_manager = ProviderManager::new(base_dir);
            provider_manager.set_active_provider(provider.clone());
            provider_manager
                .save_provider_config(provider.as_ref())
                .context("failed to save provider configuration")?;

            let rt = get_tokio_runtime();
            rt.block_on(provider.initialize())
                .context("failed to initialize provider")?;

            emit(format!("✓ Configured {} backend.", provider_type.as_str()));
            if let Some(url) = &endpoint {
                emit(format!("  Endpoint: {}", url));
            }
            if let Some(ws_id) = &workspace_id {
                emit(format!("  Workspace ID: {}", ws_id));
            }

            if no_initial_commit {
                emit("  Skipped initial commit for existing repositories (--no-initial-commit).");
            } else {
                bootstrap_repositories(base_dir, initial_commit)?;
            }
        }
        BackendCmd::Status => {
            if px_core::provider::version_control_configured(base_dir) {
                let mut provider_manager = ProviderManager::new(base_dir);
                if let Some(provider) = provider_manager.load_configured_provider()? {
                    emit(format!(
                        "✓ Version-control backend configured: {}",
                        provider.name()
                    ));
                    emit(format!("  Type: {}", provider.provider_type().as_str()));
                    if let Ok(url) = provider.lore_url_base() {
                        emit(format!("  Lore URL: {}", url));
                    }
                    emit(format!("  Workspace ID: {}", provider.workspace_id()));
                } else {
                    emit("Version-control backend configured (no provider details).");
                }
            } else {
                emit("No version-control backend configured. Run 'px configure local'.");
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

fn cmd_configure(base_dir: &Path, args: ConfigureArgs) -> Result<()> {
    // Handle `px configure status` subcommand explicitly.
    if let Some(ConfigureCmd::Status) = args.cmd {
        return cmd_configure_status(base_dir);
    }
    // Bare `px configure` with no provider and no flags → show status.
    let provider_raw = args.provider.clone().or_else(|| args.provider_flag.clone());
    let has_set_flags = args.remote_url.is_some()
        || args.workspace_id.is_some()
        || args.reset
        || args.force
        || args.initial_commit
        || args.no_initial_commit;
    if provider_raw.is_none() && !has_set_flags {
        return cmd_configure_status(base_dir);
    }
    // Handle `px configure status` passed as positional `status`.
    if let Some(p) = &provider_raw
        && p == "status"
        && !has_set_flags
        && args.cmd.is_none()
    {
        return cmd_configure_status(base_dir);
    }
    if args.initial_commit && args.no_initial_commit {
        anyhow::bail!("--initial-commit and --no-initial-commit are mutually exclusive");
    }
    let provider_str = provider_raw
        .as_deref()
        .context("provider type required: local, portals-cloud, or remote (e.g. `px configure local` or `px configure remote --remote-url lore://host:41337`)")?;
    let provider_type = ProviderType::parse_from_str(provider_str)
        .with_context(|| format!("invalid provider type '{provider_str}'"))?;
    // Validate remote URL requirement.
    if provider_type == ProviderType::Remote && args.remote_url.is_none() {
        // Check if existing config has it when not resetting? Still require explicit for clarity.
        anyhow::bail!(
            "remote provider requires --remote-url <lore://host:41337> (alias: --endpoint)"
        );
    }
    if provider_type != ProviderType::Remote && args.remote_url.is_some() {
        emit(format!(
            "warning: --remote-url is ignored for provider '{}'",
            provider_type.as_str()
        ));
    }
    let old_default = LoreBackend::configured_server_url(base_dir);
    let migrations =
        px_core::repo_config::plan_remote_migration(base_dir, &old_default, args.force)?;
    // Validate every argument before touching the existing configuration. In
    // particular, `px configure --reset` must not erase a working provider
    // before reporting that a provider type is required.
    let factory = ProviderFactory::new(base_dir);
    let provider = match provider_type {
        ProviderType::Local => factory.create_provider(ProviderType::Local)?,
        ProviderType::PortalsCloud => {
            if let Some(ws) = &args.workspace_id {
                let p = px_core::provider::portals_cloud::PortalsCloudProvider::new()
                    .with_workspace_id(ws);
                std::sync::Arc::new(p) as std::sync::Arc<dyn px_core::provider::Provider>
            } else {
                factory.create_provider(ProviderType::PortalsCloud)?
            }
        }
        ProviderType::Remote => {
            let url = args.remote_url.as_ref().unwrap();
            let ws_id = args
                .workspace_id
                .clone()
                .unwrap_or_else(|| "default".to_string());
            factory.create_remote_provider(url, &ws_id)?
        }
    };
    let mut provider_manager = ProviderManager::new(base_dir);
    provider_manager.set_active_provider(provider.clone());
    provider_manager
        .save_provider_config(provider.as_ref())
        .context("failed to save provider configuration")?;
    let rt = get_tokio_runtime();
    rt.block_on(provider.initialize())
        .context("failed to initialize provider")?;
    if args.reset {
        emit("✓ Reset provider configuration.");
    }
    emit(format!("✓ Configured {} backend.", provider_type.as_str()));
    let new_default = provider.lore_url_base()?;
    for migration in migrations {
        if migration.update {
            px_core::repo_config::set_remote(
                &base_dir.join(&migration.repository),
                &migration.repository,
                &new_default,
                "default",
            )?;
            emit(format!(
                "  Updated '{}' remote to {new_default}",
                migration.repository
            ));
        } else {
            emit(format!(
                "Repository {} has custom remote URL {}. Not updated. Use px remote set {} <url> to change manually.",
                migration.repository, migration.previous, migration.repository
            ));
        }
    }
    if let Ok(url) = provider.lore_url_base() {
        emit(format!("  Lore URL: {}", url));
    }
    emit(format!("  Workspace ID: {}", provider.workspace_id()));
    if let Some(url) = &args.remote_url
        && provider_type == ProviderType::Remote
    {
        emit(format!("  Remote URL: {}", url));
    }
    if args.no_initial_commit {
        emit("  Skipped initial commit for existing repositories (--no-initial-commit).");
    } else {
        bootstrap_repositories(base_dir, args.initial_commit)?;
    }
    Ok(())
}

fn cmd_configure_status(base_dir: &Path) -> Result<()> {
    if px_core::provider::version_control_configured(base_dir) {
        let mut provider_manager = ProviderManager::new(base_dir);
        if let Some(provider) = provider_manager.load_configured_provider()? {
            emit(format!(
                "✓ Version-control backend configured: {}",
                provider.name()
            ));
            emit(format!("  Type: {}", provider.provider_type().as_str()));
            if let Ok(url) = provider.lore_url_base() {
                emit(format!("  Lore URL: {}", url));
            }
            emit(format!("  Workspace ID: {}", provider.workspace_id()));
            // Also show health via status check (best-effort, no exit code).
            let rt = get_tokio_runtime();
            if let Ok(healthy) = rt.block_on(provider.health_check()) {
                emit(format!("  Healthy: {}", if healthy { "Yes" } else { "No" }));
            }
        } else {
            emit("Version-control backend configured (no provider details).");
        }
    } else {
        emit(
            "No version-control backend configured. Run 'px configure local' or 'px configure remote --remote-url lore://host:41337'.",
        );
        std::process::exit(1);
    }
    Ok(())
}

/// Offer to create an initial commit for repositories that exist on the
/// filesystem but were created before a version-control backend was configured.
fn bootstrap_repositories(base_dir: &Path, assume_yes: bool) -> Result<()> {
    if !px_core::provider::version_control_configured(base_dir) {
        return Ok(());
    }

    let mut candidates = Vec::new();
    if let Ok(entries) = std::fs::read_dir(base_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && path.join("repository.yaml").exists() {
                candidates.push(path);
            }
        }
    }
    candidates.sort();

    if candidates.is_empty() {
        emit("  No existing repositories to bootstrap.");
        return Ok(());
    }

    for repo_dir in candidates {
        let name = repo_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("(unnamed)");

        let vcs: Box<dyn px_core::vcs::VcsBackend> = Box::new(get_lore_backend(base_dir));
        let repo = match Repository::open_optional(&repo_dir, Some(vcs)) {
            Ok(repo) => repo,
            Err(e) => {
                emit(format!("  ⚠ Skipping '{}': {}", name, e));
                continue;
            }
        };

        // Skip repos that already have a VCS head.
        if repo.head_hash().is_ok() {
            emit(format!("  ✓ '{}' already versioned.", name));
            continue;
        }

        let proceed = if assume_yes {
            true
        } else {
            let mut input = String::new();
            print!("  Bootstrap '{}' with an initial commit? [Y/n] ", name);
            io::stdout().flush().ok();
            io::stdin().read_line(&mut input)?;
            let trimmed = input.trim().to_ascii_lowercase();
            !(trimmed == "n" || trimmed == "no")
        };

        if !proceed {
            emit(format!("  Skipped '{}'.", name));
            continue;
        }

        match repo.bootstrap_vcs(INITIAL_COMMIT_MESSAGE, "px") {
            Ok(hash) => emit(format!("  ✓ Bootstrapped '{}' at {}.", name, hash)),
            Err(e) => emit(format!("  ⚠ Failed to bootstrap '{}': {}", name, e)),
        }
    }
    Ok(())
}

const INITIAL_COMMIT_MESSAGE: &str = "Initialize existing PX repository";

fn cmd_doctor(base_dir: &Path, repair: bool) -> Result<()> {
    let doctor = PxDoctor::new(base_dir);

    // Check configured provider type
    let mut provider_manager = ProviderManager::new(base_dir);
    let provider_type = provider_manager
        .load_configured_provider()
        .map(|p| p.map(|p| p.provider_type()))
        .unwrap_or(None);

    // Repair is now provider-aware: local repairs manage the daemon, remote
    // repairs are limited to non-daemon checks (e.g. PX home creation, CLI
    // install) and otherwise report actionable guidance per check.

    // Use shared tokio runtime for async doctor operations
    let rt = get_tokio_runtime();

    let report = rt
        .block_on(doctor.diagnose())
        .context("failed to run diagnostics")?;

    if std::io::stdout().is_terminal() {
        emit("PX Doctor Report");
        emit("==================");

        // Add provider context message
        if let Some(pt) = provider_type {
            match pt {
                ProviderType::Local => {
                    emit("Provider: local");
                }
                ProviderType::Remote | ProviderType::PortalsCloud => {
                    emit(format!("Provider: {}", pt.as_str()));
                }
            }
        } else {
            emit("Provider: not configured");
        }
        emit(String::new());

        for check in &report.checks {
            let status = if check.passed { "✓" } else { "✗" };
            let severity = match check.severity {
                px_core::server::CheckSeverity::Info => "INFO",
                px_core::server::CheckSeverity::Warning => "WARN",
                px_core::server::CheckSeverity::Error => "ERROR",
            };
            emit(format!("{} [{}] {}", status, severity, check.name));
            if !check.message.is_empty() {
                emit(format!("  {}", check.message));
            }
        }

        let passed = report.checks.iter().filter(|c| c.passed).count();
        let total = report.checks.len();
        emit(String::new());
        emit(format!("Summary: {}/{} checks passed", passed, total));
    } else {
        // Manual JSON output for report since it doesn't implement Serialize
        let checks_json: Vec<serde_json::Value> = report
            .checks
            .iter()
            .map(|c| {
                serde_json::json!({
                    "name": c.name,
                    "passed": c.passed,
                    "severity": format!("{:?}", c.severity),
                    "message": c.message,
                })
            })
            .collect();
        let output = serde_json::json!({
            "px_home": report.px_home,
            "checks": checks_json,
        });
        println!("{}", serde_json::to_string_pretty(&output)?);
    }

    if repair {
        let repair_report = rt
            .block_on(doctor.repair(&report))
            .context("failed to run repairs")?;

        if std::io::stdout().is_terminal() {
            emit(String::new());
            emit("Repair Results");
            emit("===============");
            for repair_result in &repair_report.repairs {
                let status = if repair_result.success { "✓" } else { "✗" };
                emit(format!("{} {}", status, repair_result.check_name));
                emit(format!("  {}", repair_result.message));
            }
        } else {
            // Manual JSON output for repair report since it doesn't implement Serialize
            let repairs_json: Vec<serde_json::Value> = repair_report
                .repairs
                .iter()
                .map(|r| {
                    serde_json::json!({
                        "check_name": r.check_name,
                        "success": r.success,
                        "message": r.message,
                    })
                })
                .collect();
            let output = serde_json::json!({
                "repairs": repairs_json,
            });
            println!("{}", serde_json::to_string_pretty(&output)?);
        }
    }

    Ok(())
}

fn cmd_publish(base_dir: &Path, repository: &str) -> Result<()> {
    let repo = open_repo(base_dir, repository)?;
    repo.push(Some("origin"), None, false)
        .context("failed to publish to remote")?;
    emit_action(format!("✓ Published '{repository}'."));
    Ok(())
}

#[derive(Default, serde::Serialize)]
struct RepositoryStatusReport {
    current_branch: Option<String>,
    new: Vec<String>,
    modified: Vec<String>,
    deleted: Vec<String>,
    representation_only: Vec<String>,
    pending_outbound_commits: bool,
    #[serde(skip)]
    current_revision: Option<String>,
}

fn status_flag(data: &serde_json::Value, name: &str) -> bool {
    data.get(name).is_some_and(|value| match value {
        serde_json::Value::Bool(value) => *value,
        serde_json::Value::Number(value) => value.as_u64().unwrap_or_default() > 0,
        serde_json::Value::String(value) => value == "true" || value == "1",
        _ => false,
    })
}

fn status_path(data: &serde_json::Value) -> Option<String> {
    ["path", "targetPath", "file", "name"]
        .iter()
        .find_map(|key| data.get(key).and_then(serde_json::Value::as_str))
        .map(ToOwned::to_owned)
}

fn parse_repository_status(output: &str) -> RepositoryStatusReport {
    let mut report = RepositoryStatusReport::default();
    for line in output.lines() {
        let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(tag) = event.get("tagName").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let data = event.get("data").unwrap_or(&serde_json::Value::Null);
        if tag == "repositoryStatusRevision" {
            report.pending_outbound_commits = status_flag(data, "isLocalAhead");
            report.current_revision = data
                .get("revision")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned);
        } else if tag == "repositoryStatusFile" {
            let Some(path) = status_path(data) else {
                continue;
            };
            if status_flag(data, "flagAdded") {
                report.new.push(path);
            } else if status_flag(data, "flagDeleted") {
                report.deleted.push(path);
            } else if status_flag(data, "flagModified") {
                report.modified.push(path);
            }
        }
    }
    report
}

fn is_representation_only_change(repo: &Repository, path: &str, revision: Option<&str>) -> bool {
    let Some((entity_type, entity_id)) = path
        .strip_suffix(".yaml")
        .and_then(|path| path.split_once('/'))
    else {
        return false;
    };
    let Some(revision) = revision else {
        return false;
    };
    let entity_type = EntityType::new(entity_type);
    let Ok(current) = repo.read_manifest(&entity_type, entity_id) else {
        return false;
    };
    let Ok(committed) = repo.read_manifest_at_ref(&entity_type, entity_id, revision) else {
        return false;
    };
    let Ok(mut current) = serde_json::to_value(current) else {
        return false;
    };
    let Ok(mut committed) = serde_json::to_value(committed) else {
        return false;
    };
    let current_representations = current
        .as_object_mut()
        .and_then(|manifest| manifest.remove("representations"));
    let committed_representations = committed
        .as_object_mut()
        .and_then(|manifest| manifest.remove("representations"));
    current_representations != committed_representations && current == committed
}

#[cfg(test)]
mod repository_status_tests {
    use super::*;

    #[test]
    fn classifies_lore_status_events() {
        let report = parse_repository_status(
            r#"{"tagName":"repositoryStatusRevision","data":{"isLocalAhead":1}}
{"tagName":"repositoryStatusFile","data":{"path":"character/woody.yaml","flagModified":true}}
{"tagName":"repositoryStatusFile","data":{"path":"character/buzz.yaml","flagAdded":true}}
{"tagName":"repositoryStatusFile","data":{"path":"character/bo.yaml","flagDeleted":true}}"#,
        );
        assert_eq!(report.new, ["character/buzz.yaml"]);
        assert_eq!(report.modified, ["character/woody.yaml"]);
        assert_eq!(report.deleted, ["character/bo.yaml"]);
        assert!(report.pending_outbound_commits);
    }
}

fn cmd_status(base_dir: &Path, repository: Option<&str>) -> Result<()> {
    if let Some(repository) = repository {
        let repo = open_repo(base_dir, repository)?;
        let output = px_core::vcs_lore::LoreProcessRunner::run(
            ["--json", "status", "--scan", "--non-interactive"],
            Some(&repo.root),
        )
        .context("failed to scan repository status")?;
        let mut report = parse_repository_status(&output);
        report.current_branch = Some(
            repo.current_branch()
                .context("failed to identify current branch")?,
        );
        let revision = report.current_revision.clone();
        let representation_only: Vec<_> = report
            .modified
            .iter()
            .filter(|path| is_representation_only_change(&repo, path, revision.as_deref()))
            .cloned()
            .collect();
        report
            .modified
            .retain(|path| !representation_only.contains(path));
        report.representation_only = representation_only;
        if std::io::stdout().is_terminal() {
            println!("Branch: {}", report.current_branch.as_deref().unwrap());
            for (label, paths) in [
                ("New", &report.new),
                ("Modified", &report.modified),
                ("Deleted", &report.deleted),
                ("Representation-only", &report.representation_only),
            ] {
                if !paths.is_empty() {
                    println!("{label}:");
                    for path in paths {
                        println!("  {path}");
                    }
                }
            }
            if report.pending_outbound_commits {
                println!("Pending outbound commits");
            }
        } else {
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        return Ok(());
    }
    let mut provider_manager = ProviderManager::new(base_dir);

    if let Some(provider) = provider_manager.load_configured_provider()? {
        let rt = get_tokio_runtime();

        let status = rt
            .block_on(provider.status())
            .context("failed to get provider status")?;

        if std::io::stdout().is_terminal() {
            emit("PX Status");
            emit("==========");
            emit(format!("Provider: {}", status.provider_type.as_str()));
            emit(format!(
                "Ready: {}",
                if status.ready { "Yes" } else { "No" }
            ));
            emit(format!(
                "Healthy: {}",
                if status.healthy { "Yes" } else { "No" }
            ));
            emit(format!("URL: {}", status.url_base));
            emit(format!("Workspace: {}", status.workspace_id));
            emit(format!("Message: {}", status.message));
        } else {
            // Manual JSON output for status since it doesn't implement Serialize
            let output = serde_json::json!({
                "provider_type": format!("{:?}", status.provider_type),
                "ready": status.ready,
                "healthy": status.healthy,
                "url_base": status.url_base,
                "workspace_id": status.workspace_id,
                "message": status.message,
            });
            println!("{}", serde_json::to_string_pretty(&output)?);
        }
    } else {
        emit("No provider configured. Run 'px init' to setup.");
    }

    Ok(())
}

/// Whether a failure looks like a repository access denial — the shape that
/// the portal link handshake can heal when access was granted through the
/// account but not yet reconciled to this identity.
fn error_suggests_denied_access(error: &anyhow::Error) -> bool {
    let chain = format!("{error:#}").to_lowercase();
    [
        "forbidden",
        "permission denied",
        "unauthorized",
        "access denied",
        "not authorized",
        "http 401",
        "http 403",
        "status 401",
        "status 403",
    ]
    .iter()
    .any(|needle| chain.contains(needle))
}

fn cmd_sync(base_dir: &Path, repository: &str, skip_missing: bool, force: bool) -> Result<()> {
    // Keep sync consistent with `px pull`: reconcile manifests only, then
    // publish any local commits. Representation blobs stay on the server.
    let run = |base_dir: &Path| -> Result<()> {
        cmd_pull(base_dir, repository, skip_missing)
            .context("failed to sync manifests from remote")?;
        let repo = open_repo(base_dir, repository)?;
        repo.push(None, None, force)
            .context("failed to push local changes during sync")?;
        Ok(())
    };
    match run(base_dir) {
        Ok(()) => {
            emit_action(format!("✓ Synced '{repository}'."));
            Ok(())
        }
        Err(error) => {
            if !error_suggests_denied_access(&error) {
                return Err(error);
            }
            // Repository access granted through the Portals account reconciles
            // via the link handshake; on a hosted remote, link once and retry.
            let server = px_core::repo_config::repository_server(
                &base_dir.join(repository),
                repository,
                &LoreBackend::configured_server_url(base_dir),
            )?;
            let outcome = get_tokio_runtime()
                .block_on(px_core::portal_link::reconcile_for_remote(&server))?;
            if outcome != px_core::portal_link::LinkOutcome::Linked {
                return Err(error);
            }
            tracing::debug!(repository, "portal link succeeded; retrying sync");
            run(base_dir)?;
            emit_action(format!("✓ Synced '{repository}'."));
            Ok(())
        }
    }
}

/// Get or create a shared tokio runtime for async operations
fn get_tokio_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Runtime::new().expect("failed to create tokio runtime"))
}

/// Ensure the provider is ready for remote operations.
///
/// This function loads the configured provider and calls ensure_ready() on it.
/// For the local provider, this ensures the Lore server is running (including
/// crash recovery from stale locks). For remote/cloud providers, this performs
/// any necessary initialization.
///
/// This should be called before any operation that may make gRPC calls to the
/// Lore server, such as listing repositories, resolving URIs, or listing entities.
fn ensure_provider_ready_for_remote_ops(base_dir: &Path) -> Result<()> {
    use px_core::provider::ProviderManager;

    let mut provider_manager = ProviderManager::new(base_dir);
    if let Some(provider) = provider_manager.load_configured_provider()? {
        let rt = get_tokio_runtime();
        rt.block_on(provider.ensure_ready())
            .context("failed to ensure provider is ready")?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_create(
    base_dir: &Path,
    repository: &str,
    entity_type_str: &str,
    entity_id: &str,
    name: &str,
    author: &str,
    properties: &[(String, String)],
    message: Option<&str>,
) -> Result<()> {
    let entity_type = EntityType::new(entity_type_str);
    let repo = open_repo(base_dir, repository)?;
    let properties = properties
        .iter()
        .map(|(key, value)| (key.clone(), yaml_from_json_or_string(value)))
        .collect();
    let (_manifest, hash) = repo
        .create_entity_with_properties_and_message(
            &entity_type,
            entity_id,
            name,
            author,
            properties,
            message,
        )
        .context("failed to create entity")?;
    emit_action(format!(
        "✓ created {entity_type} {entity_id}  [{}]",
        &hash[..hash.len().min(12)]
    ));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_resolve(
    base_dir: &Path,
    uri_str: &str,
    path: Option<String>,
    branch: Option<String>,
    commit: Option<String>,
    format: &str,
    provenance: bool,
    include_blobs: bool,
) -> Result<()> {
    // Ensure provider is ready for remote operations (unless explicitly local)
    if std::env::var("PX_RESOLVE_SOURCE").ok().as_deref() != Some("local") {
        ensure_provider_ready_for_remote_ops(base_dir)?;
    }
    let resolver = Resolver::new(base_dir);
    let wants_provenance = provenance || include_blobs;
    let options = ResolveOptions {
        source: None,
        branch,
        commit,
        path,
        recursive: Some(!wants_provenance),
        max_depth: None,
        provenance: Some(wants_provenance),
        include_blobs: Some(include_blobs),
    };
    let result = resolver
        .resolve(uri_str, &options)
        .context(format!("failed to resolve '{uri_str}'"))?;

    let fmt = resolve_output_format(format);
    match result {
        ResolveResult::Full(manifest) => match fmt.as_str() {
            "json" => println!("{}", serde_json::to_string_pretty(&manifest)?),
            _ => println!("{}", serde_yaml::to_string(&manifest)?),
        },
        ResolveResult::Provenance(envelope) => match fmt.as_str() {
            "json" => println!("{}", serde_json::to_string_pretty(&envelope)?),
            _ => println!("{}", serde_yaml::to_string(&envelope)?),
        },
        ResolveResult::Subtree(value) => match fmt.as_str() {
            "yaml" => {
                let yaml: serde_yaml::Value = serde_json::from_value(value)?;
                println!("{}", serde_yaml::to_string(&yaml)?);
            }
            _ => println!("{}", serde_json::to_string_pretty(&value)?),
        },
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_presign(
    base_dir: &Path,
    uri: &str,
    representation: &str,
    branch: Option<String>,
    commit: Option<String>,
    ttl_seconds: Option<u64>,
    http_url: Option<String>,
    token_env: Option<String>,
    download: Option<PathBuf>,
    output: Option<PathBuf>,
) -> Result<()> {
    // Ensure provider is ready for remote operations (unless explicitly local)
    if std::env::var("PX_RESOLVE_SOURCE").ok().as_deref() != Some("local") {
        ensure_provider_ready_for_remote_ops(base_dir)?;
    }
    let bearer_token = token_env
        .as_deref()
        .map(|name| {
            std::env::var(name)
                .with_context(|| format!("token environment variable '{name}' is not set"))
        })
        .transpose()?;
    let options = PresignOptions {
        branch,
        commit,
        ttl_seconds,
        lore_http_url: http_url,
        bearer_token,
    };
    let result = get_tokio_runtime()
        .block_on(Resolver::new(base_dir).presign_representation(uri, representation, &options))
        .with_context(|| format!("failed to presign '{uri}' representation '{representation}'"))?;

    if let Some(download_destination) = download {
        let entity = parse_entity_uri(uri)?;
        let manifest = match Resolver::new(base_dir).resolve(uri, &ResolveOptions::default())? {
            ResolveResult::Full(manifest) => manifest,
            _ => anyhow::bail!("representation download requires a full entity manifest"),
        };
        let asset_uri = manifest
            .representations
            .get(representation)
            .and_then(|value| value.uri.as_deref())
            .ok_or_else(|| anyhow::anyhow!("representation '{representation}' has no local URI"))?;
        let destination = output
            .or_else(|| {
                (!download_destination.as_os_str().is_empty()).then_some(download_destination)
            })
            .unwrap_or_else(|| {
                base_dir
                    .join(&entity.repository)
                    .join(entity.entity_type.directory_name())
                    .join(&entity.entity_id)
                    .join(asset_uri)
            });
        let present = destination.is_file()
            && px_core::ContentHash::from_file(&destination)
                .map(|hash| hash.as_str() == result.address.split('-').next().unwrap_or_default())
                .unwrap_or(false);
        if !present {
            let bytes = get_tokio_runtime()
                .block_on(async { reqwest::get(&result.url).await?.bytes().await })
                .context("failed to download presigned representation")?;
            if let Some(parent) = destination.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&destination, bytes)?;
        }
        println!("{}", destination.display());
        return Ok(());
    }

    if std::io::stdout().is_terminal() {
        println!("URL: {}", result.url);
        println!(
            "Expires at: {} ({})",
            result.expires_at,
            format_presign_expiry(result.expires_at)
        );
        println!("Revision: {}", result.revision);
        // ponytail: one-line guard — an expired token redeems as 401
        // text/plain "invalid or expired token", which browsers render as a
        // text file instead of the image. Say so up front.
        println!(
            "Note: this bearer URL serves the image only until expiry; after that (or if the remote Lore server restarts/rotates its signing key) it serves 401 text instead. If the browser shows text, mint a fresh URL and open it promptly."
        );
    } else {
        println!("{}", serde_json::to_string_pretty(&result)?);
    }
    Ok(())
}

/// Humanize a presign `expires_at` epoch against the local clock.
///
/// Returns `"in 59m 12s"`, `"in 45s"`, or `"ALREADY EXPIRED — mint a fresh URL"`.
/// A coarse local-clock comparison is enough: Lore validates expiry on the
/// server clock, and the HTTP `Date` header shows server/client agree within
/// seconds, so a locally-expired token will redeem as 401 text.
fn format_presign_expiry(expires_at: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if expires_at <= now {
        return "ALREADY EXPIRED — mint a fresh URL and open it promptly".to_string();
    }
    let mut remaining = expires_at - now;
    let hours = remaining / 3600;
    remaining %= 3600;
    let minutes = remaining / 60;
    let seconds = remaining % 60;
    if hours > 0 {
        format!("in {hours}h {minutes}m")
    } else if minutes > 0 {
        format!("in {minutes}m {seconds}s")
    } else {
        format!("in {seconds}s")
    }
}

#[cfg(test)]
mod presign_expiry_tests {
    use super::*;

    fn now_epoch() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    #[test]
    fn future_expiry_reports_remaining_time() {
        let label = format_presign_expiry(now_epoch() + 3600 + 60);
        assert_eq!(label, "in 1h 1m");
    }

    #[test]
    fn past_expiry_is_flagged_not_silent() {
        let label = format_presign_expiry(now_epoch().saturating_sub(1));
        assert!(label.contains("ALREADY EXPIRED"), "got: {label}");
    }
}

fn cmd_query(base_dir: &Path, uri_str: &str, path: &str, format: &str) -> Result<()> {
    eprintln!("px query is deprecated; use px resolve <uri>#<path> or px resolve <uri> <path>");
    // Ensure provider is ready for remote operations (unless explicitly local)
    if std::env::var("PX_RESOLVE_SOURCE").ok().as_deref() != Some("local") {
        ensure_provider_ready_for_remote_ops(base_dir)?;
    }
    let resolver = Resolver::new(base_dir);
    let result = resolver
        .query(uri_str, path)
        .context(format!("failed to query '{uri_str}#{path}'"))?;

    let fmt = resolve_output_format(format);
    match fmt.as_str() {
        "yaml" => {
            let yaml: serde_yaml::Value = serde_json::from_value(result)?;
            println!("{}", serde_yaml::to_string(&yaml)?);
        }
        _ => println!("{}", serde_json::to_string_pretty(&result)?),
    }
    Ok(())
}

fn cmd_commit(base_dir: &Path, target: &str, message: &str, author: &str) -> Result<()> {
    let entity = target
        .contains('/')
        .then(|| parse_entity_uri(target))
        .transpose()?;
    let repository = entity
        .as_ref()
        .map(|uri| uri.repository.as_str())
        .unwrap_or(target);
    let repo_path = base_dir.join(repository);
    let repo = open_repo(base_dir, repository)?;
    if let Some(uri) = &entity {
        validate_manifest_for_commit(&repo, &uri.entity_type, &uri.entity_id)?;
    } else {
        for entity_type in repo.list_entity_types()? {
            for entity_id in repo.list_entities(&entity_type)? {
                validate_manifest_for_commit(&repo, &entity_type, &entity_id)?;
            }
        }
    }
    let vcs = require_backend(base_dir, "commit changes")?;
    let hash = if let Some(uri) = entity {
        px_core::vcs::VcsBackend::commit_paths(
            &*vcs,
            &repo_path,
            &[
                uri.manifest_path(),
                format!("{}/{}", uri.entity_type, uri.entity_id),
            ],
            message,
            author,
        )
    } else {
        px_core::vcs::VcsBackend::commit(&*vcs, &repo_path, message, author)
    }
    .context("failed to commit")?;
    emit_action(format!("✓ Committed: {} ({})", message, &hash[..12]));
    Ok(())
}

fn validate_manifest_for_commit(
    repo: &Repository,
    entity_type: &EntityType,
    entity_id: &str,
) -> Result<()> {
    let manifest = repo.read_manifest(entity_type, entity_id)?;
    px_core::schema::validate_manifest(&manifest).map_err(|errors| {
        anyhow::anyhow!(
            "manifest validation error in {entity_type}/{entity_id}.yaml: {}",
            errors.join("; ")
        )
    })
}

#[derive(Debug)]
struct HistoryTarget {
    uri: PxUri,
    path: String,
    fragment: Option<String>,
}

fn parse_history_target(input: &str) -> Result<HistoryTarget> {
    let trimmed = input.trim();
    let (without_fragment, fragment) = trimmed
        .split_once('#')
        .map_or((trimmed, None), |(path, fragment)| {
            (path, Some(fragment.to_string()))
        });
    let has_scheme =
        without_fragment.starts_with("px://") || without_fragment.starts_with("nap://");
    if without_fragment.contains("://") && !has_scheme {
        anyhow::bail!("invalid history target '{input}': unsupported URI scheme; expected px://")
    }
    let path = without_fragment
        .strip_prefix("px://")
        .or_else(|| without_fragment.strip_prefix("nap://"))
        .unwrap_or(without_fragment);
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();

    if segments.len() < 3 {
        anyhow::bail!(
            "invalid history target '{input}': expected repository/entity-type/entity or repository/entity-type/entity/asset"
        )
    }

    let repository = segments[0];
    let entity_type = segments[1];
    let mut entity_id = segments[2].to_string();
    if entity_id.ends_with(".yaml") {
        entity_id.truncate(entity_id.len() - ".yaml".len());
    }
    if entity_id.is_empty() {
        anyhow::bail!("invalid history target '{input}': entity ID cannot be empty")
    }

    let asset = if segments.len() > 3 {
        Some(segments[3..].join("/"))
    } else {
        None
    };
    if let Some(asset) = &asset
        && (asset.is_empty() || asset.split('/').any(|part| part == "." || part == ".."))
    {
        anyhow::bail!("invalid history target '{input}': asset path must be repository-relative")
    }

    let uri: PxUri = format!("px://{repository}/{entity_type}/{entity_id}")
        .parse()
        .context("invalid history URI")?;
    let path = asset.as_ref().map_or_else(
        || uri.manifest_path(),
        |asset| {
            format!(
                "{}/{}/{}",
                uri.entity_type.directory_name(),
                uri.entity_id,
                asset
            )
        },
    );

    if asset.is_some() && fragment.is_some() {
        anyhow::bail!("history fragments only apply to manifest targets")
    }

    Ok(HistoryTarget {
        uri,
        path,
        fragment,
    })
}

fn cmd_history(base_dir: &Path, uri_str: &str, limit: usize) -> Result<()> {
    let target = parse_history_target(uri_str)?;
    let uri = target.uri;
    let mut history = if std::env::var("PX_RESOLVE_SOURCE").ok().as_deref() == Some("local") {
        open_repo(base_dir, &uri.repository)?.history_path(&target.path, limit)
    } else {
        // Ensure provider is ready for remote operations
        ensure_provider_ready_for_remote_ops(base_dir)?;
        Resolver::new(base_dir).remote_history_path(&uri, &target.path, limit)
    }
    .context("failed to get history")?;

    if let Some(fragment) = target.fragment {
        let filtered_uri = format!("{}#{fragment}", uri.identity());
        let resolver = Resolver::new(base_dir);
        history.retain(|entry| {
            let current = resolver
                .resolve(
                    &filtered_uri,
                    &ResolveOptions {
                        commit: Some(entry.id.clone()),
                        ..Default::default()
                    },
                )
                .ok()
                .and_then(|result| match result {
                    ResolveResult::Subtree(value) => Some(value),
                    _ => None,
                });
            let previous = entry.parent.as_ref().and_then(|parent| {
                resolver
                    .resolve(
                        &filtered_uri,
                        &ResolveOptions {
                            commit: Some(parent.clone()),
                            ..Default::default()
                        },
                    )
                    .ok()
                    .and_then(|result| match result {
                        ResolveResult::Subtree(value) => Some(value),
                        _ => None,
                    })
            });
            current != previous
        });
    }

    if history.is_empty() {
        emit(format!("No history found for {uri_str}"));
        return Ok(());
    }

    if std::io::stdout().is_terminal() {
        for entry in &history {
            let short_hash = if entry.id.len() > 12 {
                &entry.id[..12]
            } else {
                &entry.id
            };
            println!(
                "{} {} — {} ({})",
                short_hash, entry.timestamp, entry.message, entry.author
            );
        }
    } else {
        // Piped: emit full JSON array
        println!("{}", serde_json::to_string_pretty(&history)?);
    }
    Ok(())
}

fn cmd_list(base_dir: &Path, repository: Option<&str>, entity_type: Option<&str>) -> Result<()> {
    let is_piped = !std::io::stdout().is_terminal();

    match repository {
        None => {
            // Ensure local provider is ready before listing repositories remotely
            ensure_provider_ready_for_remote_ops(base_dir)?;
            let resolver = Resolver::new(base_dir);
            let repositories = resolver
                .list_repositories()
                .context("failed to list repositories")?;
            if is_piped {
                println!("{}", serde_json::to_string_pretty(&repositories)?);
            } else if repositories.is_empty() {
                println!("No repositories found in {}", base_dir.display());
            } else {
                println!("Repositories:");
                for u in &repositories {
                    println!("  px://{u}/");
                }
            }
        }
        Some(repository) => {
            if std::env::var("PX_RESOLVE_SOURCE").ok().as_deref() != Some("local") {
                // Ensure local provider is ready before listing remote entities
                ensure_provider_ready_for_remote_ops(base_dir)?;
                let resolver = Resolver::new(base_dir);
                let entities: Vec<(String, String)> = match entity_type {
                    Some(et) => resolver
                        .list_remote_entities(repository, &EntityType::new(et))?
                        .into_iter()
                        .map(|id| (et.to_string(), id))
                        .collect(),
                    None => resolver
                        .list_remote_manifest_paths(repository)?
                        .into_iter()
                        .filter_map(|path| {
                            let (entity_type, filename) = path.split_once('/')?;
                            Some((
                                entity_type.to_string(),
                                filename.strip_suffix(".yaml")?.to_string(),
                            ))
                        })
                        .collect(),
                };
                if is_piped {
                    println!("{}", serde_json::to_string_pretty(&entities.iter().map(|(kind, id)| serde_json::json!({"type": kind, "id": id, "uri": format!("px://{repository}/{kind}/{id}")})).collect::<Vec<_>>())?);
                } else {
                    for (kind, id) in entities {
                        println!("  px://{repository}/{kind}/{id}");
                    }
                }
                return Ok(());
            }
            let repo = open_repo(base_dir, repository)?;
            let is_piped = !std::io::stdout().is_terminal();
            match entity_type {
                Some(et_str) => {
                    let et = EntityType::new(et_str);
                    let entities = repo.list_entities(&et).context("failed to list entities")?;
                    if is_piped {
                        println!("{}", serde_json::to_string_pretty(&entities)?);
                    } else {
                        println!("{} in {repository}:", et_str);
                        for e in &entities {
                            println!("  px://{repository}/{et}/{e}");
                        }
                    }
                }
                None => {
                    // Discover all entity types dynamically
                    let types = repo
                        .list_entity_types()
                        .context("failed to list entity types")?;
                    let mut all: Vec<serde_json::Value> = Vec::new();
                    for et in &types {
                        let entities = repo.list_entities(et).unwrap_or_default();
                        if is_piped && !entities.is_empty() {
                            for e in &entities {
                                all.push(serde_json::json!({
                                    "type": et.to_string(),
                                    "id": e,
                                    "uri": format!("px://{repository}/{et}/{e}"),
                                }));
                            }
                        } else if !entities.is_empty() {
                            println!("{}:", et);
                            for e in &entities {
                                println!("  px://{repository}/{et}/{e}");
                            }
                        }
                    }
                    if is_piped {
                        println!("{}", serde_json::to_string_pretty(&all)?);
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod history_target_tests {
    use super::{
        parse_history_target, set_manifest_value, unset_manifest_value, yaml_from_json_or_string,
    };
    use px_core::{manifest::Manifest, types::EntityType};

    #[test]
    fn bare_entity_yaml_targets_the_manifest() {
        let target = parse_history_target("anu/character/anu.yaml").unwrap();
        assert_eq!(target.uri.to_string(), "px://anu/character/anu");
        assert_eq!(target.path, "character/anu.yaml");
    }

    #[test]
    fn asset_suffix_targets_a_repository_file() {
        let target = parse_history_target("bears/character/papa/portrait.png").unwrap();
        assert_eq!(target.uri.to_string(), "px://bears/character/papa");
        assert_eq!(target.path, "character/papa/portrait.png");
    }

    #[test]
    fn fragments_are_manifest_subtree_selectors() {
        let target = parse_history_target("px://bears/character/papa#properties").unwrap();
        assert_eq!(target.fragment.as_deref(), Some("properties"));
    }

    #[test]
    fn set_and_unset_support_nested_manifest_paths() {
        let mut manifest = Manifest::new("anu", EntityType::new("character"), "anu", "Anu");
        set_manifest_value(
            &mut manifest,
            "references.homeworld",
            yaml_from_json_or_string("px://anu/location/home"),
        )
        .unwrap();
        assert_eq!(
            manifest.references["homeworld"],
            serde_yaml::Value::String("px://anu/location/home".to_string())
        );
        unset_manifest_value(&mut manifest, "references.homeworld").unwrap();
        assert!(!manifest.references.contains_key("homeworld"));
    }
}

fn cmd_branch(base_dir: &Path, repository: &str, name: Option<&str>) -> Result<()> {
    if name.is_none() && std::env::var("PX_RESOLVE_SOURCE").ok().as_deref() == Some("remote") {
        // Ensure provider is ready for remote operations
        ensure_provider_ready_for_remote_ops(base_dir)?;
        let branches = Resolver::new(base_dir).list_remote_branches(repository)?;
        if !std::io::stdout().is_terminal() {
            println!("{}", serde_json::to_string_pretty(&branches)?);
        } else {
            println!("Branches in {repository}:");
            for branch in branches {
                println!("  {branch}");
            }
        }
        return Ok(());
    }
    let repo = open_repo(base_dir, repository)?;
    match name {
        Some(branch_name) => {
            repo.create_branch(branch_name)
                .context(format!("failed to create branch '{branch_name}'"))?;
            emit(format!("✓ Created branch '{branch_name}' in {repository}"));
        }
        None => {
            let branches = repo.list_branches().context("failed to list branches")?;
            if !std::io::stdout().is_terminal() {
                println!("{}", serde_json::to_string_pretty(&branches)?);
            } else {
                println!("Branches in {repository}:");
                for b in &branches {
                    println!("  {b}");
                }
            }
        }
    }
    Ok(())
}

fn pull_entity_uri(value: &str) -> Option<PxUri> {
    if value.contains("://") && !value.starts_with("px://") {
        return None;
    }
    let normalized = if value.starts_with("px://") {
        value.to_string()
    } else {
        format!("px://{value}")
    };
    normalized.parse().ok()
}

fn validate_pulled_manifests(path: &Path, repository: &str, required: &[String]) -> Result<()> {
    for file in required {
        px_core::repo_config::validate_root_file(file)?;
        let manifest = path.join(file);
        if !manifest.is_file() {
            anyhow::bail!(
                "remote repository is missing required PX manifest '{file}'; commit and push it before running px pull"
            );
        }
        let value: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&manifest)?)
                .with_context(|| format!("invalid YAML in pulled manifest '{file}'"))?;
        let id = value
            .get("id")
            .and_then(serde_yaml::Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("pulled manifest '{file}' has no PX identity"))?;
        let uri: PxUri = id.parse()?;
        anyhow::ensure!(
            uri.repository == repository && uri.manifest_path() == *file,
            "pulled manifest '{file}' belongs to '{}' rather than repository '{repository}'",
            uri.identity()
        );
    }
    Ok(())
}

fn clone_px_pull(remote_url: &str, target: &Path, required: Vec<String>) -> Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| anyhow::anyhow!("invalid pull target '{}'", target.display()))?;
    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temporary = parent.join(format!(".__px_clone_{suffix}"));
    // Always make the requested manifests explicit Lore clone roots. This
    // includes repository.yaml for repository pulls; without it Lore's
    // default clone behavior is not a contract that the PX marker is
    // materialized locally.
    let clone = LoreBackend::clone_repo_with_root_files(remote_url, &temporary, &required);
    if let Err(error) = clone {
        let _ = std::fs::remove_dir_all(&temporary);
        return Err(error.into());
    }
    if let Err(error) = validate_pulled_manifests(
        &temporary,
        target
            .file_name()
            .and_then(|s| s.to_str())
            .context("invalid repository name")?,
        &required,
    ) {
        let _ = std::fs::remove_dir_all(&temporary);
        return Err(error);
    }
    if target.exists() {
        let _ = std::fs::remove_dir_all(&temporary);
        anyhow::bail!(
            "repository '{}' already exists at {}",
            target
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("repository"),
            target.display()
        );
    }
    px_core::repo_config::ensure_ignore(&temporary)?;
    std::fs::rename(&temporary, target)
        .with_context(|| format!("failed to finalize clone at '{}'", target.display()))?;
    LoreBackend::update_checkout_path(target)?;
    Ok(())
}

fn repository_manifest_roots(base_dir: &Path, repository: &str) -> Result<Vec<String>> {
    let mut roots = vec!["repository.yaml".to_string()];
    // Ensure provider is ready for remote operations (unless explicitly local)
    if std::env::var("PX_RESOLVE_SOURCE").ok().as_deref() != Some("local") {
        ensure_provider_ready_for_remote_ops(base_dir)?;
    }
    roots.extend(
        Resolver::new(base_dir)
            .list_remote_manifest_paths(repository)
            .context("failed to list remote PX manifests")?,
    );
    Ok(roots)
}

fn cmd_pull(base_dir: &Path, url_or_name: &str, skip_missing: bool) -> Result<()> {
    let entity = pull_entity_uri(url_or_name);
    if let Some(uri) = entity {
        require_backend(base_dir, "clone entity")?;
        let server = px_core::repo_config::repository_server(
            &base_dir.join(&uri.repository),
            &uri.repository,
            &LoreBackend::configured_server_url(base_dir),
        )?;
        let remote_url = format!("{server}/{}", uri.repository);
        let required = vec!["repository.yaml".to_string(), uri.manifest_path()];
        let target = base_dir.join(&uri.repository);
        if target.exists() {
            validate_pulled_manifests(&target, &uri.repository, &["repository.yaml".into()])?;
            if skip_missing {
                LoreBackend::sync_root_files_with_skip(&target, &required)
                    .context("failed to synchronize requested entity manifests")?;
            } else {
                LoreBackend::sync_root_files(&target, &required)
                    .context("failed to synchronize requested entity manifests")?;
            }
            validate_pulled_manifests(&target, &uri.repository, &required)?;
            emit_action(format!(
                "✓ Pulled '{}' into {}",
                uri.identity(),
                target.display()
            ));
            return Ok(());
        }
        emit(format!("  Cloning {} from {remote_url} …", uri.identity()));
        clone_px_pull(&remote_url, &target, required)?;
        emit_action(format!(
            "✓ Pulled '{}' to {}",
            uri.identity(),
            target.display()
        ));
        return Ok(());
    }
    if looks_like_url(url_or_name) {
        // ── Clone from URL ──────────────────────────────────────
        require_backend(base_dir, "clone repository")?;

        let tmp_suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_name = format!(".__px_clone_{tmp_suffix}");
        let tmp_path = base_dir.join(&tmp_name);

        emit(format!("  Cloning from {url_or_name} …"));
        LoreBackend::clone_repo_with_root_files(
            url_or_name,
            &tmp_path,
            &["repository.yaml".to_string()],
        )
        .context("failed to clone repository")?;

        // Read the repository name — prefer .px/config.yaml, fall back to
        // repository.yaml or URL last segment (lore 0.8.4-portals.8 creates .lore, not .px).
        let config_path = tmp_path.join(".px").join("config.yaml");
        let repo_yaml_path = tmp_path.join("repository.yaml");
        let name = if config_path.exists() {
            let config_content = std::fs::read_to_string(&config_path)
                .context("cloned repo is missing or corrupt .px/config.yaml")?;
            let config_yaml: serde_yaml::Value = serde_yaml::from_str(&config_content)
                .context("invalid .px/config.yaml in cloned repo")?;
            config_yaml["repository"]
                .as_str()
                .map(|s| s.to_string())
                .ok_or_else(|| anyhow::anyhow!("missing 'repository' key in .px/config.yaml"))?
        } else if repo_yaml_path.exists() {
            // Fallback: lore creates repository.yaml with id: px://<repo>/world/<repo>
            let content = std::fs::read_to_string(&repo_yaml_path)
                .context("cloned repo missing repository.yaml")?;
            let yaml: serde_yaml::Value =
                serde_yaml::from_str(&content).context("invalid repository.yaml")?;
            yaml.get("id")
                .and_then(|id| id.as_str())
                .and_then(|id_str| id_str.strip_prefix("px://"))
                .and_then(|rest| rest.split('/').next().map(|s| s.to_string()))
                .or_else(|| {
                    // Fallback to URL last segment
                    url_or_name.rsplit('/').next().map(|s| s.to_string())
                })
                .ok_or_else(|| anyhow::anyhow!("cannot determine repository name from clone"))?
        } else {
            // Final fallback: URL last segment
            url_or_name
                .rsplit('/')
                .next()
                .map(|s| s.to_string())
                .ok_or_else(|| anyhow::anyhow!("cannot determine repository name from URL"))?
        };

        if let Err(error) =
            validate_pulled_manifests(&tmp_path, &name, &["repository.yaml".to_string()])
        {
            let _ = std::fs::remove_dir_all(&tmp_path);
            return Err(error);
        }

        px_core::repo_config::validate_repository_name(&name)?;
        // Check if the target directory already exists
        let target = base_dir.join(&name);
        if target.exists() {
            // Clean up the temp clone
            std::fs::remove_dir_all(&tmp_path).context("failed to clean up temp clone")?;
            anyhow::bail!("repository '{name}' already exists at {}", target.display());
        }

        px_core::repo_config::ensure_ignore(&tmp_path)?;
        // Rename temp → final
        std::fs::rename(&tmp_path, &target)
            .context(format!("failed to rename {tmp_name} → {name}"))?;
        LoreBackend::update_checkout_path(&target)?;

        emit(format!(
            "✓ Cloned repository '{name}' to {}",
            target.display()
        ));
    } else {
        // ── Pull existing repo OR clone by name ───────────────────
        px_core::repo_config::validate_repository_name(url_or_name)?;
        let required = repository_manifest_roots(base_dir, url_or_name)?;
        let target_dir = base_dir.join(url_or_name);
        if target_dir.exists() {
            validate_pulled_manifests(&target_dir, url_or_name, &["repository.yaml".into()])?;
            if skip_missing {
                LoreBackend::sync_root_files_with_skip(&target_dir, &required)
                    .context("failed to synchronize PX manifests")?;
            } else {
                LoreBackend::sync_root_files(&target_dir, &required)
                    .context("failed to synchronize PX manifests")?;
            }
            validate_pulled_manifests(&target_dir, url_or_name, &required)?;
            emit_action(format!("✓ Pulled latest changes for '{url_or_name}'"));
        } else {
            // Doesn't exist locally, construct URL and clone
            require_backend(base_dir, "clone repository")?;
            let server = px_core::repo_config::repository_server(
                &base_dir.join(url_or_name),
                url_or_name,
                &LoreBackend::configured_server_url(base_dir),
            )?;
            let remote_url = format!("{server}/{url_or_name}");

            emit(format!("  Cloning from {remote_url} …"));
            let target = base_dir.join(url_or_name);
            clone_px_pull(&remote_url, &target, required)?;

            emit(format!(
                "✓ Cloned repository '{url_or_name}' to {}",
                target.display()
            ));
        }
    }

    Ok(())
}

fn cmd_push(
    base_dir: &Path,
    repository: &str,
    remote: &str,
    branch: Option<&str>,
    force: bool,
) -> Result<()> {
    let repo = open_repo(base_dir, repository)?;
    repo.push(Some(remote), branch, force)
        .context("failed to push to remote")?;
    match branch {
        Some(b) => emit_action(format!("✓ Pushed '{repository}' ({b}) → {remote}")),
        None => emit_action(format!("✓ Pushed '{repository}' → {remote}")),
    }
    Ok(())
}

fn cmd_remote(base_dir: &Path, cmd: RemoteCmd) -> Result<()> {
    match cmd {
        RemoteCmd::Set { repository, url } => {
            let repo = open_repo(base_dir, &repository)?;
            px_core::repo_config::set_remote(&repo.root, &repository, &url, "custom")?;
            emit(format!("✓ Set '{repository}' remote to {url}"));
        }
        RemoteCmd::Add {
            repository,
            name,
            url,
        } => {
            let repo = open_repo(base_dir, &repository)?;
            repo.add_remote(&name, &url)
                .context(format!("failed to add remote '{name}'"))?;
            emit(format!("✓ Added remote '{name}' → {url} to '{repository}'"));
        }
        RemoteCmd::Ls { repository } => {
            let repo = open_repo(base_dir, &repository)?;
            let remotes = repo.list_remotes().context("failed to list remotes")?;
            if remotes.is_empty() {
                emit(format!("No remotes configured for '{repository}'"));
            } else {
                if std::io::stdout().is_terminal() {
                    println!("Remotes in '{repository}':");
                    for (name, url) in &remotes {
                        println!("  {name}\t{url}");
                    }
                } else {
                    let pairs: Vec<serde_json::Value> = remotes
                        .iter()
                        .map(|(n, u)| serde_json::json!({ "name": n, "url": u }))
                        .collect();
                    println!("{}", serde_json::to_string_pretty(&pairs)?);
                }
            }
        }
        RemoteCmd::Rm { repository, name } => {
            let repo = open_repo(base_dir, &repository)?;
            repo.remove_remote(&name)
                .context(format!("failed to remove remote '{name}'"))?;
            emit(format!("✓ Removed remote '{name}' from '{repository}'"));
        }
    }
    Ok(())
}

fn parse_entity_uri(input: &str) -> Result<PxUri> {
    let normalized = if input.starts_with("px://") || input.starts_with("nap://") {
        input.to_string()
    } else {
        format!("px://{}", input.trim_start_matches('/'))
    };
    normalized.parse().context("invalid entity URI")
}

fn yaml_from_json_or_string(value: &str) -> serde_yaml::Value {
    mutation::yaml_from_json_or_string(value)
}

fn normalized_manifest_path(key: &str) -> String {
    mutation::normalized_manifest_path(key)
}

fn set_manifest_value(
    manifest: &mut px_core::manifest::Manifest,
    key: &str,
    value: serde_yaml::Value,
) -> Result<()> {
    mutation::set_manifest_value(manifest, key, value).map_err(Into::into)
}

fn unset_manifest_value(manifest: &mut px_core::manifest::Manifest, key: &str) -> Result<()> {
    mutation::unset_manifest_value(manifest, key).map_err(Into::into)
}

fn cmd_set(
    base_dir: &Path,
    uri_str: &str,
    values: &[String],
    message: Option<&str>,
    author: &str,
) -> Result<()> {
    if !values.len().is_multiple_of(2) {
        anyhow::bail!("set expects key/value pairs");
    }
    let uri = parse_entity_uri(uri_str)?;
    let repo = open_repo(base_dir, &uri.repository)?;
    let mut manifest = repo
        .read_manifest(&uri.entity_type, &uri.entity_id)
        .context("failed to read manifest")?;

    let mut changes = Vec::new();
    for pair in values.chunks_exact(2) {
        set_manifest_value(&mut manifest, &pair[0], yaml_from_json_or_string(&pair[1]))?;
        changes.push(Change::set(
            &normalized_manifest_path(&pair[0]),
            None,
            pair[1].clone(),
        ));
    }
    let message = message.map(str::to_string).unwrap_or_else(|| {
        if values.len() == 2 {
            format!("set {} on {}", values[0], uri.entity_id)
        } else {
            format!("set {} properties on {}", values.len() / 2, uri.entity_id)
        }
    });

    let commit = repo
        .commit_manifest(&mut manifest, &message, author, changes)
        .context("failed to commit property change")?;

    emit_action(format!(
        "✓ set {} properties on {}  [{}]",
        values.len() / 2,
        uri.entity_id,
        &commit.id[..commit.id.len().min(12)]
    ));
    Ok(())
}

fn cmd_unset(
    base_dir: &Path,
    uri_str: &str,
    keys: &[String],
    message: Option<&str>,
    author: &str,
) -> Result<()> {
    let uri = parse_entity_uri(uri_str)?;
    let repo = open_repo(base_dir, &uri.repository)?;
    let mut manifest = repo.read_manifest(&uri.entity_type, &uri.entity_id)?;
    for key in keys {
        unset_manifest_value(&mut manifest, key)?;
    }
    let message = message.map(str::to_string).unwrap_or_else(|| {
        if keys.len() == 1 {
            format!("unset {} on {}", keys[0], uri.entity_id)
        } else {
            format!("unset {} properties on {}", keys.len(), uri.entity_id)
        }
    });
    let commit = repo.commit_manifest(
        &mut manifest,
        &message,
        author,
        keys.iter()
            .map(|key| Change::delete(&normalized_manifest_path(key), String::new()))
            .collect(),
    )?;
    emit_action(format!(
        "✓ unset {} properties on {}  [{}]",
        keys.len(),
        uri.entity_id,
        &commit.id[..commit.id.len().min(12)]
    ));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_add_repr(
    base_dir: &Path,
    uri_str: &str,
    key: &str,
    file: &Path,
    format: &str,
    replace: bool,
    message: Option<&str>,
    author: &str,
) -> Result<()> {
    let uri = parse_entity_uri(uri_str)?;
    let repo = open_repo(base_dir, &uri.repository)?;
    let mut manifest = repo
        .read_manifest(&uri.entity_type, &uri.entity_id)
        .context("failed to read manifest")?;

    let changes = match mutation::stage_add_representation(
        &repo,
        &mut manifest,
        &uri,
        key,
        file,
        format,
        replace,
    )? {
        StageOutcome::Unchanged => return Ok(()),
        StageOutcome::Staged(change) => vec![change],
    };

    let message = message
        .map(str::to_string)
        .unwrap_or_else(|| format!("add representation {key} to {}", uri.entity_id));
    let commit = repo
        .commit_manifest(&mut manifest, &message, author, changes)
        .context("failed to commit representation")?;

    emit_action(format!(
        "✓ added representation {key} to {}  [{}]",
        uri.entity_id,
        &commit.id[..commit.id.len().min(12)]
    ));
    Ok(())
}

fn cmd_revert(base_dir: &Path, repository: &str, commit: &str, author: &str) -> Result<()> {
    let repo = open_repo(base_dir, repository)?;
    let new_hash = repo
        .revert_commit(commit, author)
        .context(format!("failed to revert commit '{commit}'"))?;
    repo.push(None, None, false)
        .context("failed to push revert commit")?;
    let short_old = if commit.len() > 12 {
        &commit[..12]
    } else {
        commit
    };
    let short_new = &new_hash[..12.min(new_hash.len())];
    emit_action(format!(
        "✓ Reverted commit {short_old} — new commit: {short_new}"
    ));
    Ok(())
}

fn cmd_switch(base_dir: &Path, repository: &str, name: &str) -> Result<()> {
    let repo = open_repo(base_dir, repository)?;
    repo.switch_branch(name)
        .context(format!("failed to switch to branch '{name}'"))?;
    emit(format!("✓ Switched to branch '{name}' in {repository}"));
    Ok(())
}

fn cmd_head_hash(base_dir: &Path, repository: &str, branch: Option<&str>) -> Result<()> {
    let hash = if std::env::var("PX_RESOLVE_SOURCE").ok().as_deref() == Some("local") {
        let repo = open_repo(base_dir, repository)?;
        match branch {
            Some(branch) => repo.branch_head_hash(branch),
            None => repo.head_hash(),
        }
    } else {
        // Ensure provider is ready for remote operations
        ensure_provider_ready_for_remote_ops(base_dir)?;
        Resolver::new(base_dir).remote_branch_head_hash(repository, branch)
    }
    .context("failed to get HEAD hash")?;
    if !std::io::stdout().is_terminal() {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "repository": repository,
                "head": hash,
            }))?
        );
    } else {
        emit(format!("HEAD: {hash}"));
    }
    Ok(())
}

fn cmd_validate(base_dir: &Path, uri: Option<&str>, file: Option<&Path>) -> Result<()> {
    match (uri, file) {
        (Some(uri_str), None) => {
            // Validate entity manifest by URI
            let uri_parsed: PxUri = uri_str.parse().context("invalid URI")?;
            let repo = open_repo(base_dir, &uri_parsed.repository)?;
            let manifest = repo
                .read_manifest(&uri_parsed.entity_type, &uri_parsed.entity_id)
                .context("failed to read manifest")?;
            match px_core::schema::validate_manifest(&manifest) {
                Ok(()) => {
                    if !std::io::stdout().is_terminal() {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "valid": true,
                                "uri": uri_str,
                            }))?
                        );
                    } else {
                        emit(format!("✓ '{uri_str}' is valid"));
                    }
                }
                Err(errors) => {
                    if !std::io::stdout().is_terminal() {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "valid": false,
                                "uri": uri_str,
                                "errors": errors,
                            }))?
                        );
                    } else {
                        emit(format!("✗ '{uri_str}' is invalid:"));
                        for err in &errors {
                            emit(format!("  - {err}"));
                        }
                    }
                }
            }
        }
        (None, Some(file_path)) => {
            // Validate a YAML manifest file
            let manifest =
                px_core::Manifest::from_file(file_path).context("failed to parse manifest file")?;
            match px_core::schema::validate_manifest(&manifest) {
                Ok(()) => {
                    if !std::io::stdout().is_terminal() {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "valid": true,
                                "file": file_path.to_string_lossy(),
                            }))?
                        );
                    } else {
                        emit(format!("✓ '{}' is valid", file_path.display()));
                    }
                }
                Err(errors) => {
                    if !std::io::stdout().is_terminal() {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "valid": false,
                                "file": file_path.to_string_lossy(),
                                "errors": errors,
                            }))?
                        );
                    } else {
                        emit(format!("✗ '{}' is invalid:", file_path.display()));
                        for err in &errors {
                            emit(format!("  - {err}"));
                        }
                    }
                }
            }
        }
        _ => {
            anyhow::bail!(
                "Provide either a PX URI (px validate <uri>) or a manifest file (px validate --file <path>)"
            )
        }
    }
    Ok(())
}

fn cmd_schema(name: &str, format: &str) -> Result<()> {
    let schema = match name {
        "manifest" => px_core::schema::manifest_schema(),
        "commit" => px_core::schema::commit_schema(),
        "plugin" => {
            serde_json::to_value(schemars::schema_for!(px_plugin::manifest::PluginManifest))?
        }
        _ => anyhow::bail!("Unknown schema '{name}'. Available: 'manifest', 'commit', 'plugin'"),
    };

    let fmt = resolve_output_format(format);
    match fmt.as_str() {
        "json" => println!("{}", serde_json::to_string_pretty(&schema)?),
        _ => {
            let yaml: serde_yaml::Value = serde_json::from_value(schema)?;
            println!("{}", serde_yaml::to_string(&yaml)?);
        }
    }
    Ok(())
}

fn cmd_diff(
    base_dir: &Path,
    uri: &str,
    base_branch: Option<String>,
    candidate_branch: Option<String>,
    base_commit: Option<String>,
    candidate_commit: Option<String>,
    format: &str,
) -> Result<()> {
    // Ensure provider is ready for remote operations (unless explicitly local)
    if std::env::var("PX_RESOLVE_SOURCE").ok().as_deref() != Some("local") {
        ensure_provider_ready_for_remote_ops(base_dir)?;
    }
    let resolver = Resolver::new(base_dir);
    let manifest_value = |result: ResolveResult| -> Result<serde_json::Value> {
        match result {
            ResolveResult::Full(manifest) => Ok(serde_json::to_value(manifest)?),
            ResolveResult::Subtree(value) => Ok(value),
            ResolveResult::Provenance(envelope) => Ok(serde_json::to_value(envelope.manifest)?),
        }
    };
    let base_value = manifest_value(resolver.resolve(
        uri,
        &ResolveOptions {
            branch: base_branch,
            commit: base_commit,
            ..Default::default()
        },
    )?)?;
    let candidate_options = if candidate_branch.is_none() && candidate_commit.is_none() {
        ResolveOptions {
            source: Some(ResolveSource::Local),
            ..Default::default()
        }
    } else {
        ResolveOptions {
            branch: candidate_branch,
            commit: candidate_commit,
            ..Default::default()
        }
    };
    let candidate_value = manifest_value(resolver.resolve(uri, &candidate_options)?)?;

    // Build a minimal SDL for diffing
    use px_core::merge::sdl::SdlDocument;
    let sdl = SdlDocument::from_yaml(
        r#"schema:
  version: "1.0"
  required: []
  properties: {}
"#,
    )
    .context("failed to create default SDL")?;

    use px_core::merge::diff::diff;
    let result = diff(&base_value, &candidate_value, &sdl);

    let fmt = resolve_output_format(format);
    match fmt.as_str() {
        "json" => println!("{}", serde_json::to_string_pretty(&result)?),
        _ => {
            let yaml: serde_yaml::Value = serde_json::from_value(serde_json::to_value(&result)?)?;
            println!("{}", serde_yaml::to_string(&yaml)?);
        }
    }
    Ok(())
}

fn cmd_merge(
    base_file: &Path,
    current_file: &Path,
    proposed_file: &Path,
    format: &str,
) -> Result<()> {
    // Read and parse all three files
    let read_file = |path: &Path| -> Result<serde_json::Value> {
        let content = std::fs::read_to_string(path)
            .context(format!("failed to read '{}'", path.display()))?;
        let yaml: serde_yaml::Value = serde_yaml::from_str(&content)
            .context(format!("failed to parse YAML in '{}'", path.display()))?;
        serde_json::to_value(yaml).map_err(|e| anyhow::anyhow!("YAML→JSON conversion failed: {e}"))
    };

    let base = read_file(base_file)?;
    let current = read_file(current_file)?;
    let proposed = read_file(proposed_file)?;

    // Build minimal SDL and merge engine
    use px_core::merge::merge_engine::MergeEngine;
    use px_core::merge::sdl::SdlDocument;
    let sdl = SdlDocument::from_yaml(
        r#"schema:
  version: "1.0"
  required: []
  properties: {}
"#,
    )
    .context("failed to create default SDL")?;
    let engine = MergeEngine::new(sdl);

    use px_core::merge::conflict::MergeResult;
    match engine.merge(base, current, proposed) {
        MergeResult::Merged(merged) => {
            let fmt = resolve_output_format(format);
            match fmt.as_str() {
                "json" => println!("{}", serde_json::to_string_pretty(&merged)?),
                _ => {
                    let yaml: serde_yaml::Value = serde_json::from_value(merged)?;
                    println!("{}", serde_yaml::to_string(&yaml)?);
                }
            }
        }
        MergeResult::Conflicts(conflicts) => {
            if !std::io::stdout().is_terminal() {
                println!("{}", serde_json::to_string_pretty(&conflicts)?);
            } else {
                emit(format!("✗ Merge conflicts detected ({}):", conflicts.len()));
                for c in &conflicts {
                    emit(format!("  - {}: {:?}", c.path, c.conflict_type));
                }
            }
        }
    }
    Ok(())
}

fn cmd_content_hash(file: &Path) -> Result<()> {
    let hash = px_core::ContentHash::from_file(file)
        .context(format!("failed to hash file '{}'", file.display()))?;
    if !std::io::stdout().is_terminal() {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "file": file.to_string_lossy(),
                "hash": hash.as_str(),
                "algorithm": "blake3",
            }))?
        );
    } else {
        emit(format!("{}  {}", hash, file.display()));
    }
    Ok(())
}

fn cmd_sign(uri_str: &str) -> Result<()> {
    emit(format!("⚠ Sign not implemented in v0. URI: {uri_str}"));
    emit("  Future: Ed25519 signing of manifest content hash.");
    Ok(())
}

fn cmd_verify(uri_str: &str) -> Result<()> {
    emit(format!("⚠ Verify not implemented in v0. URI: {uri_str}"));
    emit("  Future: Ed25519 signature verification.");
    Ok(())
}

#[cfg(test)]
mod pull_safety_tests {
    use super::*;
    #[test]
    fn entity_uri_detection_preserves_scheme_and_rejects_foreign_schemes() {
        assert_eq!(
            pull_entity_uri("px://bears/character/hero")
                .unwrap()
                .repository,
            "bears"
        );
        assert_eq!(
            pull_entity_uri("bears/character/hero").unwrap().repository,
            "bears"
        );
        assert!(pull_entity_uri("lore://host/bears").is_none());
    }
    #[test]
    fn pulled_manifest_identity_and_paths_are_scoped_to_requested_repository() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("character")).unwrap();
        std::fs::write(
            root.path().join("repository.yaml"),
            "id: px://bears/world/bears\n",
        )
        .unwrap();
        std::fs::write(
            root.path().join("character/hero.yaml"),
            "id: px://toystory/character/hero\n",
        )
        .unwrap();
        let required = vec!["repository.yaml".into(), "character/hero.yaml".into()];
        assert!(
            validate_pulled_manifests(root.path(), "bears", &required)
                .unwrap_err()
                .to_string()
                .contains("toystory")
        );
        assert!(
            validate_pulled_manifests(
                root.path(),
                "bears",
                &["../toystory/character/hero.yaml".into()]
            )
            .is_err()
        );
        std::fs::write(
            root.path().join("character/hero.yaml"),
            "id: px://bears/character/hero\n",
        )
        .unwrap();
        validate_pulled_manifests(root.path(), "bears", &required).unwrap();
    }
}
