use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use dashmap::DashMap;
use futures::stream;
use onerust_graph::{DriveItem, GraphClient, QuickXorHasher, UploadTarget};
use parking_lot::RwLock;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::{Semaphore, mpsc};
use tokio_util::io::ReaderStream;
use tracing::{debug, info, warn};

use crate::config::CacheConfig;
use crate::error::CacheError;
use crate::memory::InodeMemoryStore;
use crate::sparse::SparseEngine;
use crate::status::{SyncEventKind, SyncMetrics};
use crate::store::{MetadataStore, UploadSessionRecord};

const UPLOAD_LARGE_THRESHOLD: u64 = 4 * 1024 * 1024; // 4 MiB
const UPLOAD_CHUNK_SIZE: u64 = 320 * 1024 * 32; // 10 MiB (multiple of 320 KiB)
const MAX_UPLOAD_RETRIES: u32 = 5;

#[derive(Debug)]
enum UploadCmd {
    Queue { item_id: String, write_gen: u64 },
    Cancel { item_id: String },
}

/// Event-driven streaming upload worker with zero full-file RAM buffering and
/// resumable Microsoft Graph upload sessions (`nextExpectedRanges`).
pub struct UploadWorker {
    core: Arc<UploadWorkerCore>,
    tx: mpsc::UnboundedSender<UploadCmd>,
}

struct UploadWorkerCore {
    config: CacheConfig,
    graph: GraphClient,
    store: Arc<dyn MetadataStore>,
    memory: Arc<InodeMemoryStore>,
    sparse: Arc<SparseEngine>,
    sem: Arc<Semaphore>,
    canceled: DashMap<String, u64>,
    sync_metrics: RwLock<Option<Arc<SyncMetrics>>>,
}

impl UploadWorker {
    pub fn new(
        config: CacheConfig,
        graph: GraphClient,
        store: Arc<dyn MetadataStore>,
        memory: Arc<InodeMemoryStore>,
        sparse: Arc<SparseEngine>,
    ) -> Arc<Self> {
        let (tx, rx) = mpsc::unbounded_channel();
        let core = Arc::new(UploadWorkerCore {
            sem: Arc::new(Semaphore::new(config.max_uploads_in_flight.max(1))),
            config,
            graph,
            store,
            memory,
            sparse,
            canceled: DashMap::new(),
            sync_metrics: RwLock::new(None),
        });
        let runner = Arc::clone(&core);
        tokio::spawn(async move {
            runner.run_loop(rx).await;
        });
        Arc::new(Self { core, tx })
    }

    pub fn attach_metrics(&self, metrics: Arc<SyncMetrics>) {
        *self.core.sync_metrics.write() = Some(metrics);
    }

    pub fn enqueue(&self, item_id: String, write_gen: u64) {
        let _ = self.tx.send(UploadCmd::Queue { item_id, write_gen });
    }

    pub async fn cancel_upload(&self, item_id: &str) {
        self.core.canceled.insert(item_id.to_string(), u64::MAX);
        let _ = self.tx.send(UploadCmd::Cancel {
            item_id: item_id.to_string(),
        });
        if let Ok(Some(sess)) = self.core.store.get_upload_session(item_id)
            && let Some(url) = sess.upload_url
        {
            let _ = self.core.graph.cancel_upload_session(&url).await;
        }
        let _ = self.core.store.delete_upload_session(item_id);
    }

    /// Re-queues any incomplete upload sessions persisted in `redb` after restart.
    pub fn restore_pending(&self) -> Result<usize, CacheError> {
        let snap = self.core.store.load_snapshot()?;
        let count = snap.uploads.len();
        for sess in snap.uploads {
            self.enqueue(sess.item_id, sess.local_gen);
        }
        Ok(count)
    }

    pub async fn execute_single_upload(&self, item_id: &str, write_gen: u64) -> Result<(), CacheError> {
        self.core.execute_single_upload(item_id, write_gen).await
    }
}

