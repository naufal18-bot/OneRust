//! Incremental metadata, sparse chunk hydration, scheduler, delta sync, and upload engine.

pub mod config;
pub mod delta;
pub mod error;
pub mod memory;
pub mod notify;
pub mod scheduler;
pub mod singleflight;
pub mod sparse;
pub mod status;
pub mod store;
pub mod uploader;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use chrono::Utc;
use onerust_graph::GraphClient;
use parking_lot::Mutex;
use tokio_util::sync::CancellationToken;

pub use config::CacheConfig;
pub use delta::DeltaSynchronizer;
pub use error::CacheError;
pub use memory::{ChildIndex, InodeAttrSnapshot, InodeEntry, InodeMemoryStore, ROOT_INO};
pub use notify::{InvalidationBus, InvalidationEvent};
pub use onerust_graph::DriveQuota;
pub use scheduler::{CallerClassifier, DownloadPriority, DownloadScheduler};
pub use singleflight::SingleflightMap;
pub use sparse::SparseEngine;
pub use sparse::evictor::CacheEvictor;
pub use status::{RadarFileEntry, StorageStats, SyncEvent, SyncEventKind, SyncMetrics, SyncState, SyncStatusSnapshot};
pub use store::{InodeRecord, MetadataStore, RedbMetadataStore, UploadSessionRecord};
pub use uploader::UploadWorker;

const RESTRICTED_NAMES: &[&str] = &[
    ".Trash",
    ".DS_Store",
    "desktop.ini",
    "thumbs.db",
    ".xdg-volume-info",
];

struct CachedStatFs {
    quota: DriveQuota,
    fetched_at: Instant,
    refreshing: bool,
}

/// Lightweight remote thumbnail fetch request emitted when a directory listing discovers
/// Microsoft Graph thumbnails for cloud items.
#[derive(Debug, Clone)]
pub struct ThumbnailJob {
    pub item_id: String,
    pub parent_id: String,
    pub name: String,
    pub mtime: i64,
    pub size: u64,
    pub medium_url: Option<String>,
    pub large_url: Option<String>,
}

/// Unified high-level cache & sync facade consumed by `onerust-fuse` and `onerust-daemon`.
pub struct CacheEngine {
    pub config: CacheConfig,
    pub graph: GraphClient,
    pub store: Arc<dyn MetadataStore>,
    pub memory: Arc<InodeMemoryStore>,
    pub sparse: Arc<SparseEngine>,
    pub scheduler: Arc<DownloadScheduler>,
    pub classifier: CallerClassifier,
    pub dir_singleflight: SingleflightMap<String, ()>,
    pub delta: Arc<DeltaSynchronizer>,
    pub uploader: Arc<UploadWorker>,
    pub evictor: Arc<CacheEvictor>,
    pub invalidations: InvalidationBus,
    pub sync_metrics: Arc<SyncMetrics>,
    thumbnail_tx: tokio::sync::broadcast::Sender<ThumbnailJob>,
    statfs_cache: Mutex<Option<CachedStatFs>>,
    local_id_seq: AtomicU64,
}

impl CacheEngine {
    pub fn open(config: CacheConfig, graph: GraphClient) -> Result<Arc<Self>, CacheError> {
        let store: Arc<dyn MetadataStore> = Arc::new(RedbMetadataStore::open(&config.db_path())?);
        Self::with_store(config, graph, store)
    }

    pub fn with_store(
        config: CacheConfig,
        graph: GraphClient,
        store: Arc<dyn MetadataStore>,
    ) -> Result<Arc<Self>, CacheError> {
        let memory = Arc::new(InodeMemoryStore::new());
        let sync_metrics = SyncMetrics::new();
        let scheduler =
            DownloadScheduler::new(config.max_concurrent_downloads, config.max_p2_downloads);
        let sparse = SparseEngine::new(
            config.clone(),
            Arc::clone(&store),
            graph.clone(),
            Arc::clone(&scheduler),
        )?;
        sparse.attach_metrics(Arc::clone(&sync_metrics));
        let invalidations = InvalidationBus::new(2048);
        let uploader = UploadWorker::new(
            config.clone(),
            graph.clone(),
            Arc::clone(&store),
            Arc::clone(&memory),
            Arc::clone(&sparse),
        );
        uploader.attach_metrics(Arc::clone(&sync_metrics));
        let delta = DeltaSynchronizer::new(
            config.clone(),
            graph.clone(),
            Arc::clone(&store),
            Arc::clone(&memory),
            Arc::clone(&sparse),
            Arc::clone(&uploader),
            invalidations.clone(),
        );
        delta.attach_metrics(Arc::clone(&sync_metrics));
        let evictor = Arc::new(CacheEvictor::new(
            config.clone(),
            Arc::clone(&store),
            Arc::clone(&memory),
            Arc::clone(&sparse),
        ));

        let (thumbnail_tx, _) = tokio::sync::broadcast::channel(1024);

        Ok(Arc::new(Self {
            config,
            graph,
            store,
            memory,
            sparse,
            scheduler,
            classifier: CallerClassifier::new(),
            dir_singleflight: SingleflightMap::new(),
            delta,
            uploader,
            evictor,
            invalidations,
            sync_metrics,
            thumbnail_tx,
            statfs_cache: Mutex::new(None),
            local_id_seq: AtomicU64::new(1),
        }))
    }

