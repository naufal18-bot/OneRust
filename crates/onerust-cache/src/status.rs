use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use chrono::Utc;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

const MAX_RECENT_EVENTS: usize = 40;

/// High-level filesystem synchronization state surfaced to tray and launcher UIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncState {
    Idle,
    Syncing,
    Offline,
    Error,
}

/// Kind of file/folder synchronization event surfaced in the activity feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncEventKind {
    RemoteAdded,
    RemoteUpdated,
    RemoteDeleted,
    ConflictSaved,
    Downloaded,
    Uploaded,
    Error,
}

/// Individual recent sync event kept in a bounded in-memory ring buffer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncEvent {
    pub id: u64,
    pub kind: SyncEventKind,
    pub item_name: String,
    #[serde(default)]
    pub relative_hint: Option<String>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    pub timestamp_unix: i64,
    #[serde(default)]
    pub notify_worthy: bool,
}

/// Disk footprint and on-demand file breakdown for a mounted drive.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageStats {
    pub total_files: u64,
    pub total_cloud_bytes: u64,
    pub local_cached_bytes: u64,
    pub cached_files: u64,
    pub pinned_files: u64,
    pub cloud_only_files: u64,
    pub saved_bytes: u64,
}

/// Entry displayed inside the On-Demand Radar table in `onerust-ui`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RadarFileEntry {
    pub ino: u64,
    pub name: String,
    pub relative_path: String,
    pub size_bytes: u64,
    pub state: String,
    pub pinned: bool,
}

/// Snapshot of live sync activity for a mounted drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStatusSnapshot {
    pub state: SyncState,
    pub active_downloads: usize,
    pub active_uploads: usize,
    pub pending_uploads: usize,
    pub delta_syncing: bool,
    pub last_activity: Option<String>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub recent_events: Vec<SyncEvent>,
    pub updated_at_unix: i64,
}

#[derive(Debug, Clone, Copy)]
enum ActivityKind {
    Download,
    Upload,
}

/// RAII guard that decrements in-flight download/upload counters even on early return.
pub struct ActivityGuard {
    metrics: Arc<SyncMetrics>,
    kind: ActivityKind,
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        match self.kind {
            ActivityKind::Download => {
                self.metrics.active_downloads.fetch_sub(1, Ordering::AcqRel);
            }
            ActivityKind::Upload => {
                self.metrics.active_uploads.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }
}

/// Shared atomic telemetry counters and recent event feed for `CacheEngine`.
#[derive(Debug)]
pub struct SyncMetrics {
    active_downloads: AtomicUsize,
    active_uploads: AtomicUsize,
    pending_uploads: AtomicUsize,
    delta_syncing: AtomicBool,
    offline: AtomicBool,
    last_activity: Mutex<Option<String>>,
    last_error: Mutex<Option<String>>,
    next_event_id: AtomicU64,
    events: Mutex<VecDeque<SyncEvent>>,
}

impl Default for SyncMetrics {
    fn default() -> Self {
        Self {
            active_downloads: AtomicUsize::new(0),
            active_uploads: AtomicUsize::new(0),
            pending_uploads: AtomicUsize::new(0),
            delta_syncing: AtomicBool::new(false),
            offline: AtomicBool::new(false),
            last_activity: Mutex::new(None),
            last_error: Mutex::new(None),
            next_event_id: AtomicU64::new(1),
            events: Mutex::new(VecDeque::with_capacity(MAX_RECENT_EVENTS)),
        }
    }
}

impl SyncMetrics {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn begin_download(self: &Arc<Self>, detail: impl Into<String>) -> ActivityGuard {
        self.active_downloads.fetch_add(1, Ordering::AcqRel);
        *self.last_activity.lock() = Some(detail.into());
        ActivityGuard {
            metrics: Arc::clone(self),
            kind: ActivityKind::Download,
        }
    }

    pub fn begin_upload(self: &Arc<Self>, detail: impl Into<String>) -> ActivityGuard {
        self.active_uploads.fetch_add(1, Ordering::AcqRel);
        *self.last_activity.lock() = Some(detail.into());
        ActivityGuard {
            metrics: Arc::clone(self),
            kind: ActivityKind::Upload,
        }
    }

