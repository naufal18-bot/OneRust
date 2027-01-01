use std::collections::HashSet;
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use anyhow::{Context, Result, bail};
use directories::BaseDirs;
use onerust_cache::{StorageStats, SyncEventKind, SyncState};
use onerust_daemon::{
    AppConfig, MountStatusReport, SystemdClient, default_config_path, is_pid_alive,
    normalize_language, normalize_log_level, read_account_from_tokens, read_mount_status,
    systemd_escape_path, systemd_unescape_path, unit_name_for_escaped, write_xdg_volume_info_file,
};
use serde::Serialize;
use tracing::{info, warn};

use crate::i18n::{
    Lang, event_action_prefix, format_status_text, format_time_ago, summarize_overall,
};

#[derive(Debug, Clone, Serialize)]
pub struct MountAccountInfo {
    pub escaped_mount: String,
    pub mountpoint: String,
    pub display_mountpoint: String,
    pub account: String,
    pub drive_name: String,
    pub active: bool,
    pub autostart: bool,
    pub sync_state: SyncState,
    pub status_kind: String,
    pub status_label: String,
    pub detail_label: String,
    pub active_downloads: usize,
    pub active_uploads: usize,
    pub pending_uploads: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActivityFeedEntry {
    pub event_id: u64,
    pub escaped_mount: String,
    pub mountpoint: String,
    pub drive_name: String,
    pub kind: SyncEventKind,
    pub item_name: String,
    pub title: String,
    pub subtitle: String,
    pub size_bytes: Option<u64>,
    pub timestamp_unix: i64,
    pub notify_worthy: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RadarUiEntry {
    pub mountpoint: String,
    pub full_path: String,
    pub name: String,
    pub relative_path: String,
    pub size_bytes: u64,
    pub size_label: String,
    pub state: String,
    pub pinned: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct LauncherSnapshot {
    pub mounts: Vec<MountAccountInfo>,
    pub recent_events: Vec<ActivityFeedEntry>,
    pub radar_files: Vec<RadarUiEntry>,
    pub telemetry: StorageStats,
    pub overall_state: SyncState,
    pub summary_text: String,
    pub cache_dir: String,
    pub display_cache_dir: String,
    pub log_level: String,
    pub language: String,
    pub cache_max_gb: u64,
    pub notifications_enabled: bool,
    pub systemd_ready: bool,
    pub icon_path: String,
}

pub fn escape_home(path: &str) -> String {
    if let Some(dirs) = BaseDirs::new() {
        let home = dirs.home_dir().to_string_lossy();
        if let Some(rest) = path.strip_prefix(home.as_ref()) {
            return if rest.is_empty() {
                "~".to_string()
            } else {
                format!("~{rest}")
            };
        }
    }
    path.to_string()
}

pub fn resolve_sibling_binary(name: &str) -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let candidate = dir.join(name);
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from(name)
}

pub fn resolve_launcher_icon() -> String {
    let mut candidates = Vec::new();
    if let Some(dirs) = BaseDirs::new() {
        candidates.push(dirs.data_local_dir().join("icons/onerust/onerust.png"));
        candidates.push(dirs.data_local_dir().join("icons/onerust/onerust-128.png"));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("../../packaging/icons/onerust.png"));
        candidates.push(dir.join("../../packaging/icons/onerust-128.png"));
    }
    candidates.push(PathBuf::from("/usr/share/icons/onerust/onerust.png"));

    for p in candidates {
        if let Ok(canon) = fs::canonicalize(&p)
            && canon.exists()
        {
            return canon.to_string_lossy().into_owned();
        }
    }
    String::new()
}

pub fn systemd_template_installed() -> bool {
    if let Some(dirs) = BaseDirs::new() {
        let user_unit = dirs.config_dir().join("systemd/user/onerust@.service");
        if user_unit.exists() {
            return true;
        }
    }
    Path::new("/etc/systemd/user/onerust@.service").exists()
        || Path::new("/usr/lib/systemd/user/onerust@.service").exists()
}

fn active_fuse_mountpoints() -> HashSet<String> {
    let mut set = HashSet::new();
    if let Ok(raw) = fs::read_to_string("/proc/mounts") {
        for line in raw.lines() {
            let mut parts = line.split_whitespace();
            let _dev = parts.next();
            let Some(mnt) = parts.next() else { continue };
            let Some(fstype) = parts.next() else { continue };
            if fstype.starts_with("fuse") {
                set.insert(mnt.replace("\\040", " "));
            }
        }
    }
    set
}

pub fn is_empty_directory(path: &Path) -> bool {
    let Ok(mut rd) = fs::read_dir(path) else {
        return false;
    };
    rd.next().is_none()
}

pub struct MountManager {
    config_path: PathBuf,
}

impl MountManager {
    pub fn new(config_path: Option<PathBuf>) -> Self {
        Self {
            config_path: config_path.unwrap_or_else(default_config_path),
        }
    }

