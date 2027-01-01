use std::fs;
use std::path::Path;
use std::sync::Arc;
use onerust_cache::{CacheEngine, RadarFileEntry, ROOT_INO, StorageStats, SyncState, SyncStatusSnapshot};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

/// Runtime status file written inside `<cacheDir>/<escaped-mount>/sync_status.json`.
pub const SYNC_STATUS_FILENAME: &str = "sync_status.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountStatusReport {
    pub pid: u32,
    pub mounted: bool,
    pub mountpoint: String,
    pub escaped_mount: String,
    pub account: Option<String>,
    pub drive_name: Option<String>,
    pub sync: SyncStatusSnapshot,
    #[serde(default)]
    pub storage: Option<StorageStats>,
    #[serde(default)]
    pub radar_files: Vec<RadarFileEntry>,
}

pub fn read_account_from_tokens(mount_cache_dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(mount_cache_dir.join("auth_tokens.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    v.get("account")
        .and_then(|s| s.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

pub fn parse_xdg_volume_name(raw: &str) -> Option<String> {
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Name=") {
            let name = rest.trim();
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

pub fn read_xdg_volume_name(mountpoint: &Path) -> Option<String> {
    let raw = fs::read_to_string(mountpoint.join(".xdg-volume-info")).ok()?;
    parse_xdg_volume_name(&raw)
}

/// Reads `Name=` from `.xdg-volume-info` purely via in-memory inode lookup and local sparse
/// cache storage, never traversing the mounted FUSE filesystem (which could self-deadlock Tokio).
pub fn read_cached_xdg_volume_name(engine: &CacheEngine) -> Option<String> {
    let root_id = engine.memory.get_by_ino(ROOT_INO)?.snapshot().id;
    let children = engine.memory.get_children(&root_id)?;
    let item_id = children.lookup_id(".xdg-volume-info")?.to_string();
    let snap = engine.memory.get_by_id(&item_id)?.snapshot();
    if snap.deleted {
        return None;
    }
    let bytes = engine
        .sparse
        .read_cached_resident(&item_id, snap.size, &snap.e_tag, 64 * 1024)?;
    let raw = String::from_utf8(bytes).ok()?;
    parse_xdg_volume_name(&raw)
}

pub fn write_xdg_volume_info_file(mountpoint: &Path, drive_name: &str, icon_path: &str) -> std::io::Result<()> {
    let mut body = format!("[Volume Info]\nName={}\n", drive_name.trim());
    if !icon_path.is_empty() && Path::new(icon_path).exists() {
        body.push_str(&format!("IconFile={icon_path}\n"));
    }
    fs::write(mountpoint.join(".xdg-volume-info"), body)
}

pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    Path::new(&format!("/proc/{pid}")).exists()
}

pub fn read_mount_status(mount_cache_dir: &Path) -> Option<MountStatusReport> {
    let raw = fs::read_to_string(mount_cache_dir.join(SYNC_STATUS_FILENAME)).ok()?;
    let mut report: MountStatusReport = serde_json::from_str(&raw).ok()?;
    if report.mounted && !is_pid_alive(report.pid) {
        report.mounted = false;
    }
    Some(report)
}

pub fn write_mount_status(mount_cache_dir: &Path, report: &MountStatusReport) -> std::io::Result<()> {
    let final_path = mount_cache_dir.join(SYNC_STATUS_FILENAME);
    let tmp_path = mount_cache_dir.join(format!("{SYNC_STATUS_FILENAME}.tmp"));
    let json = serde_json::to_vec_pretty(report)?;
    fs::write(&tmp_path, json)?;
    fs::rename(&tmp_path, &final_path)?;
    Ok(())
}

/// Spawns the live status reporter writing `sync_status.json` for tray and launcher UIs.
pub fn spawn_status_reporter(
    engine: Arc<CacheEngine>,
    mount_cache_dir: std::path::PathBuf,
    mountpoint: std::path::PathBuf,
    escaped_mount: String,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let account = read_account_from_tokens(&mount_cache_dir);
        let pid = std::process::id();
        let mut last_snap: Option<SyncStatusSnapshot> = None;
        let mut last_drive_name: Option<Option<String>> = None;
        let mut last_storage: Option<StorageStats> = None;

        loop {
            let sync = engine.sync_status_snapshot();
            let drive_name = read_cached_xdg_volume_name(&engine);
            let (storage, radar_files) = engine.storage_telemetry_and_radar(2048);
            let changed = last_drive_name.as_ref() != Some(&drive_name)
                || last_storage.as_ref() != Some(&storage)
                || last_snap.as_ref().is_none_or(|prev| {
                    prev.state != sync.state
                        || prev.active_downloads != sync.active_downloads
                        || prev.active_uploads != sync.active_uploads
                        || prev.pending_uploads != sync.pending_uploads
                        || prev.delta_syncing != sync.delta_syncing
                        || prev.last_activity != sync.last_activity
                        || prev.last_error != sync.last_error
                        || prev.recent_events.first().map(|e| e.id)
                            != sync.recent_events.first().map(|e| e.id)
                });

            if changed {
                let report = MountStatusReport {
                    pid,
                    mounted: true,
                    mountpoint: mountpoint.to_string_lossy().into_owned(),
                    escaped_mount: escaped_mount.clone(),
                    account: account.clone(),
                    drive_name: drive_name.clone(),
                    sync: sync.clone(),
                    storage: Some(storage.clone()),
                    radar_files,
                };
                let _ = write_mount_status(&mount_cache_dir, &report);
                last_snap = Some(sync.clone());
                last_drive_name = Some(drive_name);
                last_storage = Some(storage);
            }

            let delay_ms = if sync.state == SyncState::Syncing { 750 } else { 2500 };
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(std::time::Duration::from_millis(delay_ms)) => {}
            }
        }

        let (final_storage, final_radar) = engine.storage_telemetry_and_radar(2048);
        let final_report = MountStatusReport {
            pid,
            mounted: false,
            mountpoint: mountpoint.to_string_lossy().into_owned(),
            escaped_mount,
            account,
            drive_name: last_drive_name.flatten(),
            sync: engine.sync_status_snapshot(),
            storage: Some(final_storage),
            radar_files: final_radar,
        };
        let _ = write_mount_status(&mount_cache_dir, &final_report);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn roundtrips_mount_status_report() {
        let dir = tempdir().unwrap();
        let report = MountStatusReport {
            pid: std::process::id(),
            mounted: true,
            mountpoint: "/home/user/OneDrive-Sync".into(),
            escaped_mount: "home-user-OneDrive\\x2dSync".into(),
            account: Some("alice@example.com".into()),
            drive_name: Some("Work OneDrive".into()),
            sync: SyncStatusSnapshot {
                state: SyncState::Syncing,
                active_downloads: 2,
                active_uploads: 0,
                pending_uploads: 0,
                delta_syncing: false,
                last_activity: Some("Mengunduh laporan.xlsx".into()),
                last_error: None,
                recent_events: Vec::new(),
                updated_at_unix: 1_700_000_000,
            },
            storage: None,
            radar_files: Vec::new(),
        };
        write_mount_status(dir.path(), &report).unwrap();
        let loaded = read_mount_status(dir.path()).unwrap();
        assert_eq!(loaded, report);
    }
}
