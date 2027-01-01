use onerust_cache::{SyncEventKind, SyncState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Id,
    En,
}

impl Lang {
    pub fn from_code(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "id" | "id-id" | "indonesian" | "indonesia" | "bahasa" => Self::Id,
            _ => Self::En,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::En => "en",
        }
    }
}

pub fn format_status_text(
    lang: Lang,
    active: bool,
    state: SyncState,
    dl: usize,
    ul: usize,
    pending_ul: usize,
    activity: Option<&str>,
    last_err: Option<&str>,
) -> (String, String) {
    match lang {
        Lang::Id => {
            if !active {
                return (
                    "Berhenti".to_string(),
                    "Klik tombol sakelar untuk menghubungkan drive ini.".to_string(),
                );
            }
            match state {
                SyncState::Idle => (
                    "Aktif • Tersinkron".to_string(),
                    activity
                        .map(|a| format!("Terakhir: {a}"))
                        .unwrap_or_else(|| "Siap digunakan di Pengelola File".to_string()),
                ),
                SyncState::Syncing => {
                    let mut parts = Vec::new();
                    if dl > 0 {
                        parts.push(format!("{dl} unduhan"));
                    }
                    if ul > 0 || pending_ul > 0 {
                        parts.push(format!("{} unggahan", ul + pending_ul));
                    }
                    let badge = if parts.is_empty() {
                        "Menyinkronkan perubahan...".to_string()
                    } else {
                        format!("Sinkronisasi ({})", parts.join(", "))
                    };
                    (
                        badge,
                        activity.unwrap_or("Memproses transfer file...").to_string(),
                    )
                }
                SyncState::Offline => (
                    "Offline (Cache lokal)".to_string(),
                    "Koneksi terputus — file tersimpan tetap bisa dibuka.".to_string(),
                ),
                SyncState::Error => (
                    "Perlu perhatian".to_string(),
                    last_err.unwrap_or("Terjadi kendala sinkronisasi.").to_string(),
                ),
            }
        }
        Lang::En => {
            if !active {
                return (
                    "Stopped".to_string(),
                    "Toggle the switch to connect this drive.".to_string(),
                );
            }
            match state {
                SyncState::Idle => (
                    "Active • Synced".to_string(),
                    activity
                        .map(|a| format!("Last: {a}"))
                        .unwrap_or_else(|| "Ready in File Explorer".to_string()),
                ),
                SyncState::Syncing => {
                    let mut parts = Vec::new();
                    if dl > 0 {
                        parts.push(format!("{dl} down"));
                    }
                    if ul > 0 || pending_ul > 0 {
                        parts.push(format!("{} up", ul + pending_ul));
                    }
                    let badge = if parts.is_empty() {
                        "Syncing changes...".to_string()
                    } else {
                        format!("Syncing ({})", parts.join(", "))
                    };
                    (
                        badge,
                        activity.unwrap_or("Processing file transfers...").to_string(),
                    )
                }
                SyncState::Offline => (
                    "Offline (Local cache)".to_string(),
                    "Connection lost — cached files stay readable.".to_string(),
                ),
                SyncState::Error => (
                    "Needs attention".to_string(),
                    last_err.unwrap_or("Synchronization error occurred.").to_string(),
                ),
            }
        }
    }
}

