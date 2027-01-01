use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use chrono::Utc;
use onerust_graph::{DriveItem, GraphClient};
use parking_lot::RwLock;
use tracing::{debug, info, warn};

use crate::config::CacheConfig;
use crate::error::CacheError;
use crate::memory::InodeMemoryStore;
use crate::notify::{InvalidationBus, InvalidationEvent};
use crate::sparse::SparseEngine;
use crate::status::{SyncEventKind, SyncMetrics};
use crate::store::{InodeRecord, MetadataStore};
use crate::uploader::UploadWorker;

/// Background delta synchronizer supporting warm instant startup, cold background
/// tree hydration, two-pass deletions, kernel notifications, and `keep-both` conflict safety.
pub struct DeltaSynchronizer {
    config: CacheConfig,
    graph: GraphClient,
    store: Arc<dyn MetadataStore>,
    memory: Arc<InodeMemoryStore>,
    sparse: Arc<SparseEngine>,
    uploader: Arc<UploadWorker>,
    invalidation_bus: InvalidationBus,
    sync_metrics: RwLock<Option<Arc<SyncMetrics>>>,
}

impl DeltaSynchronizer {
    pub fn new(
        config: CacheConfig,
        graph: GraphClient,
        store: Arc<dyn MetadataStore>,
        memory: Arc<InodeMemoryStore>,
        sparse: Arc<SparseEngine>,
        uploader: Arc<UploadWorker>,
        invalidation_bus: InvalidationBus,
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            graph,
            store,
            memory,
            sparse,
            uploader,
            invalidation_bus,
            sync_metrics: RwLock::new(None),
        })
    }

    pub fn attach_metrics(&self, metrics: Arc<SyncMetrics>) {
        *self.sync_metrics.write() = Some(metrics);
    }

    /// Hydrates in-memory state from `redb` (`< 50 ms` warm start) or initializes root from Graph
    /// on cold start while returning immediately so the mount becomes usable at once.
    pub async fn initialize_mount(&self) -> Result<(), CacheError> {
        let snap = self.store.load_snapshot()?;
        if let Some(root_id) = snap.root_id.clone()
            && !snap.inodes.is_empty()
        {
            let mut by_parent: HashMap<String, Vec<(String, String)>> = HashMap::new();
            for rec in &snap.inodes {
                let is_root = rec.id == root_id;
                self.memory.upsert_record(rec, is_root);
                if !rec.is_dir
                    && !rec.dirty
                    && (rec.size == 0
                        || (snap
                            .verified_chunks
                            .contains(&(rec.id.clone(), rec.e_tag.clone()))
                            && self.sparse.content_path(&rec.id).exists()))
                {
                    self.memory.set_cached(&rec.id, true);
                }
                if !rec.parent_id.is_empty() {
                    by_parent
                        .entry(rec.parent_id.clone())
                        .or_default()
                        .push((rec.name.clone(), rec.id.clone()));
                }
            }
            for (parent_id, children) in by_parent {
                if let Some(p) = self.memory.get_by_id(&parent_id)
                    && p.snapshot().children_hydrated
                {
                    self.memory.set_children(&parent_id, &children);
                }
            }
            info!(
                inodes = snap.inodes.len(),
                "loaded warm metadata snapshot from redb"
            );
            return Ok(());
        }

        // Cold start: fetch root + immediate children so `/` is immediately browsable.
        let root_item = self.graph.get_root().await?;
        let root_rec = InodeMemoryStore::record_from_drive_item(&root_item, false);
        self.memory.upsert_record(&root_rec, true);
        self.store.upsert_inode(&root_rec)?;
        self.store.set_delta_state("root_id", &root_item.id)?;

        match self.graph.list_children(&root_item.id).await {
            Ok(children) => {
                let mut child_records = Vec::with_capacity(children.len());
                let mut child_links = Vec::with_capacity(children.len());
                let mut child_ids = Vec::with_capacity(children.len());
                for item in children {
                    let rec = InodeMemoryStore::record_from_drive_item(&item, false);
                    child_links.push((rec.name.clone(), rec.id.clone()));
                    child_ids.push(rec.id.clone());
                    child_records.push(rec);
                }
                self.store.upsert_inodes_batch(&child_records)?;
                for rec in &child_records {
                    self.memory.upsert_record(rec, false);
                }
                self.memory.set_children(&root_item.id, &child_links);
                self.store.set_children_hydrated(&root_item.id, &child_ids)?;
            }
            Err(err) => {
                warn!(?err, "cold root children preload failed; will lazy-load");
            }
        }
        Ok(())
    }

    /// Runs the background initial tree hydration (if no `delta_link`) followed by the
    /// periodic `30s` delta sync loop until canceled.
    pub async fn run_loop(self: Arc<Self>, cancel: tokio_util::sync::CancellationToken) {
        if self.store.get_delta_state("delta_link").ok().flatten().is_none() {
            let cursor = self
                .store
                .get_delta_state("hydrating_cursor")
                .ok()
                .flatten();
            if let Err(err) = self.run_delta_cycle(cursor.as_deref(), true).await {
                debug!(?err, "initial background tree hydration deferred");
            }
        }

        loop {
            if let Some(m) = self.sync_metrics.read().as_ref() {
                m.set_delta_syncing(true);
            }
            let res = {
                let cursor = self.store.get_delta_state("delta_link").ok().flatten();
                self.run_delta_cycle(cursor.as_deref(), false).await
            };
            if let Some(m) = self.sync_metrics.read().as_ref() {
                m.set_delta_syncing(false);
            }

            let sleep_secs = match res {
                Ok(()) => {
                    self.memory.set_offline(false);
                    if let Some(m) = self.sync_metrics.read().as_ref() {
                        m.set_offline(false);
                        m.clear_error();
                    }
                    self.config.delta_interval_secs
                }
                Err(err) => {
                    if err.is_offline_like() {
                        self.memory.set_offline(true);
                        if let Some(m) = self.sync_metrics.read().as_ref() {
                            m.set_offline(true);
                        }
                    } else if let Some(m) = self.sync_metrics.read().as_ref() {
                        m.record_error(err.to_string());
                    }
                    warn!(?err, "delta sync cycle failed");
                    2
                }
            };

            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_secs(sleep_secs)) => {}
            }
        }
    }

    /// Executes one full paginated delta poll and applies changes incrementally.
    pub async fn run_delta_cycle(
        &self,
        initial_cursor: Option<&str>,
        is_initial_walk: bool,
    ) -> Result<(), CacheError> {
        let mut cursor = initial_cursor.map(|s| s.to_string());
        let mut accumulated: HashMap<String, DriveItem> = HashMap::new();
        let final_delta_link: String;

        loop {
            let page = self.graph.fetch_delta_page(cursor.as_deref()).await?;
            for item in page.items {
                accumulated.insert(item.id.clone(), item);
            }
            if let Some(next) = page.next_link {
                if is_initial_walk {
                    self.store.set_delta_state("hydrating_cursor", &next)?;
                }
                cursor = Some(next);
            } else if let Some(delta) = page.delta_link {
                final_delta_link = delta;
                break;
            } else {
                return Ok(());
            }
        }

        if !accumulated.is_empty() {
            let items: Vec<DriveItem> = accumulated.into_values().collect();
            self.apply_deltas_with_walk(&items, is_initial_walk).await?;
        }

        self.store.set_delta_state("delta_link", &final_delta_link)?;
        if is_initial_walk {
            let _ = self.store.delete_delta_state("hydrating_cursor");
        }
        self.memory.set_offline(false);
        Ok(())
    }

    /// Applies remote delta items in two passes (deferring non-empty directory deletes).
    pub async fn apply_deltas(&self, items: &[DriveItem]) -> Result<(), CacheError> {
        self.apply_deltas_with_walk(items, false).await
    }

    pub async fn apply_deltas_with_walk(
        &self,
        items: &[DriveItem],
        is_initial_walk: bool,
    ) -> Result<(), CacheError> {
        let mut second_pass = Vec::new();
        for item in items {
            if self.apply_single_delta(item, false, is_initial_walk).await? {
                second_pass.push(item);
            }
        }
        for item in second_pass {
            let _ = self.apply_single_delta(item, true, is_initial_walk).await?;
        }
        Ok(())
    }

    /// Returns `Ok(true)` if the delta should be retried in the second pass.
    async fn apply_single_delta(
        &self,
        delta: &DriveItem,
        is_second_pass: bool,
        is_initial_walk: bool,
    ) -> Result<bool, CacheError> {
        let root_id = self.store.get_delta_state("root_id")?.unwrap_or_default();
        if delta.id == root_id {
            return Ok(false);
        }
        let parent_id = delta.parent_id().unwrap_or_default();
        if parent_id.is_empty() {
            return Ok(false);
        }
        let Some(parent_entry) = self.memory.get_by_id(parent_id) else {
            // Parent not cached locally; will be fetched lazily when visited.
            return Ok(false);
        };
        let parent_ino = parent_entry.ino;
        let parent_resident = self.memory.lookup_count(parent_ino) > 0;

        if delta.deleted.is_some() {
            if let Some(existing) = self.memory.get_by_id(&delta.id) {
                let snap = existing.snapshot();
                if snap.is_dir
                    && let Some(children) = self.memory.get_children(&delta.id)
                    && !children.is_empty()
                {
                    if !is_second_pass {
                        return Ok(true);
                    }
                }
                self.uploader.cancel_upload(&delta.id).await;
                let _ = self.sparse.remove_backing_file(&delta.id);
                self.memory.mark_deleted(&delta.id);
                self.store
                    .delete_inode_cascade(&delta.id, Some(&snap.parent_id))?;

                if parent_resident {
                    self.invalidation_bus.emit(InvalidationEvent::Delete {
                        parent_ino,
                        child_ino: snap.ino,
                        name: snap.name.clone(),
                    });
                }
                if !is_initial_walk && let Some(m) = self.sync_metrics.read().as_ref() {
                    let parent_name = parent_entry.snapshot().name;
                    let hint = if parent_name.is_empty() { None } else { Some(parent_name) };
                    m.record_event(
                        SyncEventKind::RemoteDeleted,
                        snap.name,
                        hint,
                        None,
                        false,
                    );
                }
            }
            return Ok(false);
        }

        let local_opt = self.memory.get_by_id(&delta.id);
        let Some(local_entry) = local_opt else {
            // Check if a `local-*` file already exists under `parent_id` with the same name.
            if let Some(children) = self.memory.get_children(parent_id)
                && let Some(existing_id) = children.lookup_id(&delta.name)
                && existing_id.starts_with("local-")
            {
                let old_id = existing_id.to_string();
                let _ = self.sparse.swap_item_id(&old_id, &delta.id);
                self.memory.swap_item_id(&old_id, &delta.id);
                let mut rec = InodeMemoryStore::record_from_drive_item(delta, false);
                rec.dirty = false;
                self.memory.upsert_record(&rec, false);
                self.store.delete_inode_cascade(&old_id, Some(parent_id))?;
                self.store.upsert_inode(&rec)?;
                return Ok(false);
            }

            let rec = InodeMemoryStore::record_from_drive_item(delta, false);
            self.memory.upsert_record(&rec, false);
            self.memory
                .insert_child_link(parent_id, &rec.name, &rec.id);
            self.store.upsert_inode(&rec)?;
            if parent_resident {
                self.invalidation_bus.emit(InvalidationEvent::InvalEntry {
                    parent_ino,
                    name: rec.name.clone(),
                });
            }
            if !is_initial_walk && let Some(m) = self.sync_metrics.read().as_ref() {
                let parent_name = parent_entry.snapshot().name;
                let hint = if parent_name.is_empty() { None } else { Some(parent_name) };
                let is_file = !rec.is_dir;
                m.record_event(
                    SyncEventKind::RemoteAdded,
                    rec.name,
                    hint,
                    if is_file { Some(rec.size) } else { None },
                    is_file,
                );
            }
            return Ok(false);
        };

        let local_snap = local_entry.snapshot();

        // Handle remote move / rename.
        if local_snap.parent_id != parent_id || local_snap.name != delta.name {
            let old_parent_ino = self.memory.ino_for_id(&local_snap.parent_id);
            self.memory
                .remove_child_link(&local_snap.parent_id, &delta.id);
            self.memory
                .insert_child_link(parent_id, &delta.name, &delta.id);
            {
                let mut attr = local_entry.attr.write();
                attr.parent_id = parent_id.to_string();
                attr.name = delta.name.clone();
            }
            self.store
                .move_inode(&delta.id, &local_snap.parent_id, parent_id, &delta.name)?;

            if let Some(old_ino) = old_parent_ino
                && self.memory.lookup_count(old_ino) > 0
            {
                self.invalidation_bus.emit(InvalidationEvent::InvalEntry {
                    parent_ino: old_ino,
                    name: local_snap.name.clone(),
                });
            }
            if parent_resident {
                self.invalidation_bus.emit(InvalidationEvent::InvalEntry {
                    parent_ino,
                    name: delta.name.clone(),
                });
            }
        }

        // Handle remote metadata/content changes.
        let remote_mtime = delta.mod_time_unix();
        let remote_qxh = delta.quick_xor_hash().unwrap_or_default();
        let etag_changed = !delta.e_tag.is_empty() && delta.e_tag != local_snap.e_tag;
        let qxh_differs = !remote_qxh.is_empty()
            && !remote_qxh.eq_ignore_ascii_case(&local_snap.quick_xor_hash);

        if (remote_mtime > local_snap.mtime && etag_changed) || qxh_differs {
            if !local_snap.dirty && !local_snap.is_dir {
                self.memory.set_cached(&delta.id, false);
            }
            if local_snap.dirty && !local_snap.is_dir {
                // Safe `keep-both` conflict resolution: preserve local dirty edits under a conflict copy.
                let conflict_name = build_conflict_filename(&local_snap.name);
                let conflict_id = format!("local-conflict-{}", Utc::now().timestamp_nanos_opt().unwrap_or(0));
                let src_path = self.sparse.content_path(&delta.id);
                let dst_path = self.sparse.content_path(&conflict_id);
                if src_path.exists() {
                    let _ = std::fs::copy(&src_path, &dst_path);
                }

                let conflict_rec = InodeRecord {
                    id: conflict_id.clone(),
                    parent_id: parent_id.to_string(),
                    name: conflict_name.clone(),
                    size: local_snap.size,
                    mtime: local_snap.mtime,
                    ctime: local_snap.ctime,
                    is_dir: false,
                    mode: local_snap.mode,
                    e_tag: String::new(),
                    c_tag: String::new(),
                    quick_xor_hash: String::new(),
                    dirty: true,
                    pinned: false,
                    children_hydrated: false,
                };
                self.memory.upsert_record(&conflict_rec, false);
                self.memory
                    .insert_child_link(parent_id, &conflict_name, &conflict_id);
                self.store.upsert_inode(&conflict_rec)?;
                self.uploader.enqueue(conflict_id, 1);

                warn!(
                    item_id = delta.id,
                    conflict_name,
                    "preserved dirty local edits as conflict copy before applying remote update"
                );
                if parent_resident {
                    self.invalidation_bus.emit(InvalidationEvent::InvalEntry {
                        parent_ino,
                        name: conflict_name.clone(),
                    });
                }
                if !is_initial_walk && let Some(m) = self.sync_metrics.read().as_ref() {
                    m.record_event(
                        SyncEventKind::ConflictSaved,
                        conflict_name,
                        None,
                        Some(local_snap.size),
                        false,
                    );
                }
            }

            if !local_snap.is_dir {
                self.sparse
                    .invalidate_remote_change(&delta.id, &delta.e_tag, delta.size)?;
            }
            let mut rec = InodeMemoryStore::record_from_drive_item(
                delta,
                local_snap.children_hydrated,
            );
            rec.dirty = false;
            self.memory.upsert_record(&rec, false);
            self.store.upsert_inode(&rec)?;

            if !is_initial_walk && let Some(m) = self.sync_metrics.read().as_ref() {
                let parent_name = parent_entry.snapshot().name;
                let hint = if parent_name.is_empty() { None } else { Some(parent_name) };
                m.record_event(
                    SyncEventKind::RemoteUpdated,
                    rec.name,
                    hint,
                    if rec.is_dir { None } else { Some(rec.size) },
                    false,
                );
            }

            if self.memory.lookup_count(local_snap.ino) > 0 {
                self.invalidation_bus.emit(InvalidationEvent::InvalInode {
                    ino: local_snap.ino,
                    offset: 0,
                    len: 0,
                });
            }
        }

        Ok(false)
    }
}