    pub fn load_config(&self) -> Result<AppConfig> {
        AppConfig::load_or_init(&self.config_path)
    }

    pub fn save_config(&self, cfg: &AppConfig) -> Result<()> {
        cfg.save(&self.config_path)
    }

    pub async fn snapshot(&self) -> Result<LauncherSnapshot> {
        let cfg = self.load_config()?;
        let lang = Lang::from_code(&cfg.language);
        let cache_dir = cfg.resolved_cache_dir();
        fs::create_dir_all(&cache_dir)?;

        let systemd_ready = systemd_template_installed();
        let sd = if systemd_ready {
            SystemdClient::connect_session().await.ok()
        } else {
            None
        };
        let proc_mounts = active_fuse_mountpoints();

        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let mut entries = Vec::new();
        let mut recent_events = Vec::new();
        let mut radar_files = Vec::new();
        let mut telemetry = StorageStats::default();

        if let Ok(rd) = fs::read_dir(&cache_dir) {
            for item in rd.flatten() {
                let p = item.path();
                if !p.is_dir() || !p.join("auth_tokens.json").exists() {
                    continue;
                }
                let escaped = item.file_name().to_string_lossy().into_owned();
                let status_opt: Option<MountStatusReport> = read_mount_status(&p);

                let mountpoint = status_opt
                    .as_ref()
                    .map(|s| s.mountpoint.clone())
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| systemd_unescape_path(&escaped));

                let unit = unit_name_for_escaped(&escaped);
                let sd_active = match &sd {
                    Some(client) => client.unit_is_active(&unit).await.unwrap_or(false),
                    None => false,
                };
                let autostart = match &sd {
                    Some(client) => client.unit_is_enabled(&unit).await.unwrap_or(false),
                    None => false,
                };

                let status_active = status_opt
                    .as_ref()
                    .is_some_and(|s| s.mounted && is_pid_alive(s.pid));
                let active = sd_active || status_active || proc_mounts.contains(&mountpoint);

                let account = read_account_from_tokens(&p)
                    .or_else(|| status_opt.as_ref().and_then(|s| s.account.clone()))
                    .unwrap_or_else(|| match lang {
                        Lang::Id => "Akun OneDrive".to_string(),
                        Lang::En => "OneDrive Account".to_string(),
                    });

                let drive_name = status_opt
                    .as_ref()
                    .and_then(|s| s.drive_name.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| account.clone());

                let (sync_state, active_dl, active_ul, pending_ul, activity, last_err) =
                    match status_opt {
                        Some(ref s) if active => (
                            s.sync.state,
                            s.sync.active_downloads,
                            s.sync.active_uploads,
                            s.sync.pending_uploads,
                            s.sync.last_activity.clone(),
                            s.sync.last_error.clone(),
                        ),
                        _ if active => (SyncState::Idle, 0, 0, 0, None, None),
                        _ => (SyncState::Offline, 0, 0, 0, None, None),
                    };

                let (status_label, detail_label) = format_status_text(
                    lang,
                    active,
                    sync_state,
                    active_dl,
                    active_ul,
                    pending_ul,
                    activity.as_deref(),
                    last_err.as_deref(),
                );

                if let Some(ref s) = status_opt {
                    if let Some(ref st) = s.storage {
                        telemetry.total_files += st.total_files;
                        telemetry.total_cloud_bytes += st.total_cloud_bytes;
                        telemetry.local_cached_bytes += st.local_cached_bytes;
                        telemetry.cached_files += st.cached_files;
                        telemetry.pinned_files += st.pinned_files;
                        telemetry.cloud_only_files += st.cloud_only_files;
                        telemetry.saved_bytes += st.saved_bytes;
                    }
                    if active {
                        for r in &s.radar_files {
                            let full_path = Path::new(&mountpoint)
                                .join(&r.relative_path)
                                .to_string_lossy()
                                .into_owned();
                            radar_files.push(RadarUiEntry {
                                mountpoint: mountpoint.clone(),
                                full_path,
                                name: r.name.clone(),
                                relative_path: r.relative_path.clone(),
                                size_bytes: r.size_bytes,
                                size_label: format_size_human(r.size_bytes),
                                state: r.state.clone(),
                                pinned: r.pinned,
                            });
                        }
                    }
                    for ev in &s.sync.recent_events {
                        let (title, subtitle) = format_activity_entry(
                            lang,
                            ev.kind,
                            &ev.item_name,
                            ev.relative_hint.as_deref(),
                            ev.size_bytes,
                            &drive_name,
                            ev.timestamp_unix,
                            now_unix,
                        );
                        recent_events.push(ActivityFeedEntry {
                            event_id: ev.id,
                            escaped_mount: escaped.clone(),
                            mountpoint: mountpoint.clone(),
                            drive_name: drive_name.clone(),
                            kind: ev.kind,
                            item_name: ev.item_name.clone(),
                            title,
                            subtitle,
                            size_bytes: ev.size_bytes,
                            timestamp_unix: ev.timestamp_unix,
                            notify_worthy: ev.notify_worthy,
                        });
                    }
                }

                let status_kind = if !active {
                    "offline"
                } else {
                    match sync_state {
                        SyncState::Idle => "active",
                        SyncState::Syncing => "syncing",
                        SyncState::Offline => "offline",
                        SyncState::Error => "error",
                    }
                }
                .to_string();

                entries.push(MountAccountInfo {
                    escaped_mount: escaped,
                    display_mountpoint: escape_home(&mountpoint),
                    mountpoint,
                    account,
                    drive_name,
                    active,
                    autostart,
                    sync_state,
                    status_kind,
                    status_label,
                    detail_label,
                    active_downloads: active_dl,
                    active_uploads: active_ul,
                    pending_uploads: pending_ul,
                });
            }
        }

