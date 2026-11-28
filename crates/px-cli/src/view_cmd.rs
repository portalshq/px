//! `px view` — local repository and asset viewer.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use px_view::backend::LoreRepoBackend;

/// Command and arguments that open `url` in the default browser, if the
/// platform has a known opener.
fn browser_command(url: &str) -> Option<(&'static str, Vec<String>)> {
    if cfg!(target_os = "macos") {
        Some(("open", vec![url.to_string()]))
    } else if cfg!(target_os = "windows") {
        Some((
            "cmd",
            vec!["/C".into(), "start".into(), String::new(), url.to_string()],
        ))
    } else if cfg!(unix) {
        Some(("xdg-open", vec![url.to_string()]))
    } else {
        None
    }
}

fn open_browser(url: &str) {
    let Some((program, args)) = browser_command(url) else {
        return;
    };
    if let Err(error) = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        tracing::debug!(%error, program, "could not open a browser automatically");
    }
}

/// When `px view` runs inside a checkout (`<px home>/<repo>/...`), preselect
/// that repository in the viewer instead of the first one listed.
fn enclosing_repository(base_dir: &Path, cwd: &Path) -> Option<String> {
    let base = std::fs::canonicalize(base_dir).ok()?;
    let here = std::fs::canonicalize(cwd).ok()?;
    let name = here.strip_prefix(base).ok()?.components().next()?;
    let name = name.as_os_str().to_str()?;
    px_core::repo_config::validate_repository_name(name).ok()?;
    let root = base_dir.join(name);
    (root.join(".px/config.yaml").is_file() || root.join(".lore").is_dir())
        .then(|| name.to_string())
}

pub fn run(base_dir: &Path, repos: Vec<String>, port: u16, no_browser: bool) -> Result<()> {
    let backend = LoreRepoBackend::local(base_dir.to_path_buf(), repos)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let initial_repo = std::env::current_dir()
        .ok()
        .and_then(|cwd| enclosing_repository(base_dir, &cwd));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("failed to start the viewer runtime")?;
    runtime.block_on(px_view::serve_local(
        Arc::new(backend),
        port,
        move |address, nonce| {
            let mut url = format!("http://127.0.0.1:{}/?nonce={nonce}", address.port());
            if let Some(repo) = &initial_repo {
                url.push_str(&format!("&repo={repo}"));
            }
            println!("px viewer running. Press Ctrl+C to stop.");
            println!("  {url}");
            println!(
                "This link grants access to your repositories while px view runs; do not share it."
            );
            if !no_browser {
                open_browser(&url);
            }
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::browser_command;

    #[test]
    fn browser_command_passes_url_as_a_single_argument() {
        let url = "http://127.0.0.1:1/?nonce=abc&x=y z";
        if let Some((_, args)) = browser_command(url) {
            assert!(args.iter().any(|arg| arg == url));
        }
    }
}