    pub fn subscribe_thumbnails(&self) -> tokio::sync::broadcast::Receiver<ThumbnailJob> {
        self.thumbnail_tx.subscribe()
    }

    /// Reconstructs the mount-relative path for `item_id` strictly from in-memory parent links.
    pub fn relative_path_for_id(&self, item_id: &str) -> Option<std::path::PathBuf> {
        let root_id = self.memory.get_by_ino(ROOT_INO)?.snapshot().id;
        let mut parts = Vec::new();
        let mut cur = item_id.to_string();
        for _ in 0..128 {
            if cur == root_id {
                parts.reverse();
                let mut rel = std::path::PathBuf::new();
                for p in parts {
                    rel.push(p);
                }
                return Some(rel);
            }
            let snap = self.memory.get_by_id(&cur)?.snapshot();
            if snap.name.is_empty() || snap.parent_id.is_empty() {
                return None;
            }
            parts.push(snap.name);
            cur = snap.parent_id;
        }
        None
    }

    pub fn sync_status_snapshot(&self) -> SyncStatusSnapshot {
        self.sync_metrics.snapshot()
    }

    /// Computes total cloud vs local cached footprint plus the prioritized On-Demand Radar list.
    pub fn storage_telemetry_and_radar(&self, limit: usize) -> (StorageStats, Vec<RadarFileEntry>) {
        let local_cached_bytes = self.store.total_resident_bytes().unwrap_or(0);
        let mut total_files = 0u64;
        let mut total_cloud_bytes = 0u64;
        let mut cached_files = 0u64;
        let mut pinned_files = 0u64;
        let mut cloud_only_files = 0u64;
        let mut items = Vec::new();

        for snap in self.memory.all_snapshots() {
            if snap.is_dir || snap.deleted || is_restricted_name(&snap.name) {
                continue;
            }
            total_files += 1;
            total_cloud_bytes = total_cloud_bytes.saturating_add(snap.size);

            let state = if snap.pinned {
                pinned_files += 1;
                "pinned"
            } else if snap.cached {
                cached_files += 1;
                "cached"
            } else if snap.dirty {
                cached_files += 1;
                "cached"
            } else {
                cloud_only_files += 1;
                "cloud"
            };

            let rel = self
                .relative_path_for_id(&snap.id)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| snap.name.clone());

            items.push(RadarFileEntry {
                ino: snap.ino,
                name: snap.name,
                relative_path: rel,
                size_bytes: snap.size,
                state: state.to_string(),
                pinned: snap.pinned,
            });
        }