        entries.sort_by(|a, b| a.mountpoint.cmp(&b.mountpoint));
        recent_events.sort_by(|a, b| {
            b.timestamp_unix
                .cmp(&a.timestamp_unix)
                .then_with(|| b.event_id.cmp(&a.event_id))
        });
        recent_events.truncate(25);

        radar_files.sort_by(|a, b| {
            let rank = |s: &str| match s {
                "pinned" => 0u8,
                "cached" => 1u8,
                _ => 2u8,
            };
            rank(&a.state)
                .cmp(&rank(&b.state))
                .then_with(|| b.size_bytes.cmp(&a.size_bytes))
                .then_with(|| a.name.cmp(&b.name))
        });

        let (overall_state, summary_text) = summarize_snapshot_overall(lang, &entries);

        Ok(LauncherSnapshot {
            mounts: entries,
            recent_events,
            radar_files,
            telemetry,
            overall_state,
            summary_text,
            display_cache_dir: escape_home(&cache_dir.to_string_lossy()),
            cache_dir: cache_dir.to_string_lossy().into_owned(),
            log_level: cfg.log,
            language: lang.code().to_string(),
            cache_max_gb: (cfg.cache.max_bytes / (1024 * 1024 * 1024)).max(1),
            notifications_enabled: cfg.notifications,
            systemd_ready,
            icon_path: resolve_launcher_icon(),
        })
    }