pub fn summarize_overall(
    lang: Lang,
    total_mounts: usize,
    active_count: usize,
    total_dl: usize,
    total_ul: usize,
    any_syncing: bool,
    any_error: bool,
    any_offline: bool,
) -> (SyncState, String) {
    if total_mounts == 0 {
        return (
            SyncState::Offline,
            match lang {
                Lang::Id => "Belum ada akun OneDrive terhubung".to_string(),
                Lang::En => "No OneDrive account connected yet".to_string(),
            },
        );
    }
    if active_count == 0 {
        return (
            SyncState::Offline,
            match lang {
                Lang::Id => format!("{total_mounts} akun berhenti (belum ter-mount)"),
                Lang::En => format!("{total_mounts} account(s) paused (not mounted)"),
            },
        );
    }
    if any_syncing || total_dl > 0 || total_ul > 0 {
        let detail = match lang {
            Lang::Id => match (total_dl, total_ul) {
                (0, 0) => "Menyinkronkan folder OneDrive...".to_string(),
                (d, 0) => format!("Mengunduh {d} file/bagian..."),
                (0, u) => format!("Mengunggah {u} file..."),
                (d, u) => format!("Sinkronisasi: {d} unduh, {u} unggah..."),
            },
            Lang::En => match (total_dl, total_ul) {
                (0, 0) => "Syncing OneDrive folders...".to_string(),
                (d, 0) => format!("Downloading {d} file/chunks..."),
                (0, u) => format!("Uploading {u} file(s)..."),
                (d, u) => format!("Syncing: {d} down, {u} up..."),
            },
        };
        return (SyncState::Syncing, detail);
    }
    if any_error {
        return (
            SyncState::Error,
            match lang {
                Lang::Id => "Sebagian akun mengalami error sinkronisasi".to_string(),
                Lang::En => "Some accounts encountered sync errors".to_string(),
            },
        );
    }
    if any_offline {
        return (
            SyncState::Offline,
            match lang {
                Lang::Id => "Offline — menunggu koneksi internet".to_string(),
                Lang::En => "Offline — waiting for network".to_string(),
            },
        );
    }
    (
        SyncState::Idle,
        match lang {
            Lang::Id => format!("{active_count} drive aktif • Tersinkron"),
            Lang::En => format!("{active_count} active drive(s) • Synced"),
        },
    )
}

pub fn format_time_ago(lang: Lang, ts: i64, now: i64) -> String {
    let diff = (now - ts).max(0);
    match lang {
        Lang::Id => {
            if diff < 60 {
                "Baru saja".to_string()
            } else if diff < 3600 {
                format!("{} mnt lalu", diff / 60)
            } else if diff < 86400 {
                format!("{} jam lalu", diff / 3600)
            } else {
                format!("{} hari lalu", diff / 86400)
            }
        }
        Lang::En => {
            if diff < 60 {
                "Just now".to_string()
            } else if diff < 3600 {
                format!("{}m ago", diff / 60)
            } else if diff < 86400 {
                format!("{}h ago", diff / 3600)
            } else {
                format!("{}d ago", diff / 86400)
            }
        }
    }
}

pub fn event_action_prefix(lang: Lang, kind: SyncEventKind) -> &'static str {
    match lang {
        Lang::Id => match kind {
            SyncEventKind::RemoteAdded => "File baru di cloud",
            SyncEventKind::RemoteUpdated => "Diperbarui dari cloud",
            SyncEventKind::RemoteDeleted => "Dihapus dari cloud",
            SyncEventKind::ConflictSaved => "Salinan konflik disimpan",
            SyncEventKind::Downloaded => "Tersedia lokal (diunduh)",
            SyncEventKind::Uploaded => "Selesai diunggah",
            SyncEventKind::Error => "Gagal sinkronisasi",
        },
        Lang::En => match kind {
            SyncEventKind::RemoteAdded => "New file in cloud",
            SyncEventKind::RemoteUpdated => "Updated from cloud",
            SyncEventKind::RemoteDeleted => "Deleted from cloud",
            SyncEventKind::ConflictSaved => "Conflict copy saved",
            SyncEventKind::Downloaded => "Available locally",
            SyncEventKind::Uploaded => "Upload finished",
            SyncEventKind::Error => "Sync failed",
        },
    }
}

pub fn tray_activity_prefix(lang: Lang, kind: SyncEventKind) -> &'static str {
    match lang {
        Lang::Id => match kind {
            SyncEventKind::RemoteAdded => "☁ Baru: ",
            SyncEventKind::Downloaded => "✔ Lokal: ",
            SyncEventKind::Uploaded => "⬆ Unggah: ",
            SyncEventKind::RemoteUpdated => "↻ Perbarui: ",
            SyncEventKind::RemoteDeleted => "✕ Hapus: ",
            SyncEventKind::ConflictSaved => "⚠ Konflik: ",
            SyncEventKind::Error => "! Error: ",
        },
        Lang::En => match kind {
            SyncEventKind::RemoteAdded => "☁ New: ",
            SyncEventKind::Downloaded => "✔ Local: ",
            SyncEventKind::Uploaded => "⬆ Upload: ",
            SyncEventKind::RemoteUpdated => "↻ Updated: ",
            SyncEventKind::RemoteDeleted => "✕ Deleted: ",
            SyncEventKind::ConflictSaved => "⚠ Conflict: ",
            SyncEventKind::Error => "! Error: ",
        },
    }
}