fn build_conflict_filename(name: &str) -> String {
    let host = std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "linux".to_string());
    let ts = Utc::now().format("%Y%m%d-%H%M%S");
    if let Some((stem, ext)) = name.rsplit_once('.')
        && !stem.is_empty()
    {
        return format!("{stem} (conflict-{host}-{ts}).{ext}");
    }
    format!("{name} (conflict-{host}-{ts})")
}

impl CacheError {
    pub fn is_offline_like(&self) -> bool {
        matches!(self, Self::Graph(g) if g.is_offline())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler::DownloadScheduler;
    use crate::store::RedbMetadataStore;
    use onerust_graph::{DeletedFacet, FileFacet, FolderFacet, Hashes};
    use tempfile::tempdir;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn cold_start_background_delta_and_keep_both_conflict_resolution() {
        let dir = tempdir().unwrap();
        let store = Arc::new(RedbMetadataStore::open(&dir.path().join("db.redb")).unwrap());
        let mem = Arc::new(InodeMemoryStore::new());
        let cfg = CacheConfig::for_dir(dir.path().to_path_buf());
        let srv = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/me/drive/root"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "root-1",
                "name": "root",
                "folder": { "childCount": 1 }
            })))
            .mount(&srv)
            .await;

        Mock::given(method("GET"))
            .and(path("/me/drive/items/root-1/children"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "value": [{
                    "id": "doc-1",
                    "name": "notes.txt",
                    "size": 5,
                    "eTag": "etag-v1",
                    "lastModifiedDateTime": "2026-01-01T00:00:00Z",
                    "parentReference": { "id": "root-1" },
                    "file": { "hashes": { "quickXorHash": "abc" } }
                }]
            })))
            .mount(&srv)
            .await;

        let graph = GraphClient::new(None, srv.uri()).unwrap();
        let sched = DownloadScheduler::new(4, 1);
        let sparse = SparseEngine::new(cfg.clone(), store.clone(), graph.clone(), sched).unwrap();
        let bus = InvalidationBus::new(64);
        let uploader = UploadWorker::new(cfg.clone(), graph.clone(), store.clone(), mem.clone(), sparse.clone());
        let delta = DeltaSynchronizer::new(cfg, graph, store.clone(), mem.clone(), sparse.clone(), uploader, bus.clone());

        delta.initialize_mount().await.unwrap();
        assert!(mem.get_by_id("doc-1").is_some());

        // Simulate dirty local edits on doc-1, then apply a conflicting remote delta.
        let doc_entry = mem.get_by_id("doc-1").unwrap();
        mem.inc_lookup(doc_entry.ino);
        {
            let mut a = doc_entry.attr.write();
            a.dirty = true;
        }
        let bf = sparse.open_placeholder("doc-1", 5, "etag-v1", "abc", true).unwrap();
        std::os::unix::fs::FileExt::write_all_at(&bf.file, b"LOCAL", 0).unwrap();
        sparse.release_handle("doc-1");

        let remote_update = DriveItem {
            id: "doc-1".into(),
            name: "notes.txt".into(),
            size: 6,
            last_modified: Some(Utc::now()),
            parent_reference: Some(onerust_graph::DriveItemParent {
                id: "root-1".into(),
                ..Default::default()
            }),
            file: Some(FileFacet {
                hashes: Hashes {
                    quick_xor_hash: "xyz".into(),
                    ..Default::default()
                },
            }),
            e_tag: "etag-v2".into(),
            ..Default::default()
        };

        delta.apply_deltas(&[remote_update]).await.unwrap();

        let children = mem.get_children("root-1").unwrap();
        assert_eq!(children.len(), 2);
        assert!(children.child_ids().iter().any(|id| id.starts_with("local-conflict-")));
        assert!(!mem.get_by_id("doc-1").unwrap().snapshot().dirty);

        // Test two-pass folder + child deletion cleans orphan disk file.
        let del_folder = DriveItem {
            id: "dir-del".into(),
            name: "old_dir".into(),
            parent_reference: Some(onerust_graph::DriveItemParent {
                id: "root-1".into(),
                ..Default::default()
            }),
            folder: Some(FolderFacet::default()),
            deleted: Some(DeletedFacet { state: "deleted".into() }),
            ..Default::default()
        };
        let rec_dir = InodeMemoryStore::record_from_drive_item(&del_folder, true);
        mem.upsert_record(&rec_dir, false);
        mem.insert_child_link("root-1", "old_dir", "dir-del");
        store.upsert_inode(&rec_dir).unwrap();

        let del_child = DriveItem {
            id: "child-del".into(),
            name: "a.bin".into(),
            parent_reference: Some(onerust_graph::DriveItemParent {
                id: "dir-del".into(),
                ..Default::default()
            }),
            deleted: Some(DeletedFacet { state: "deleted".into() }),
            ..Default::default()
        };
        let rec_child = InodeMemoryStore::record_from_drive_item(&del_child, false);
        mem.upsert_record(&rec_child, false);
        mem.insert_child_link("dir-del", "a.bin", "child-del");
        store.upsert_inode(&rec_child).unwrap();
        let _ = sparse.open_placeholder("child-del", 4, "e", "", false).unwrap();
        sparse.release_handle("child-del");
        assert!(sparse.content_path("child-del").exists());

        delta.apply_deltas(&[del_folder, del_child]).await.unwrap();
        assert!(mem.get_by_id("dir-del").is_none());
        assert!(mem.get_by_id("child-del").is_none());
        assert!(!sparse.content_path("child-del").exists());
    }

    #[tokio::test]
    async fn initial_walk_suppresses_notifications_while_incremental_emits_remote_added() {
        let dir = tempdir().unwrap();
        let store = Arc::new(RedbMetadataStore::open(&dir.path().join("db.redb")).unwrap());
        let mem = Arc::new(InodeMemoryStore::new());
        let cfg = CacheConfig::for_dir(dir.path().to_path_buf());
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/me/drive/root"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "root-1",
                "name": "root",
                "folder": { "childCount": 0 }
            })))
            .mount(&srv)
            .await;
        Mock::given(method("GET"))
            .and(path("/me/drive/items/root-1/children"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "value": []
            })))
            .mount(&srv)
            .await;

        let graph = GraphClient::new(None, srv.uri()).unwrap();
        let sched = DownloadScheduler::new(4, 1);
        let sparse = SparseEngine::new(cfg.clone(), store.clone(), graph.clone(), sched).unwrap();
        let metrics = SyncMetrics::new();
        sparse.attach_metrics(Arc::clone(&metrics));
        let bus = InvalidationBus::new(64);
        let uploader = UploadWorker::new(cfg.clone(), graph.clone(), store.clone(), mem.clone(), sparse.clone());
        let delta = DeltaSynchronizer::new(cfg, graph, store, mem, sparse, uploader, bus);
        delta.attach_metrics(Arc::clone(&metrics));

        delta.initialize_mount().await.unwrap();

        let item_walk = DriveItem {
            id: "f-walk".into(),
            name: "existing.pdf".into(),
            size: 100,
            parent_reference: Some(onerust_graph::DriveItemParent {
                id: "root-1".into(),
                ..Default::default()
            }),
            file: Some(FileFacet::default()),
            ..Default::default()
        };
        delta.apply_deltas_with_walk(&[item_walk], true).await.unwrap();
        assert!(metrics.snapshot().recent_events.is_empty());

        let item_new = DriveItem {
            id: "f-new".into(),
            name: "incoming.xlsx".into(),
            size: 2048,
            parent_reference: Some(onerust_graph::DriveItemParent {
                id: "root-1".into(),
                ..Default::default()
            }),
            file: Some(FileFacet::default()),
            ..Default::default()
        };
        delta.apply_deltas_with_walk(&[item_new], false).await.unwrap();
        let snap = metrics.snapshot();
        assert_eq!(snap.recent_events.len(), 1);
        assert_eq!(snap.recent_events[0].kind, SyncEventKind::RemoteAdded);
        assert_eq!(snap.recent_events[0].item_name, "incoming.xlsx");
        assert!(snap.recent_events[0].notify_worthy);
    }
}