    pub async fn start_mount(&self, mountpoint: &str) -> Result<()> {
        let mnt_path = Path::new(mountpoint);
        if !mnt_path.exists() {
            fs::create_dir_all(mnt_path)?;
        }
        let escaped = systemd_escape_path(mnt_path);
        let unit = unit_name_for_escaped(&escaped);

        if systemd_template_installed()
            && let Ok(sd) = SystemdClient::connect_session().await
            && sd.unit_set_active(&unit, true).await.is_ok()
        {
            info!(mount = mountpoint, unit, "started mount via systemd user unit");
            return Ok(());
        }

        // Fallback when user has not installed systemd unit yet: spawn completely
        // detached from any terminal PTY so file managers cannot deadlock stdout.
        let bin = resolve_sibling_binary("onerust");
        let mut cmd = Command::new(&bin);
        cmd.arg("--config-file")
            .arg(&self.config_path)
            .arg(mountpoint)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        cmd.spawn()
            .with_context(|| format!("gagal menjalankan {}", bin.display()))?;
        info!(mount = mountpoint, bin = %bin.display(), "started detached onerust daemon");
        Ok(())
    }

    pub async fn stop_mount(&self, mountpoint: &str) -> Result<()> {
        let mnt_path = Path::new(mountpoint);
        let escaped = systemd_escape_path(mnt_path);
        let unit = unit_name_for_escaped(&escaped);

        if systemd_template_installed()
            && let Ok(sd) = SystemdClient::connect_session().await
            && sd.unit_is_active(&unit).await.unwrap_or(false)
        {
            let _ = sd.unit_set_active(&unit, false).await;
        }

        let cfg = self.load_config()?;
        let cache_dir = cfg.resolved_cache_dir().join(&escaped);
        if let Some(status) = read_mount_status(&cache_dir)
            && is_pid_alive(status.pid)
        {
            unsafe {
                libc::kill(status.pid as libc::pid_t, libc::SIGTERM);
            }
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        }

        if active_fuse_mountpoints().contains(mountpoint) {
            let _ = Command::new("fusermount3")
                .args(["-uz", mountpoint])
                .status();
        }
        Ok(())
    }

    pub async fn set_autostart(&self, mountpoint: &str, enabled: bool) -> Result<()> {
        if !systemd_template_installed() {
            bail!("Unit systemd user belum terpasang. Jalankan install.sh terlebih dahulu agar opsi autostart saat login aktif.");
        }
        let escaped = systemd_escape_path(Path::new(mountpoint));
        let unit = unit_name_for_escaped(&escaped);
        let sd = SystemdClient::connect_session().await?;
        sd.unit_set_enabled(&unit, enabled).await?;
        Ok(())
    }