    pub fn set_pending_uploads(&self, count: usize) {
        self.pending_uploads.store(count, Ordering::Release);
    }

    pub fn set_delta_syncing(&self, active: bool) {
        self.delta_syncing.store(active, Ordering::Release);
        if active {
            *self.last_activity.lock() = Some("Memeriksa perubahan OneDrive...".to_string());
        }
    }

    pub fn set_offline(&self, offline: bool) {
        self.offline.store(offline, Ordering::Release);
    }

    pub fn record_error(&self, err: impl Into<String>) {
        *self.last_error.lock() = Some(err.into());
    }

    pub fn clear_error(&self) {
        *self.last_error.lock() = None;
    }

    pub fn set_activity(&self, activity: impl Into<String>) {
        *self.last_activity.lock() = Some(activity.into());
    }

    pub fn record_event(
        &self,
        kind: SyncEventKind,
        item_name: impl Into<String>,
        relative_hint: Option<String>,
        size_bytes: Option<u64>,
        notify_worthy: bool,
    ) {
        let id = self.next_event_id.fetch_add(1, Ordering::AcqRel);
        let ev = SyncEvent {
            id,
            kind,
            item_name: item_name.into(),
            relative_hint,
            size_bytes,
            timestamp_unix: Utc::now().timestamp(),
            notify_worthy,
        };
        let mut guard = self.events.lock();
        if guard.len() >= MAX_RECENT_EVENTS {
            guard.pop_back();
        }
        guard.push_front(ev);
    }

    pub fn snapshot(&self) -> SyncStatusSnapshot {
        let active_downloads = self.active_downloads.load(Ordering::Acquire);
        let active_uploads = self.active_uploads.load(Ordering::Acquire);
        let pending_uploads = self.pending_uploads.load(Ordering::Acquire);
        let delta_syncing = self.delta_syncing.load(Ordering::Acquire);
        let offline = self.offline.load(Ordering::Acquire);
        let last_error = self.last_error.lock().clone();
        let last_activity = self.last_activity.lock().clone();
        let recent_events: Vec<SyncEvent> = self.events.lock().iter().cloned().collect();

        let state = if active_downloads > 0 || active_uploads > 0 || pending_uploads > 0 || delta_syncing {
            SyncState::Syncing
        } else if offline {
            SyncState::Offline
        } else if last_error.is_some() {
            SyncState::Error
        } else {
            SyncState::Idle
        };

        SyncStatusSnapshot {
            state,
            active_downloads,
            active_uploads,
            pending_uploads,
            delta_syncing,
            last_activity,
            last_error,
            recent_events,
            updated_at_unix: Utc::now().timestamp(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guards_track_syncing_and_return_to_idle() {
        let m = SyncMetrics::new();
        assert_eq!(m.snapshot().state, SyncState::Idle);

        {
            let _dl = m.begin_download("report.pdf");
            let snap = m.snapshot();
            assert_eq!(snap.state, SyncState::Syncing);
            assert_eq!(snap.active_downloads, 1);
            assert_eq!(snap.last_activity.as_deref(), Some("report.pdf"));
        }

        let after = m.snapshot();
        assert_eq!(after.state, SyncState::Idle);
        assert_eq!(after.active_downloads, 0);

        m.set_offline(true);
        assert_eq!(m.snapshot().state, SyncState::Offline);
    }

    #[test]
    fn ring_buffer_caps_recent_events_in_newest_first_order() {
        let m = SyncMetrics::new();
        for i in 0..50u64 {
            m.record_event(
                SyncEventKind::RemoteAdded,
                format!("file-{i}.txt"),
                Some("Documents".into()),
                Some(i * 10),
                true,
            );
        }
        let snap = m.snapshot();
        assert_eq!(snap.recent_events.len(), MAX_RECENT_EVENTS);
        assert_eq!(snap.recent_events[0].item_name, "file-49.txt");
        assert!(snap.recent_events[0].notify_worthy);
        assert_eq!(snap.recent_events.last().unwrap().item_name, "file-10.txt");
    }
}