        // Prioritize pinned/cached items first so users can dehydrate heavy local files in 1 click,
        // then sort remaining cloud files by descending size.
        items.sort_by(|a, b| {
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
        items.truncate(limit);

        let stats = StorageStats {
            total_files,
            total_cloud_bytes,
            local_cached_bytes,
            cached_files,
            pinned_files,
            cloud_only_files,
            saved_bytes: total_cloud_bytes.saturating_sub(local_cached_bytes),
        };
        (stats, items)
    }

    pub async fn initialize(&self) -> Result<(), CacheError> {
        self.delta.initialize_mount().await?;
        let _ = self.uploader.restore_pending();
        let _ = self.evictor.sweep_orphans();
        Ok(())
    }

    pub fn spawn_background_tasks(self: &Arc<Self>, cancel: CancellationToken) {
        let delta = Arc::clone(&self.delta);
        let c1 = cancel.clone();
        tokio::spawn(async move {
            delta.run_loop(c1).await;
        });

        let evictor = Arc::clone(&self.evictor);
        let c2 = cancel;
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = c2.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_secs(60)) => {
                        let _ = evictor.run_eviction_pass();
                    }
                }
            }
        });
    }

    pub fn is_offline(&self) -> bool {
        self.memory.is_offline()
    }

    /// Adaptive kernel cache TTL: `120s` when healthy/online, `5s` when offline.
    pub fn kernel_ttl(&self) -> Duration {
        if self.is_offline() {
            Duration::from_secs(5)
        } else {
            Duration::from_secs(120)
        }
    }

    pub fn getattr(&self, ino: u64) -> Result<InodeAttrSnapshot, CacheError> {
        let entry = self
            .memory
            .get_by_ino(ino)
            .ok_or_else(|| CacheError::NotFound(format!("ino {ino}")))?;
        let snap = entry.snapshot();
        if snap.deleted {
            return Err(CacheError::NotFound(format!("ino {ino} deleted")));
        }
        Ok(snap)
    }

    pub async fn lookup(&self, parent_ino: u64, name: &str) -> Result<InodeAttrSnapshot, CacheError> {
        let parent = self
            .memory
            .get_by_ino(parent_ino)
            .ok_or_else(|| CacheError::NotFound(format!("parent ino {parent_ino}")))?;
        let parent_snap = parent.snapshot();
        if !parent_snap.is_dir {
            return Err(CacheError::NotDir(parent_snap.id));
        }

        self.ensure_children_hydrated(&parent_snap.id).await?;

        let idx = self
            .memory
            .get_children(&parent_snap.id)
            .ok_or_else(|| CacheError::NotFound(name.to_string()))?;
        let child_id = idx
            .lookup_id(name)
            .ok_or_else(|| CacheError::NotFound(name.to_string()))?;
        let child = self
            .memory
            .get_by_id(child_id)
            .ok_or_else(|| CacheError::NotFound(name.to_string()))?;
        let snap = child.snapshot();
        if snap.deleted {
            return Err(CacheError::NotFound(name.to_string()));
        }
        self.memory.inc_lookup(snap.ino);
        Ok(snap)
    }

    pub async fn readdir(&self, parent_ino: u64) -> Result<Vec<InodeAttrSnapshot>, CacheError> {
        let parent = self
            .memory
            .get_by_ino(parent_ino)
            .ok_or_else(|| CacheError::NotFound(format!("parent ino {parent_ino}")))?;
        let parent_snap = parent.snapshot();
        if !parent_snap.is_dir {
            return Err(CacheError::NotDir(parent_snap.id));
        }

        self.ensure_children_hydrated(&parent_snap.id).await?;

        let mut out = Vec::new();
        if let Some(idx) = self.memory.get_children(&parent_snap.id) {
            for cid in idx.child_ids() {
                if let Some(child) = self.memory.get_by_id(cid) {
                    let snap = child.snapshot();
                    if !snap.deleted {
                        out.push(snap);
                    }
                }
            }
        }
        Ok(out)
    }

    pub async fn ensure_children_hydrated(&self, parent_id: &str) -> Result<(), CacheError> {
        if let Some(entry) = self.memory.get_by_id(parent_id)
            && entry.snapshot().children_hydrated
        {
            return Ok(());
        }

        let parent_id_owned = parent_id.to_string();
        self.dir_singleflight
            .run(parent_id_owned.clone(), || async {
                if let Some(entry) = self.memory.get_by_id(&parent_id_owned)
                    && entry.snapshot().children_hydrated
                {
                    return Ok::<(), CacheError>(());
                }
                let items = self.graph.list_children(&parent_id_owned).await?;
                let mut records = Vec::with_capacity(items.len());
                let mut links = Vec::with_capacity(items.len());
                let mut ids = Vec::with_capacity(items.len());
                let mut thumb_jobs = Vec::new();

                for item in items {
                    let rec = InodeMemoryStore::record_from_drive_item(&item, false);
                    let (medium_url, large_url) = item.preferred_thumbnail_urls();
                    if !rec.is_dir
                        && rec.size > 0
                        && (medium_url.is_some() || large_url.is_some())
                    {
                        thumb_jobs.push(ThumbnailJob {
                            item_id: rec.id.clone(),
                            parent_id: rec.parent_id.clone(),
                            name: rec.name.clone(),
                            mtime: rec.mtime,
                            size: rec.size,
                            medium_url: medium_url.map(ToOwned::to_owned),
                            large_url: large_url.map(ToOwned::to_owned),
                        });
                    }
                    links.push((rec.name.clone(), rec.id.clone()));
                    ids.push(rec.id.clone());
                    records.push(rec);
                }

                self.store.upsert_inodes_batch(&records)?;
                for rec in &records {
                    self.memory.upsert_record(rec, false);
                }
                self.memory.set_children(&parent_id_owned, &links);
                self.store.set_children_hydrated(&parent_id_owned, &ids)?;
                for job in thumb_jobs {
                    let _ = self.thumbnail_tx.send(job);
                }
                Ok(())
            })
            .await
            .map_err(|msg| CacheError::Io(std::io::Error::other(msg)))
    }

    /// Cached `statfs` with `60s` TTL and background stale-while-revalidate refresh.
    pub async fn statfs(self: &Arc<Self>) -> Result<DriveQuota, CacheError> {
        let now = Instant::now();
        let (cached, needs_bg_refresh) = {
            let mut guard = self.statfs_cache.lock();
            match &mut *guard {
                Some(c) => {
                    let stale = now.duration_since(c.fetched_at) >= Duration::from_secs(60);
                    let trigger = stale && !c.refreshing;
                    if trigger {
                        c.refreshing = true;
                    }
                    (Some(c.quota.clone()), trigger)
                }
                None => (None, false),
            }
        };

        if let Some(quota) = cached {
            if needs_bg_refresh {
                let engine = Arc::clone(self);
                tokio::spawn(async move {
                    if let Ok(drive) = engine.graph.get_drive().await {
                        *engine.statfs_cache.lock() = Some(CachedStatFs {
                            quota: drive.quota,
                            fetched_at: Instant::now(),
                            refreshing: false,
                        });
                    } else if let Some(ref mut c) = *engine.statfs_cache.lock() {
                        c.refreshing = false;
                    }
                });
            }
            return Ok(quota);
        }

        if self.is_offline() {
            return Ok(DriveQuota {
                total: 5 * 1024 * 1024 * 1024,
                used: 0,
                remaining: 5 * 1024 * 1024 * 1024,
                deleted: 0,
                state: "normal".to_string(),
                file_count: 0,
            });
        }

        let drive = self.graph.get_drive().await?;
        let quota = drive.quota.clone();
        *self.statfs_cache.lock() = Some(CachedStatFs {
            quota: drive.quota,
            fetched_at: Instant::now(),
            refreshing: false,
        });
        Ok(quota)
    }

    pub fn open_file(&self, ino: u64, write_requested: bool) -> Result<InodeAttrSnapshot, CacheError> {
        let snap = self.getattr(ino)?;
        if snap.is_dir {
            return Err(CacheError::IsDir(snap.id));
        }
        if write_requested && self.is_offline() {
            return Err(CacheError::ReadOnly("filesystem is offline".into()));
        }
        if write_requested
            || snap.dirty
            || snap.cached
            || self.sparse.has_local_backing(&snap.id)
        {
            self.sparse.open_placeholder(
                &snap.id,
                snap.size,
                &snap.e_tag,
                &snap.quick_xor_hash,
                snap.dirty,
            )?;
            self.sparse.set_display_name(&snap.id, &snap.name);
        }
        Ok(snap)
    }

    pub async fn read_file(
        &self,
        ino: u64,
        pid: u32,
        offset: u64,
        size: u32,
    ) -> Result<Vec<u8>, CacheError> {
        self.read_file_with_opener(ino, pid, false, offset, size)
            .await
    }

    pub async fn read_file_with_opener(
        &self,
        ino: u64,
        pid: u32,
        opener_skip_uncached: bool,
        offset: u64,
        size: u32,
    ) -> Result<Vec<u8>, CacheError> {
        let snap = self.getattr(ino)?;
        if snap.is_dir {
            return Err(CacheError::IsDir(snap.id));
        }
        let (priority, classifier_skip) = self.classifier.classify_access(
            pid,
            &snap.parent_id,
            &snap.id,
            &snap.name,
            offset,
        );
        if (opener_skip_uncached || classifier_skip)
            && !self
                .sparse
                .is_range_ready_locally(&snap.id, snap.size, &snap.e_tag, offset, size)
        {
            return Err(CacheError::CloudOnly(snap.name));
        }

        self.sparse.set_display_name(&snap.id, &snap.name);
        self.sync_metrics
            .set_activity(format!("Membuka {}...", snap.name));
        let bytes = self
            .sparse
            .read_range(
                &snap.id,
                snap.size,
                &snap.e_tag,
                &snap.quick_xor_hash,
                snap.dirty,
                offset,
                size,
                priority,
            )
            .await?;

        if !snap.cached && !snap.dirty {
            if self
                .sparse
                .is_fully_resident(&snap.id, snap.size, &snap.e_tag)
            {
                self.memory.set_cached(&snap.id, true);
                self.invalidations.emit(InvalidationEvent::InvalInode {
                    ino: snap.ino,
                    offset: -1,
                    len: 0,
                });
            } else if !opener_skip_uncached
                && !classifier_skip
                && self.config.max_readahead_chunks > 0
                && snap.size <= 32 * 1024 * 1024
                && let Some(watchers) = self.sparse.schedule_full_file_background_prefetch(
                    &snap.id,
                    snap.size,
                    &snap.e_tag,
                    &snap.quick_xor_hash,
                )
            {
                let memory = Arc::clone(&self.memory);
                let sparse = Arc::clone(&self.sparse);
                let invalidations = self.invalidations.clone();
                let item_id = snap.id.clone();
                let e_tag = snap.e_tag.clone();
                let file_size = snap.size;
                let ino = snap.ino;
                tokio::spawn(async move {
                    for mut rx in watchers {
                        loop {
                            if rx.borrow().is_some() {
                                break;
                            }
                            if rx.changed().await.is_err() {
                                break;
                            }
                        }
                    }
                    if sparse.is_fully_resident(&item_id, file_size, &e_tag) {
                        memory.set_cached(&item_id, true);
                        invalidations.emit(InvalidationEvent::InvalInode {
                            ino,
                            offset: -1,
                            len: 0,
                        });
                    }
                });
            }
        }
        Ok(bytes)
    }

    pub async fn write_file(
        &self,
        ino: u64,
        offset: u64,
        data: &[u8],
    ) -> Result<u64, CacheError> {
        if self.is_offline() {
            return Err(CacheError::ReadOnly("filesystem is offline".into()));
        }
        let entry = self
            .memory
            .get_by_ino(ino)
            .ok_or_else(|| CacheError::NotFound(format!("ino {ino}")))?;
        let snap = entry.snapshot();
        if snap.is_dir {
            return Err(CacheError::IsDir(snap.id));
        }

        let new_size = self
            .sparse
            .write_range(
                &snap.id,
                snap.size,
                &snap.e_tag,
                &snap.quick_xor_hash,
                snap.dirty,
                offset,
                data,
            )
            .await?;

        let now = Utc::now().timestamp();
        let rec = {
            let mut attr = entry.attr.write();
            attr.size = new_size;
            attr.mtime = now;
            attr.dirty = true;
            InodeRecord {
                id: attr.id.clone(),
                parent_id: attr.parent_id.clone(),
                name: attr.name.clone(),
                size: attr.size,
                mtime: attr.mtime,
                ctime: attr.ctime,
                is_dir: false,
                mode: attr.mode,
                e_tag: attr.e_tag.clone(),
                c_tag: attr.c_tag.clone(),
                quick_xor_hash: attr.quick_xor_hash.clone(),
                dirty: true,
                pinned: attr.pinned,
                children_hydrated: false,
            }
        };
        entry.local_write_gen.fetch_add(1, Ordering::AcqRel);
        self.store.upsert_inode(&rec)?;
        Ok(data.len() as u64)
    }

    pub fn flush_file(&self, ino: u64) -> Result<(), CacheError> {
        if let Some(entry) = self.memory.get_by_ino(ino) {
            let snap = entry.snapshot();
            if snap.dirty && !snap.is_dir {
                let write_gen = entry.local_write_gen.load(Ordering::Acquire);
                self.uploader.enqueue(snap.id, write_gen);
            }
        }
        Ok(())
    }

    pub fn release_file(&self, ino: u64) {
        if let Some(entry) = self.memory.get_by_ino(ino) {
            let snap = entry.snapshot();
            if snap.dirty && !snap.is_dir {
                let write_gen = entry.local_write_gen.load(Ordering::Acquire);
                self.uploader.enqueue(snap.id.clone(), write_gen);
            }
            self.sparse.release_handle(&snap.id);
        }
    }

    pub async fn create_file(
        &self,
        parent_ino: u64,
        name: &str,
        mode: u32,
    ) -> Result<InodeAttrSnapshot, CacheError> {
        if self.is_offline() {
            return Err(CacheError::ReadOnly("filesystem is offline".into()));
        }
        if is_restricted_name(name) {
            return Err(CacheError::InvalidArgument(format!("restricted name: {name}")));
        }
        let parent = self.getattr(parent_ino)?;
        if !parent.is_dir {
            return Err(CacheError::NotDir(parent.id));
        }
        self.ensure_children_hydrated(&parent.id).await?;
        if let Some(idx) = self.memory.get_children(&parent.id)
            && idx.lookup_id(name).is_some()
        {
            return Err(CacheError::AlreadyExists(name.to_string()));
        }

        let seq = self.local_id_seq.fetch_add(1, Ordering::AcqRel);
        let local_id = format!("local-{}-{seq}", Utc::now().timestamp_nanos_opt().unwrap_or(0));
        let now = Utc::now().timestamp();
        let rec = InodeRecord {
            id: local_id.clone(),
            parent_id: parent.id.clone(),
            name: name.to_string(),
            size: 0,
            mtime: now,
            ctime: now,
            is_dir: false,
            mode: mode & 0o7777,
            e_tag: String::new(),
            c_tag: String::new(),
            quick_xor_hash: String::new(),
            dirty: true,
            pinned: false,
            children_hydrated: false,
        };
        let entry = self.memory.upsert_record(&rec, false);
        self.memory.insert_child_link(&parent.id, name, &local_id);
        self.store.upsert_inode(&rec)?;
        self.sparse.open_placeholder(&local_id, 0, "", "", true)?;
        let snap = entry.snapshot();
        self.memory.inc_lookup(snap.ino);
        Ok(snap)
    }

    pub async fn setattr(
        &self,
        ino: u64,
        new_size: Option<u64>,
        new_mtime: Option<i64>,
        new_mode: Option<u32>,
    ) -> Result<InodeAttrSnapshot, CacheError> {
        let entry = self
            .memory
            .get_by_ino(ino)
            .ok_or_else(|| CacheError::NotFound(format!("ino {ino}")))?;
        let snap = entry.snapshot();
        if let Some(sz) = new_size
            && !snap.is_dir
        {
            let bf = self.sparse.open_placeholder(
                &snap.id,
                snap.size,
                &snap.e_tag,
                &snap.quick_xor_hash,
                snap.dirty,
            )?;
            bf.file.set_len(sz)?;
            {
                let mut bm = bf.bitmap.lock();
                bm.file_size = sz;
                let total_chunks = if sz == 0 {
                    0
                } else {
                    sz.div_ceil(self.config.chunk_size_bytes)
                };
                bm.total_chunks = total_chunks;
                bm.bits.resize(total_chunks as usize, false);
                bm.verified = false;
            }
            self.sparse.release_handle(&snap.id);
        }

        let rec = {
            let mut attr = entry.attr.write();
            if let Some(sz) = new_size {
                attr.size = sz;
                attr.dirty = true;
            }
            if let Some(mt) = new_mtime {
                attr.mtime = mt;
            }
            if let Some(m) = new_mode {
                attr.mode = m;
            }
            InodeRecord {
                id: attr.id.clone(),
                parent_id: attr.parent_id.clone(),
                name: attr.name.clone(),
                size: attr.size,
                mtime: attr.mtime,
                ctime: attr.ctime,
                is_dir: attr.is_dir,
                mode: attr.mode,
                e_tag: attr.e_tag.clone(),
                c_tag: attr.c_tag.clone(),
                quick_xor_hash: attr.quick_xor_hash.clone(),
                dirty: attr.dirty,
                pinned: attr.pinned,
                children_hydrated: attr.children_hydrated,
            }
        };
        if new_size.is_some() {
            entry.local_write_gen.fetch_add(1, Ordering::AcqRel);
        }
        self.store.upsert_inode(&rec)?;
        Ok(entry.snapshot())
    }

    pub async fn mkdir(
        &self,
        parent_ino: u64,
        name: &str,
        mode: u32,
    ) -> Result<InodeAttrSnapshot, CacheError> {
        if self.is_offline() {
            return Err(CacheError::ReadOnly("filesystem is offline".into()));
        }
        if is_restricted_name(name) {
            return Err(CacheError::InvalidArgument(format!("restricted name: {name}")));
        }
        let parent = self.getattr(parent_ino)?;
        let created = self.graph.mkdir(&parent.id, name).await?;
        let mut rec = InodeMemoryStore::record_from_drive_item(&created, true);
        rec.mode = mode & 0o7777;
        let entry = self.memory.upsert_record(&rec, false);
        self.memory.insert_child_link(&parent.id, name, &rec.id);
        self.memory.set_children(&rec.id, &[]);
        self.store.upsert_inode(&rec)?;
        let snap = entry.snapshot();
        self.memory.inc_lookup(snap.ino);
        Ok(snap)
    }

    pub async fn unlink(&self, parent_ino: u64, name: &str) -> Result<(), CacheError> {
        if self.is_offline() {
            return Err(CacheError::ReadOnly("filesystem is offline".into()));
        }
        let parent = self.getattr(parent_ino)?;
        self.ensure_children_hydrated(&parent.id).await?;
        let idx = self
            .memory
            .get_children(&parent.id)
            .ok_or_else(|| CacheError::NotFound(name.to_string()))?;
        let child_id = idx
            .lookup_id(name)
            .ok_or_else(|| CacheError::NotFound(name.to_string()))?
            .to_string();

        if !child_id.starts_with("local-") {
            self.graph.delete_item(&child_id).await?;
        }
        self.uploader.cancel_upload(&child_id).await;
        let _ = self.sparse.remove_backing_file(&child_id);
        self.memory.mark_deleted(&child_id);
        self.store.delete_inode_cascade(&child_id, Some(&parent.id))?;
        Ok(())
    }

    pub async fn rmdir(&self, parent_ino: u64, name: &str) -> Result<(), CacheError> {
        if self.is_offline() {
            return Err(CacheError::ReadOnly("filesystem is offline".into()));
        }
        let parent = self.getattr(parent_ino)?;
        self.ensure_children_hydrated(&parent.id).await?;
        let idx = self
            .memory
            .get_children(&parent.id)
            .ok_or_else(|| CacheError::NotFound(name.to_string()))?;
        let child_id = idx
            .lookup_id(name)
            .ok_or_else(|| CacheError::NotFound(name.to_string()))?
            .to_string();
        self.ensure_children_hydrated(&child_id).await?;
        if let Some(children) = self.memory.get_children(&child_id)
            && !children.is_empty()
        {
            return Err(CacheError::NotEmpty(name.to_string()));
        }
        self.unlink(parent_ino, name).await
    }

    /// Non-blocking `rename()`: updates RAM + `redb` immediately and defers remote `PATCH`
    /// if the file still holds a `local-*` ID with an in-flight upload.
    pub async fn rename(
        &self,
        parent_ino: u64,
        name: &str,
        new_parent_ino: u64,
        new_name: &str,
    ) -> Result<(), CacheError> {
        if self.is_offline() {
            return Err(CacheError::ReadOnly("filesystem is offline".into()));
        }
        if is_restricted_name(new_name) {
            return Err(CacheError::InvalidArgument(format!("restricted name: {new_name}")));
        }
        let old_parent = self.getattr(parent_ino)?;
        let new_parent = self.getattr(new_parent_ino)?;
        self.ensure_children_hydrated(&old_parent.id).await?;
        self.ensure_children_hydrated(&new_parent.id).await?;

        let idx = self
            .memory
            .get_children(&old_parent.id)
            .ok_or_else(|| CacheError::NotFound(name.to_string()))?;
        let item_id = idx
            .lookup_id(name)
            .ok_or_else(|| CacheError::NotFound(name.to_string()))?
            .to_string();

        // Replace existing target at destination if present.
        if let Some(dst_idx) = self.memory.get_children(&new_parent.id)
            && let Some(dst_id) = dst_idx.lookup_id(new_name)
            && dst_id != item_id
        {
            let dst_id_owned = dst_id.to_string();
            if !dst_id_owned.starts_with("local-") {
                let _ = self.graph.delete_item(&dst_id_owned).await;
            }
            self.uploader.cancel_upload(&dst_id_owned).await;
            let _ = self.sparse.remove_backing_file(&dst_id_owned);
            self.memory.mark_deleted(&dst_id_owned);
            self.store
                .delete_inode_cascade(&dst_id_owned, Some(&new_parent.id))?;
        }

        self.memory.remove_child_link(&old_parent.id, &item_id);
        self.memory
            .insert_child_link(&new_parent.id, new_name, &item_id);
        if let Some(entry) = self.memory.get_by_id(&item_id) {
            let mut attr = entry.attr.write();
            attr.parent_id = new_parent.id.clone();
            attr.name = new_name.to_string();
        }
        self.store
            .move_inode(&item_id, &old_parent.id, &new_parent.id, new_name)?;

        if item_id.starts_with("local-") {
            if let Ok(Some(mut sess)) = self.store.get_upload_session(&item_id) {
                sess.pending_remote_rename = Some((new_parent.id.clone(), new_name.to_string()));
                let _ = self.store.put_upload_session(&sess);
            }
            return Ok(());
        }

        self.graph
            .rename_move(&item_id, Some(&new_parent.id), Some(new_name))
            .await?;
        Ok(())
    }

    pub fn forget(&self, ino: u64, nlookup: u64) {
        self.memory.forget(ino, nlookup);
    }

    /// Returns the local vs cloud state string (`dir`, `dirty`, `downloading`, `cached`, `cloud`).
    pub fn item_visual_state(&self, ino: u64) -> Result<&'static str, CacheError> {
        let snap = self.getattr(ino)?;
        if snap.is_dir {
            return Ok("dir");
        }
        if snap.dirty {
            return Ok("dirty");
        }
        if self.sparse.is_downloading(&snap.id) {
            return Ok("downloading");
        }
        if snap.cached || self.sparse.is_fully_resident(&snap.id, snap.size, &snap.e_tag) {
            return Ok("cached");
        }
        Ok("cloud")
    }

    /// Pins a file or toggles its offline pin flag, hydrating all missing chunks on-demand.
    pub async fn set_pinned(&self, ino: u64, pinned: bool) -> Result<(), CacheError> {
        let entry = self
            .memory
            .get_by_ino(ino)
            .ok_or_else(|| CacheError::NotFound(format!("ino {ino}")))?;
        let rec = {
            let mut attr = entry.attr.write();
            if attr.deleted {
                return Err(CacheError::NotFound(format!("ino {ino} deleted")));
            }
            attr.pinned = pinned;
            InodeRecord {
                id: attr.id.clone(),
                parent_id: attr.parent_id.clone(),
                name: attr.name.clone(),
                size: attr.size,
                mtime: attr.mtime,
                ctime: attr.ctime,
                is_dir: attr.is_dir,
                mode: attr.mode,
                e_tag: attr.e_tag.clone(),
                c_tag: attr.c_tag.clone(),
                quick_xor_hash: attr.quick_xor_hash.clone(),
                dirty: attr.dirty,
                pinned: attr.pinned,
                children_hydrated: attr.children_hydrated,
            }
        };
        self.store.upsert_inode(&rec)?;
        if pinned && !rec.is_dir {
            self.sync_metrics
                .set_activity(format!("Mengunduh {} (Offline)...", rec.name));
            self.sparse
                .ensure_fully_hydrated(
                    &rec.id,
                    rec.size,
                    &rec.e_tag,
                    &rec.quick_xor_hash,
                )
                .await?;
            self.sparse.set_display_name(&rec.id, &rec.name);
            self.memory.set_cached(&rec.id, true);
            self.invalidations.emit(InvalidationEvent::InvalInode {
                ino,
                offset: -1,
                len: 0,
            });
        }
        Ok(())
    }

    /// Dehydrates a clean file back to cloud-only placeholder (`0` blocks on disk).
    pub fn dehydrate_item(&self, ino: u64) -> Result<(), CacheError> {
        let entry = self
            .memory
            .get_by_ino(ino)
            .ok_or_else(|| CacheError::NotFound(format!("ino {ino}")))?;
        let snap = entry.snapshot();
        if snap.is_dir {
            return Err(CacheError::IsDir(snap.id));
        }
        if snap.dirty {
            return Err(CacheError::InvalidArgument(
                "file sedang memiliki perubahan lokal yang belum diunggah".into(),
            ));
        }
        let rec = {
            let mut attr = entry.attr.write();
            attr.pinned = false;
            attr.cached = false;
            InodeRecord {
                id: attr.id.clone(),
                parent_id: attr.parent_id.clone(),
                name: attr.name.clone(),
                size: attr.size,
                mtime: attr.mtime,
                ctime: attr.ctime,
                is_dir: attr.is_dir,
                mode: attr.mode,
                e_tag: attr.e_tag.clone(),
                c_tag: attr.c_tag.clone(),
                quick_xor_hash: attr.quick_xor_hash.clone(),
                dirty: attr.dirty,
                pinned: false,
                children_hydrated: attr.children_hydrated,
            }
        };
        self.store.upsert_inode(&rec)?;
        self.sparse.dehydrate_file(&snap.id)?;
        self.invalidations.emit(InvalidationEvent::InvalInode {
            ino,
            offset: -1,
            len: 0,
        });
        Ok(())
    }
}