    pub async fn authenticate_mount(&self, mountpoint: &str) -> Result<()> {
        let mnt_path = Path::new(mountpoint);
        if !mnt_path.exists() {
            fs::create_dir_all(mnt_path)?;
        }
        let bin = resolve_sibling_binary("onerust");
        let output = tokio::task::spawn_blocking({
            let bin = bin.clone();
            let cfg_path = self.config_path.clone();
            let mountpoint = mountpoint.to_string();
            move || {
                Command::new(&bin)
                    .arg("--config-file")
                    .arg(&cfg_path)
                    .arg("--auth-only")
                    .arg(&mountpoint)
                    .stdin(Stdio::null())
                    .output()
            }
        })
        .await??;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let msg = stderr.trim();
            if msg.is_empty() {
                bail!("Login dibatalkan atau gagal.");
            }
            bail!("Login gagal: {msg}");
        }
        Ok(())
    }

    pub async fn add_and_mount_account(&self, mountpoint: &str) -> Result<()> {
        let path = Path::new(mountpoint);
        if !path.exists() {
            fs::create_dir_all(path)?;
        }
        if !path.is_dir() {
            bail!("{} bukan sebuah folder.", mountpoint);
        }
        if !is_empty_directory(path) {
            bail!("Folder mountpoint harus kosong: {}", mountpoint);
        }
        self.authenticate_mount(mountpoint).await?;
        self.start_mount(mountpoint).await?;
        self.open_in_file_manager(mountpoint);
        Ok(())
    }

    pub async fn rename_drive(&self, mountpoint: &str, new_name: &str) -> Result<()> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            bail!("Nama drive tidak boleh kosong.");
        }
        if !active_fuse_mountpoints().contains(mountpoint) {
            self.start_mount(mountpoint).await?;
            for _ in 0..40 {
                if active_fuse_mountpoints().contains(mountpoint) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
        }
        let icon = resolve_launcher_icon();
        let mnt = PathBuf::from(mountpoint);
        let new_drive = trimmed.to_string();
        tokio::task::spawn_blocking(move || write_xdg_volume_info_file(&mnt, &new_drive, &icon))
            .await??;
        Ok(())
    }

    pub async fn remove_drive(&self, mountpoint: &str) -> Result<()> {
        let escaped = systemd_escape_path(Path::new(mountpoint));
        let unit = unit_name_for_escaped(&escaped);
        if systemd_template_installed()
            && let Ok(sd) = SystemdClient::connect_session().await
        {
            let _ = sd.unit_set_enabled(&unit, false).await;
            let _ = sd.unit_set_active(&unit, false).await;
        }
        self.stop_mount(mountpoint).await?;

        let cfg = self.load_config()?;
        let cache_entry = cfg.resolved_cache_dir().join(&escaped);
        if cache_entry.exists() {
            fs::remove_dir_all(&cache_entry)?;
        }
        Ok(())
    }

    pub async fn set_language(&self, language: &str) -> Result<String> {
        let mut cfg = self.load_config()?;
        let normalized = normalize_language(language);
        cfg.language = normalized.clone();
        self.save_config(&cfg)?;
        Ok(normalized)
    }

    pub async fn pin_file_path(&self, full_path: &str) -> Result<()> {
        let target = full_path.to_string();
        tokio::task::spawn_blocking(move || set_fuse_xattr(&target, "user.onerust.pinned", b"1"))
            .await?
    }

    pub async fn unpin_file_path(&self, full_path: &str) -> Result<()> {
        let target = full_path.to_string();
        tokio::task::spawn_blocking(move || set_fuse_xattr(&target, "user.onerust.pinned", b"0"))
            .await?
    }

    pub async fn dehydrate_file_path(&self, full_path: &str) -> Result<()> {
        let target = full_path.to_string();
        tokio::task::spawn_blocking(move || set_fuse_xattr(&target, "user.onerust.dehydrate", b"1"))
            .await?
    }

    pub async fn free_unpinned_cache(&self) -> Result<usize> {
        let snap = self.snapshot().await?;
        let mut targets = Vec::new();
        for r in snap.radar_files {
            if !r.pinned && r.state == "cached" {
                targets.push(r.full_path);
            }
        }
        tokio::task::spawn_blocking(move || {
            let mut freed = 0usize;
            for path in targets {
                if set_fuse_xattr(&path, "user.onerust.dehydrate", b"1").is_ok() {
                    freed += 1;
                }
            }
            Ok(freed)
        })
        .await?
    }

    pub async fn update_global_settings(
        &self,
        log_level: &str,
        cache_max_gb: u64,
        notifications_enabled: bool,
        language: &str,
        new_cache_dir: Option<&str>,
    ) -> Result<()> {
        let mut cfg = self.load_config()?;
        let lang = Lang::from_code(language);
        cfg.log = normalize_log_level(log_level);
        cfg.cache.max_bytes = cache_max_gb.clamp(1, 2000) * 1024 * 1024 * 1024;
        cfg.notifications = notifications_enabled;
        cfg.language = lang.code().to_string();

        if let Some(new_dir_str) = new_cache_dir {
            let old_dir = cfg.resolved_cache_dir();
            let new_dir = PathBuf::from(new_dir_str.trim());
            if !new_dir.is_absolute() {
                match lang {
                    Lang::Id => bail!("Lokasi folder cache harus berupa path absolut."),
                    Lang::En => bail!("Cache directory must be an absolute path."),
                }
            }
            if new_dir != old_dir {
                fs::create_dir_all(&new_dir)?;
                let snap = self.snapshot().await?;
                let mut was_active = Vec::new();
                for m in &snap.mounts {
                    if m.active {
                        was_active.push(m.mountpoint.clone());
                        self.stop_mount(&m.mountpoint).await?;
                    }
                    let src = old_dir.join(&m.escaped_mount);
                    let dst = new_dir.join(&m.escaped_mount);
                    if src.exists() && !dst.exists() {
                        tokio::task::spawn_blocking(move || {
                            move_cache_entry_with_fallback(&src, &dst)
                        })
                        .await??;
                    }
                }
                cfg.cache_dir = new_dir.to_string_lossy().into_owned();
                self.save_config(&cfg)?;
                for mnt in was_active {
                    let _ = self.start_mount(&mnt).await;
                }
                return Ok(());
            }
        }

        self.save_config(&cfg)?;
        Ok(())
    }

    pub fn open_in_file_manager(&self, mountpoint: &str) {
        let mnt = mountpoint.to_string();
        std::thread::spawn(move || {
            for _ in 0..40 {
                if active_fuse_mountpoints().contains(&mnt) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            let mut cmd = Command::new("xdg-open");
            cmd.arg(&mnt)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Some(bd) = BaseDirs::new() {
                let plugin_dir = bd.home_dir().join(".local/lib/qt5/plugins");
                if plugin_dir.exists() {
                    let next_qt = match std::env::var_os("QT_PLUGIN_PATH") {
                        Some(existing) if !existing.is_empty() => format!(
                            "{}:{}",
                            plugin_dir.display(),
                            existing.to_string_lossy()
                        ),
                        _ => format!(
                            "{}:/usr/lib/x86_64-linux-gnu/qt5/plugins",
                            plugin_dir.display()
                        ),
                    };
                    cmd.env("QT_PLUGIN_PATH", next_qt);
                }
            }
            let _ = cmd.spawn();
        });
    }
}

