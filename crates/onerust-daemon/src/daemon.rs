use std::fs;
use std::path::{Path, PathBuf};
use anyhow::{Context, Result, bail};
use bytes::Bytes;
use onerust_cache::CacheEngine;
use onerust_graph::{DEFAULT_GRAPH_BASE_URL, GraphClient, GraphError, TokenManager};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::config::AppConfig;
use crate::status::spawn_status_reporter;
use crate::systemd::systemd_escape_path;
use crate::thumbnails::spawn_thumbnail_prefetcher;

pub fn resolve_icon_path() -> Option<PathBuf> {
    if let Some(dirs) = directories::BaseDirs::new() {
        let user_icon = dirs.data_local_dir().join("icons/onerust/onerust.png");
        if user_icon.exists() {
            return Some(user_icon);
        }
    }
    let sys_icon = PathBuf::from("/usr/share/icons/onerust/onerust.png");
    if sys_icon.exists() {
        return Some(sys_icon);
    }
    None
}

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub mountpoint: Option<PathBuf>,
    pub config: AppConfig,
    pub auth_only: bool,
    pub no_browser: bool,
    pub wipe_cache: bool,
    pub debug: bool,
}

/// Validates that `mountpoint` exists, is a directory, and is empty.
pub fn validate_empty_mountpoint(mountpoint: &Path) -> Result<PathBuf> {
    if !mountpoint.exists() {
        bail!("mountpoint {} does not exist", mountpoint.display());
    }
    if !mountpoint.is_dir() {
        bail!("mountpoint {} is not a directory", mountpoint.display());
    }
    let mut entries = fs::read_dir(mountpoint)?;
    if entries.next().is_some() {
        bail!("mountpoint {} must be empty", mountpoint.display());
    }
    Ok(fs::canonicalize(mountpoint)?)
}

/// Computes the per-mount cache path `<CacheDir>/<systemd-escaped-mount>`.
pub fn mount_cache_dir_for(cache_dir: &Path, abs_mountpoint: &Path) -> PathBuf {
    cache_dir.join(systemd_escape_path(abs_mountpoint))
}

/// Ensures `/.xdg-volume-info` exists on OneDrive (creating it with user's UPN if absent).
pub async fn ensure_xdg_volume_info(graph: &GraphClient) -> Result<()> {
    match graph.get_item_by_path("/.xdg-volume-info").await {
        Ok(_) => return Ok(()),
        Err(GraphError::NotFound(_)) => {}
        Err(err) if err.is_offline() => return Ok(()),
        Err(err) => {
            warn!(?err, "failed to check .xdg-volume-info; continuing mount");
            return Ok(());
        }
    }

    let upn = graph
        .get_me()
        .await
        .map(|u| u.user_principal_name)
        .unwrap_or_else(|_| "OneDrive".to_string());
    let mut body = format!("[Volume Info]\nName={upn}\n");
    if let Some(icon) = resolve_icon_path() {
        body.push_str(&format!("IconFile={}\n", icon.display()));
    }

    let _ = graph
        .put_root_path_content("/.xdg-volume-info", Bytes::from(body))
        .await;
    Ok(())
}