pub fn is_restricted_name(name: &str) -> bool {
    RESTRICTED_NAMES.iter().any(|r| r.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn singleflight_cold_directory_and_cached_statfs() {
        let dir = tempdir().unwrap();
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
                    "id": "dir-cold",
                    "name": "Projects",
                    "folder": { "childCount": 2 },
                    "parentReference": { "id": "root-1" }
                }]
            })))
            .mount(&srv)
            .await;

        Mock::given(method("GET"))
            .and(path("/me/drive/items/dir-cold/children"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "value": [{
                    "id": "f-1",
                    "name": "README.md",
                    "size": 128,
                    "parentReference": { "id": "dir-cold" },
                    "file": {}
                }]
            })))
            .expect(1)
            .mount(&srv)
            .await;

        Mock::given(method("GET"))
            .and(path("/me/drive"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "drive-1",
                "driveType": "personal",
                "quota": { "total": 1000000, "remaining": 500000, "used": 500000 }
            })))
            .expect(1)
            .mount(&srv)
            .await;

        let graph = GraphClient::new(None, srv.uri()).unwrap();
        let engine = CacheEngine::open(CacheConfig::for_dir(dir.path().to_path_buf()), graph).unwrap();
        engine.initialize().await.unwrap();

        let dir_snap = engine.lookup(ROOT_INO, "projects").await.unwrap();
        let mut tasks = Vec::new();
        for _ in 0..25 {
            let eng = Arc::clone(&engine);
            tasks.push(tokio::spawn(async move {
                eng.readdir(dir_snap.ino).await.unwrap()
            }));
        }
        for t in tasks {
            let list = t.await.unwrap();
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].name, "README.md");
        }

        // StatFs hits Graph once then serves cached quota with zero network calls.
        let q1 = engine.statfs().await.unwrap();
        let q2 = engine.statfs().await.unwrap();
        assert_eq!(q1.total, 1_000_000);
        assert_eq!(q2.remaining, 500_000);
    }

    #[tokio::test]
    async fn reopen_preserves_cached_file_without_redownload_and_toggles_pin_dehydrate() {
        let dir = tempdir().unwrap();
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
                    "id": "file-persist",
                    "name": "Surat.docx",
                    "size": 12,
                    "eTag": "etag-s1",
                    "parentReference": { "id": "root-1" },
                    "file": {}
                }]
            })))
            .mount(&srv)
            .await;

        Mock::given(method("GET"))
            .and(path("/me/drive/items/file-persist/content"))
            .respond_with(ResponseTemplate::new(206).set_body_bytes(b"HelloDocx123".as_slice()))
            .expect(1)
            .mount(&srv)
            .await;

        {
            let graph = GraphClient::new(None, srv.uri()).unwrap();
            let engine = CacheEngine::open(CacheConfig::for_dir(dir.path().to_path_buf()), graph).unwrap();
            engine.initialize().await.unwrap();

            let snap = engine.lookup(ROOT_INO, "Surat.docx").await.unwrap();
            assert_eq!(engine.item_visual_state(snap.ino).unwrap(), "cloud");

            let data = engine.read_file(snap.ino, 0, 0, 12).await.unwrap();
            assert_eq!(data, b"HelloDocx123");
            assert_eq!(engine.item_visual_state(snap.ino).unwrap(), "cached");
        }
        // Allow background range-download task unwinding to drop `redb` handle.
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Simulate daemon restart / laptop reboot against a new server with 0 content mocks.
        let srv_offline = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/me/drive/items/file-persist/content"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&srv_offline)
            .await;

        let graph2 = GraphClient::new(None, srv_offline.uri()).unwrap();
        let engine2 = CacheEngine::open(CacheConfig::for_dir(dir.path().to_path_buf()), graph2).unwrap();
        engine2.initialize().await.unwrap();

        let snap2 = engine2.lookup(ROOT_INO, "Surat.docx").await.unwrap();
        assert!(snap2.cached, "cached flag must survive restart");
        assert_eq!(engine2.item_visual_state(snap2.ino).unwrap(), "cached");
        let cached_data = engine2.read_file(snap2.ino, 0, 0, 12).await.unwrap();
        assert_eq!(cached_data, b"HelloDocx123");

        engine2.dehydrate_item(snap2.ino).unwrap();
        assert_eq!(engine2.item_visual_state(snap2.ino).unwrap(), "cloud");
        assert!(!engine2.getattr(snap2.ino).unwrap().cached);
    }
}