fn summarize_snapshot_overall(lang: Lang, entries: &[MountAccountInfo]) -> (SyncState, String) {
    let active_count = entries.iter().filter(|m| m.active).count();
    let total_dl: usize = entries.iter().map(|m| m.active_downloads).sum();
    let total_ul: usize = entries
        .iter()
        .map(|m| m.active_uploads + m.pending_uploads)
        .sum();
    let any_syncing = entries.iter().any(|m| m.active && m.sync_state == SyncState::Syncing);
    let any_error = entries.iter().any(|m| m.active && m.sync_state == SyncState::Error);
    let any_offline = entries.iter().any(|m| m.active && m.sync_state == SyncState::Offline);

    summarize_overall(
        lang,
        entries.len(),
        active_count,
        total_dl,
        total_ul,
        any_syncing,
        any_error,
        any_offline,
    )
}

pub fn format_size_human(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", (b / KB).max(1.0))
    } else {
        format!("{bytes} B")
    }
}

fn format_activity_entry(
    lang: Lang,
    kind: SyncEventKind,
    item_name: &str,
    hint: Option<&str>,
    size_bytes: Option<u64>,
    drive_name: &str,
    ts: i64,
    now: i64,
) -> (String, String) {
    let action_prefix = event_action_prefix(lang, kind);
    let size_text = size_bytes
        .map(|b| format!(" ({})", format_size_human(b)))
        .unwrap_or_default();
    let folder_text = match (lang, hint) {
        (Lang::Id, Some(h)) => format!(" di {h}"),
        (Lang::En, Some(h)) => format!(" in {h}"),
        (_, None) => String::new(),
    };
    let title = format!("{item_name}{size_text}");
    let subtitle = format!(
        "{action_prefix}{folder_text}  •  {drive_name}  •  {}",
        format_time_ago(lang, ts, now)
    );
    (title, subtitle)
}