/// Runs the daemon entrypoint (`--wipe-cache`, `--auth-only`, or live FUSE mount).
pub async fn run_daemon(opts: RunOptions) -> Result<()> {
    let cache_dir = opts.config.resolved_cache_dir();

    if opts.wipe_cache {
        if cache_dir.exists() {
            fs::remove_dir_all(&cache_dir)
                .with_context(|| format!("failed to wipe cache at {}", cache_dir.display()))?;
            info!(path = %cache_dir.display(), "wiped cache directory");
        }
        return Ok(());
    }

    let mountpoint = opts
        .mountpoint
        .as_deref()
        .context("missing <mountpoint> argument")?;
    let abs_mount = if opts.auth_only {
        fs::canonicalize(mountpoint).unwrap_or_else(|_| mountpoint.to_path_buf())
    } else {
        validate_empty_mountpoint(mountpoint)?
    };

    let mount_cache_dir = mount_cache_dir_for(&cache_dir, &abs_mount);
    fs::create_dir_all(&mount_cache_dir)?;
    let token_path = mount_cache_dir.join("auth_tokens.json");

    if opts.auth_only && token_path.exists() {
        let _ = fs::remove_file(&token_path);
    }

    let req_client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()?;

    let tokens = TokenManager::authenticate(
        opts.config.auth.clone(),
        &token_path,
        req_client,
        DEFAULT_GRAPH_BASE_URL,
        opts.no_browser,
    )
    .await?;

    if opts.auth_only {
        info!(path = %token_path.display(), "authentication complete");
        return Ok(());
    }

    let graph = GraphClient::new(Some(tokens), DEFAULT_GRAPH_BASE_URL)?;
    let escaped_mount = systemd_escape_path(&abs_mount);
    let cache_cfg = opts.config.to_cache_config(mount_cache_dir.clone());
    let engine = CacheEngine::open(cache_cfg, graph.clone())?;
    let cancel = CancellationToken::new();
    let thumb_task = spawn_thumbnail_prefetcher(
        std::sync::Arc::clone(&engine),
        abs_mount.clone(),
        graph.clone(),
        cancel.clone(),
    );
    engine.initialize().await?;
    ensure_xdg_volume_info(&graph).await?;

    engine.spawn_background_tasks(cancel.clone());
    let status_task = spawn_status_reporter(
        std::sync::Arc::clone(&engine),
        mount_cache_dir,
        abs_mount.clone(),
        escaped_mount,
        cancel.clone(),
    );

    let mut handle =
        onerust_fuse::mount_unprivileged(std::sync::Arc::clone(&engine), &abs_mount, opts.debug, cancel.clone()).await?;
    info!(mount = %abs_mount.display(), "mounted OneDrive FUSE3 filesystem");

    tokio::select! {
        _ = wait_termination_signal() => {
            info!("received termination signal; unmounting");
            cancel.cancel();
            let _ = handle.unmount().await;
        }
        res = &mut handle => {
            cancel.cancel();
            res?;
        }
    }
    engine.sparse.flush_all_bitmaps();
    let _ = status_task.await;
    let _ = thumb_task.await;

    Ok(())
}

async fn wait_termination_signal() {
    let mut sigterm =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = sigterm.recv() => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn xdg_volume_info_is_created_when_missing_and_skipped_when_present() {
        let srv = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/me/drive/root:/.xdg-volume-info"))
            .respond_with(ResponseTemplate::new(404).set_body_json(serde_json::json!({
                "error": { "code": "itemNotFound", "message": "not found" }
            })))
            .expect(1)
            .mount(&srv)
            .await;

        Mock::given(method("GET"))
            .and(path("/me"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "userPrincipalName": "alice@contoso.com"
            })))
            .expect(1)
            .mount(&srv)
            .await;

        Mock::given(method("PUT"))
            .and(path("/me/drive/root:/.xdg-volume-info:/content"))
            .and(body_string_contains("Name=alice@contoso.com"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id": "xdg-1",
                "name": ".xdg-volume-info"
            })))
            .expect(1)
            .mount(&srv)
            .await;

        let graph = GraphClient::new(None, srv.uri()).unwrap();
        ensure_xdg_volume_info(&graph).await.unwrap();

        // Second scenario: already present -> no PUT /me calls.
        let srv2 = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/me/drive/root:/.xdg-volume-info"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "xdg-1",
                "name": ".xdg-volume-info"
            })))
            .expect(1)
            .mount(&srv2)
            .await;
        let graph2 = GraphClient::new(None, srv2.uri()).unwrap();
        ensure_xdg_volume_info(&graph2).await.unwrap();
    }

    #[test]
    fn rejects_non_empty_mountpoint_and_accepts_empty() {
        let dir = tempdir().unwrap();
        assert!(validate_empty_mountpoint(dir.path()).is_ok());

        fs::write(dir.path().join("existing.txt"), b"x").unwrap();
        assert!(validate_empty_mountpoint(dir.path()).is_err());
    }
}