impl UploadWorkerCore {

    async fn run_loop(self: Arc<Self>, mut rx: mpsc::UnboundedReceiver<UploadCmd>) {
        let mut pending: HashMap<String, (u64, tokio::time::Instant)> = HashMap::new();
        let debounce = Duration::from_millis(self.config.upload_debounce_ms);

        loop {
            let next_deadline = pending.values().map(|(_, t)| *t).min();
            tokio::select! {
                maybe_cmd = rx.recv() => {
                    let Some(cmd) = maybe_cmd else { break; };
                    match cmd {
                        UploadCmd::Queue { item_id, write_gen } => {
                            self.canceled.remove(&item_id);
                            pending.insert(item_id, (write_gen, tokio::time::Instant::now() + debounce));
                            if let Some(m) = self.sync_metrics.read().as_ref() {
                                m.set_pending_uploads(pending.len());
                            }
                        }
                        UploadCmd::Cancel { item_id } => {
                            pending.remove(&item_id);
                            if let Some(m) = self.sync_metrics.read().as_ref() {
                                m.set_pending_uploads(pending.len());
                            }
                        }
                    }
                }
                _ = async {
                    if let Some(dl) = next_deadline {
                        tokio::time::sleep_until(dl).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    let now = tokio::time::Instant::now();
                    let ready: Vec<(String, u64)> = pending
                        .iter()
                        .filter(|(_, (_, dl))| *dl <= now)
                        .map(|(k, (g, _))| (k.clone(), *g))
                        .collect();
                    for (id, write_gen) in ready {
                        pending.remove(&id);
                        if let Some(m) = self.sync_metrics.read().as_ref() {
                            m.set_pending_uploads(pending.len());
                        }
                        let worker = Arc::clone(&self);
                        tokio::spawn(async move {
                            let Ok(_permit) = worker.sem.acquire().await else { return; };
                            if let Err(err) = worker.process_upload_with_retries(&id, write_gen).await {
                                if let Some(m) = worker.sync_metrics.read().as_ref() {
                                    let msg = format!("Gagal unggah {id}: {err}");
                                    m.record_error(msg.clone());
                                    let name = worker
                                        .memory
                                        .get_by_id(&id)
                                        .map(|e| e.snapshot().name)
                                        .unwrap_or_else(|| id.clone());
                                    m.record_event(SyncEventKind::Error, name, None, None, false);
                                }
                                warn!(item_id = id, ?err, "upload failed after retries");
                            }
                        });
                    }
                }
            }
        }
    }

    pub async fn process_upload_with_retries(&self, item_id: &str, write_gen: u64) -> Result<(), CacheError> {
        for attempt in 0..=MAX_UPLOAD_RETRIES {
            if self.is_canceled(item_id, write_gen) {
                return Ok(());
            }
            match self.execute_single_upload(item_id, write_gen).await {
                Ok(()) => return Ok(()),
                Err(err) => {
                    if attempt == MAX_UPLOAD_RETRIES {
                        return Err(err);
                    }
                    let delay = Duration::from_secs(1u64 << attempt.min(4));
                    warn!(item_id, attempt, ?err, "upload attempt failed; retrying");
                    tokio::time::sleep(delay).await;
                }
            }
        }
        Ok(())
    }

    fn is_canceled(&self, item_id: &str, write_gen: u64) -> bool {
        self.canceled
            .get(item_id)
            .is_some_and(|v| *v >= write_gen)
    }

    pub async fn execute_single_upload(&self, item_id: &str, write_gen: u64) -> Result<(), CacheError> {
        let Some(entry) = self.memory.get_by_id(item_id) else {
            let _ = self.store.delete_upload_session(item_id);
            return Ok(());
        };
        let snap = entry.snapshot();
        if snap.is_dir || snap.deleted {
            let _ = self.store.delete_upload_session(item_id);
            return Ok(());
        }

        let _ul_guard = self
            .sync_metrics
            .read()
            .as_ref()
            .map(|m| m.begin_upload(format!("Mengunggah {}...", snap.name)));

        // Ensure remote-backed sparse files have all unmodified regions hydrated before upload.
        self.sparse
            .ensure_fully_hydrated(item_id, snap.size, &snap.e_tag, &snap.quick_xor_hash)
            .await?;

        let path = self.sparse.content_path(item_id);
        let file_size = if path.exists() {
            tokio::fs::metadata(&path).await?.len()
        } else {
            0
        };

        let expected_qxh = if file_size == 0 {
            onerust_graph::quick_xor_hash_bytes(&[])
        } else {
            compute_streaming_qxh(&path).await?
        };

        let target = if item_id.starts_with("local-") {
            UploadTarget::NewChild {
                parent_id: &snap.parent_id,
                name: &snap.name,
            }
        } else {
            UploadTarget::ExistingItem { item_id }
        };

        let remote_item: DriveItem = if file_size < UPLOAD_LARGE_THRESHOLD {
            let stream_file = if path.exists() {
                File::open(&path).await?
            } else {
                File::create(&path).await?
            };
            let stream = ReaderStream::with_capacity(stream_file, 64 * 1024);
            self.graph
                .upload_small_stream(target, file_size, stream)
                .await?
        } else {
            self.upload_large_resumable(item_id, write_gen, &snap, &path, file_size, &expected_qxh)
                .await?
        };

        if let Some(remote_qxh) = remote_item.quick_xor_hash()
            && !remote_qxh.eq_ignore_ascii_case(&expected_qxh)
        {
            return Err(CacheError::HashMismatch(format!(
                "uploaded QuickXorHash mismatch: local={expected_qxh}, remote={remote_qxh}"
            )));
        }

        // Check if `rename()` happened while this `local-*` upload was in flight.
        let latest_snap = entry.snapshot();
        let pending_rename = self
            .store
            .get_upload_session(item_id)?
            .and_then(|s| s.pending_remote_rename)
            .or_else(|| {
                if latest_snap.parent_id != snap.parent_id || latest_snap.name != snap.name {
                    Some((latest_snap.parent_id.clone(), latest_snap.name.clone()))
                } else {
                    None
                }
            });

        let final_remote = if let Some((new_parent, new_name)) = pending_rename {
            self.graph
                .rename_move(&remote_item.id, Some(&new_parent), Some(&new_name))
                .await
                .unwrap_or(remote_item)
        } else {
            remote_item
        };

        // Reconcile IDs if this was a `local-*` creation.
        if item_id != final_remote.id && item_id.starts_with("local-") {
            let _ = self.sparse.swap_item_id(item_id, &final_remote.id);
            self.memory.swap_item_id(item_id, &final_remote.id);
            self.store
                .delete_inode_cascade(item_id, Some(&latest_snap.parent_id))?;
        }
        let _ = self.store.delete_upload_session(item_id);

        let mut updated = InodeMemoryStore::record_from_drive_item(&final_remote, false);
        if updated.parent_id.is_empty() {
            updated.parent_id = latest_snap.parent_id;
        }
        if updated.name.is_empty() {
            updated.name = latest_snap.name;
        }
        updated.size = file_size;
        updated.quick_xor_hash = expected_qxh;
        updated.dirty = false;
        let uploaded_name = updated.name.clone();
        self.memory.upsert_record(&updated, false);
        self.store.upsert_inode(&updated)?;

        if let Some(m) = self.sync_metrics.read().as_ref() {
            m.record_event(
                SyncEventKind::Uploaded,
                uploaded_name,
                None,
                Some(file_size),
                false,
            );
        }

        info!(old_id = item_id, remote_id = updated.id, size = file_size, "upload completed");
        Ok(())
    }

    async fn upload_large_resumable(
        &self,
        item_id: &str,
        write_gen: u64,
        snap: &crate::memory::InodeAttrSnapshot,
        path: &Path,
        file_size: u64,
        expected_qxh: &str,
    ) -> Result<DriveItem, CacheError> {
        let mut sess = match self.store.get_upload_session(item_id)? {
            Some(existing) if existing.local_gen == write_gen && existing.upload_url.is_some() => {
                let url = existing.upload_url.as_ref().unwrap();
                match self.graph.query_upload_session(url).await {
                    Ok(remote_sess) => {
                        let mut updated = existing;
                        if let Some(off) = remote_sess.next_expected_offset() {
                            updated.next_offset = off;
                        }
                        self.store.put_upload_session(&updated)?;
                        updated
                    }
                    Err(_) => self.create_new_session(item_id, write_gen, snap, file_size, expected_qxh).await?,
                }
            }
            _ => self.create_new_session(item_id, write_gen, snap, file_size, expected_qxh).await?,
        };

        let upload_url = sess
            .upload_url
            .clone()
            .ok_or_else(|| CacheError::InvalidArgument("missing uploadUrl".into()))?;

        let mut offset = sess.next_offset;
        while offset < file_size {
            if self.is_canceled(item_id, write_gen) {
                return Err(CacheError::Canceled);
            }
            let end = (offset + UPLOAD_CHUNK_SIZE).min(file_size) - 1;
            let len = end - offset + 1;

            let mut f = File::open(path).await?;
            f.seek(std::io::SeekFrom::Start(offset)).await?;
            let chunk_reader = f.take(len);
            let stream = ReaderStream::with_capacity(chunk_reader, 64 * 1024);

            match self
                .graph
                .upload_chunk(&upload_url, offset, end, file_size, stream)
                .await?
            {
                Some(remote_item) => {
                    return Ok(remote_item);
                }
                None => {
                    offset = end + 1;
                    sess.next_offset = offset;
                    self.store.put_upload_session(&sess)?;
                    debug!(item_id, offset, file_size, "uploaded chunk");
                }
            }
        }

        // Fallback lookup if final chunk returned empty body.
        if item_id.starts_with("local-") {
            Ok(self.graph.get_child_by_name(&snap.parent_id, &snap.name).await?)
        } else {
            Ok(self.graph.get_item(item_id).await?)
        }
    }

    async fn create_new_session(
        &self,
        item_id: &str,
        write_gen: u64,
        snap: &crate::memory::InodeAttrSnapshot,
        file_size: u64,
        expected_qxh: &str,
    ) -> Result<UploadSessionRecord, CacheError> {
        let target = if item_id.starts_with("local-") {
            UploadTarget::NewChild {
                parent_id: &snap.parent_id,
                name: &snap.name,
            }
        } else {
            UploadTarget::ExistingItem { item_id }
        };
        let last_mod = DateTime::<Utc>::from_timestamp(snap.mtime, 0);
        let resp = self.graph.create_upload_session(target, last_mod).await?;
        let next_offset = resp.next_expected_offset().unwrap_or(0);

        let rec = UploadSessionRecord {
            item_id: item_id.to_string(),
            local_gen: write_gen,
            parent_id: snap.parent_id.clone(),
            name: snap.name.clone(),
            upload_url: Some(resp.upload_url),
            expiration_ts: 0,
            next_offset,
            total_size: file_size,
            expected_qxh: expected_qxh.to_string(),
            mtime: snap.mtime,
            pending_remote_rename: None,
        };
        self.store.put_upload_session(&rec)?;
        Ok(rec)
    }
}

async fn compute_streaming_qxh(path: &Path) -> Result<String, CacheError> {
    let mut f = File::open(path).await?;
    let mut hasher = QuickXorHasher::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_base64())
}