fn set_fuse_xattr(path: &str, attr_name: &str, value: &[u8]) -> Result<()> {
    let p = Path::new(path);
    let c_path = CString::new(p.as_os_str().as_bytes())
        .with_context(|| format!("invalid path: {path}"))?;
    let c_name = CString::new(attr_name)?;
    let rc = unsafe {
        libc::lsetxattr(
            c_path.as_ptr(),
            c_name.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("gagal mengatur {attr_name} pada {path}"));
    }
    Ok(())
}

fn copy_dir_recursive_with_perms(src: &Path, dst: &Path) -> Result<()> {
    let src_meta = fs::symlink_metadata(src)
        .with_context(|| format!("gagal membaca metadata sumber {}", src.display()))?;
    if src_meta.file_type().is_symlink() {
        bail!("menolak menyalin symlink cache {}", src.display());
    }
    fs::create_dir_all(dst)
        .with_context(|| format!("gagal membuat direktori tujuan {}", dst.display()))?;

    for entry in fs::read_dir(src)
        .with_context(|| format!("gagal membaca direktori {}", src.display()))?
    {
        let entry = entry?;
        let ft = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ft.is_dir() {
            copy_dir_recursive_with_perms(&from, &to)?;
        } else if ft.is_symlink() {
            warn!(path = %from.display(), "skipping unexpected symlink during cache migration");
            continue;
        } else {
            fs::copy(&from, &to).with_context(|| {
                format!("gagal menyalin {} ke {}", from.display(), to.display())
            })?;
            let meta = fs::metadata(&from)?;
            fs::set_permissions(&to, meta.permissions())?;
        }
    }

    fs::set_permissions(dst, src_meta.permissions())?;
    Ok(())
}

fn move_cache_entry_via_staging(src: &Path, dst: &Path) -> Result<()> {
    let dst_parent = dst
        .parent()
        .context("direktori tujuan tidak memiliki parent")?;
    let dst_name = dst
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("cache-entry");
    let dst_tmp = dst_parent.join(format!(".{dst_name}.migrating.{}", std::process::id()));

    if dst_tmp.exists() {
        let _ = fs::remove_dir_all(&dst_tmp);
    }

    if let Err(err) = copy_dir_recursive_with_perms(src, &dst_tmp) {
        let _ = fs::remove_dir_all(&dst_tmp);
        return Err(err);
    }

    if let Err(err) = fs::rename(&dst_tmp, dst) {
        let _ = fs::remove_dir_all(&dst_tmp);
        return Err(err).with_context(|| {
            format!(
                "gagal memindahkan staging {} ke {}",
                dst_tmp.display(),
                dst.display()
            )
        });
    }

    fs::remove_dir_all(src)
        .with_context(|| format!("gagal menghapus cache lama di {}", src.display()))?;
    Ok(())
}

/// Move a cache entry directory from `src` to `dst`, attempting an atomic
/// `fs::rename` first and falling back to a staging recursive copy when moving
/// across filesystems (e.g. `EXDEV`).
pub(crate) fn move_cache_entry_with_fallback(src: &Path, dst: &Path) -> Result<()> {
    if !src.exists() {
        return Ok(());
    }
    if dst.exists() {
        bail!("direktori cache tujuan sudah ada: {}", dst.display());
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }

    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(err) => {
            warn!(
                ?err,
                src = %src.display(),
                dst = %dst.display(),
                "fs::rename lintas filesystem gagal; beralih ke salin rekursif aman"
            );
            move_cache_entry_via_staging(src, dst)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn make_unique_test_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "onerust-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create test root");
        dir
    }

    fn seed_cache_tree(src: &Path) {
        fs::create_dir_all(src.join("content/sub")).expect("create nested subdirs");
        fs::set_permissions(src, fs::Permissions::from_mode(0o700)).expect("chmod 0700 src");

        let tokens = src.join("auth_tokens.json");
        fs::write(&tokens, r#"{"access_token":"secret"}"#).expect("write tokens");
        fs::set_permissions(&tokens, fs::Permissions::from_mode(0o600)).expect("chmod 0600");

        let nested = src.join("content/sub/blob.bin");
        fs::write(&nested, b"cached-payload-123").expect("write nested blob");
        fs::set_permissions(&nested, fs::Permissions::from_mode(0o640)).expect("chmod 0640");
    }

    #[test]
    fn summarizes_multi_account_sync_states() {
        let idle = MountAccountInfo {
            escaped_mount: "home-user-OneDrive".into(),
            mountpoint: "/home/user/OneDrive".into(),
            display_mountpoint: "~/OneDrive".into(),
            account: "a@outlook.com".into(),
            drive_name: "Personal".into(),
            active: true,
            autostart: true,
            sync_state: SyncState::Idle,
            status_kind: "active".into(),
            status_label: "Aktif".into(),
            detail_label: String::new(),
            active_downloads: 0,
            active_uploads: 0,
            pending_uploads: 0,
        };
        let mut downloading = idle.clone();
        downloading.sync_state = SyncState::Syncing;
        downloading.active_downloads = 2;

        let (state, text) = summarize_snapshot_overall(Lang::Id, &[idle.clone(), downloading]);
        assert_eq!(state, SyncState::Syncing);
        assert!(text.contains("Mengunduh 2"));

        let (idle_state, idle_text) = summarize_snapshot_overall(Lang::Id, &[idle.clone()]);
        assert_eq!(idle_state, SyncState::Idle);
        assert!(idle_text.contains("1 drive aktif"));

        let (_, en_text) = summarize_snapshot_overall(Lang::En, &[idle]);
        assert!(en_text.contains("1 active drive"));
    }

    #[test]
    fn move_cache_entry_with_fallback_preserves_files_and_0600_perms() {
        let root = make_unique_test_dir("move-fallback");
        let src = root.join("old/home-user-OneDrive");
        let dst = root.join("new/home-user-OneDrive");
        seed_cache_tree(&src);

        move_cache_entry_with_fallback(&src, &dst).expect("move cache entry");

        assert!(!src.exists(), "source directory should be removed after move");
        assert!(dst.join("auth_tokens.json").exists());
        assert_eq!(
            fs::read_to_string(dst.join("auth_tokens.json")).unwrap(),
            r#"{"access_token":"secret"}"#
        );
        assert_eq!(
            fs::metadata(dst.join("auth_tokens.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            fs::read(dst.join("content/sub/blob.bin")).unwrap(),
            b"cached-payload-123"
        );
        assert_eq!(
            fs::metadata(dst.join("content/sub/blob.bin"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o640
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn move_cache_entry_via_staging_preserves_files_and_0600_perms() {
        let root = make_unique_test_dir("move-staging");
        let src = root.join("old/home-user-OneDrive");
        let dst_parent = root.join("new");
        fs::create_dir_all(&dst_parent).unwrap();
        let dst = dst_parent.join("home-user-OneDrive");
        seed_cache_tree(&src);

        move_cache_entry_via_staging(&src, &dst).expect("staging recursive copy move");

        assert!(!src.exists(), "source directory should be removed after commit");
        let staging_leftover = dst_parent.join(format!(".home-user-OneDrive.migrating.{}", std::process::id()));
        assert!(!staging_leftover.exists(), "staging directory must not remain");
        assert_eq!(
            fs::metadata(dst.join("auth_tokens.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&dst).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::read(dst.join("content/sub/blob.bin")).unwrap(),
            b"cached-payload-123"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