/// Convenience helper for testing chunk stream uploads with in-memory bytes.
pub fn single_chunk_stream(data: &'static [u8]) -> impl futures::Stream<Item = Result<Bytes, std::io::Error>> {
    stream::iter(vec![Ok(Bytes::from_static(data))])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler::DownloadScheduler;
    use crate::store::{InodeRecord, RedbMetadataStore};
    use onerust_graph::quick_xor_hash_bytes;
    use tempfile::tempdir;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn resumes_interrupted_large_upload_from_next_expected_ranges_and_applies_deferred_rename() {
        let dir = tempdir().unwrap();
        let store = Arc::new(RedbMetadataStore::open(&dir.path().join("db.redb")).unwrap());
        let mem = Arc::new(InodeMemoryStore::new());
        let cfg = CacheConfig::for_dir(dir.path().to_path_buf());
        let srv = MockServer::start().await;

        let total_size = 4 * 1024 * 1024 + 512;
        let payload = vec![0x77u8; total_size];
        let qxh = quick_xor_hash_bytes(&payload);
        let resume_offset = 320 * 1024 * 6; // simulate server already received first ~1.92 MiB
        let upload_url = format!("{}/upload/resumable-1", srv.uri());

        Mock::given(method("GET"))
            .and(path("/upload/resumable-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uploadUrl": upload_url,
                "expirationDateTime": "2026-12-31T23:59:59Z",
                "nextExpectedRanges": [format!("{resume_offset}-")]
            })))
            .mount(&srv)
            .await;

        let expected_range = format!("bytes {resume_offset}-{}/{}", total_size - 1, total_size);
        Mock::given(method("PUT"))
            .and(path("/upload/resumable-1"))
            .and(header("content-range", expected_range.as_str()))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id": "remote-uploaded-1",
                "name": "initial.bin",
                "size": total_size,
                "parentReference": { "id": "root-1" },
                "file": { "hashes": { "quickXorHash": qxh } }
            })))
            .expect(1)
            .mount(&srv)
            .await;

        Mock::given(method("PATCH"))
            .and(path("/me/drive/items/remote-uploaded-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "remote-uploaded-1",
                "name": "renamed.bin",
                "size": total_size,
                "parentReference": { "id": "root-1" },
                "file": { "hashes": { "quickXorHash": qxh } }
            })))
            .expect(1)
            .mount(&srv)
            .await;

        let graph = GraphClient::new(None, srv.uri()).unwrap();
        let sched = DownloadScheduler::new(2, 1);
        let sparse = SparseEngine::new(cfg.clone(), store.clone(), graph.clone(), sched).unwrap();
        let worker = UploadWorker::new(cfg, graph, store.clone(), mem.clone(), sparse.clone());

        let rec = InodeRecord {
            id: "local-up-1".into(),
            parent_id: "root-1".into(),
            name: "renamed.bin".into(),
            size: total_size as u64,
            mtime: 1_700_000_000,
            ctime: 1_700_000_000,
            is_dir: false,
            mode: 0o644,
            e_tag: String::new(),
            c_tag: String::new(),
            quick_xor_hash: String::new(),
            dirty: true,
            pinned: false,
            children_hydrated: false,
        };
        mem.upsert_record(&rec, false);
        store.upsert_inode(&rec).unwrap();
        std::fs::write(sparse.content_path("local-up-1"), &payload).unwrap();

        // Persist pre-crash session with pending deferred rename.
        store
            .put_upload_session(&UploadSessionRecord {
                item_id: "local-up-1".into(),
                local_gen: 1,
                parent_id: "root-1".into(),
                name: "initial.bin".into(),
                upload_url: Some(upload_url),
                expiration_ts: 0,
                next_offset: 0,
                total_size: total_size as u64,
                expected_qxh: qxh,
                mtime: 1_700_000_000,
                pending_remote_rename: Some(("root-1".into(), "renamed.bin".into())),
            })
            .unwrap();

        worker.execute_single_upload("local-up-1", 1).await.unwrap();

        assert!(mem.get_by_id("local-up-1").is_none());
        let remote = mem.get_by_id("remote-uploaded-1").unwrap().snapshot();
        assert_eq!(remote.name, "renamed.bin");
        assert!(!remote.dirty);
        assert!(store.get_upload_session("local-up-1").unwrap().is_none());
    }
}
