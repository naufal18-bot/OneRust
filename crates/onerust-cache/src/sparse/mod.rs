pub mod bitmap;
pub mod evictor;

use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use dashmap::DashMap;
use futures::StreamExt;
use onerust_graph::{GraphClient, QuickXorPartial};
use parking_lot::{Mutex, RwLock};
use rustix::fs::{FallocateFlags, fallocate};

use crate::config::CacheConfig;
use crate::error::CacheError;
use crate::scheduler::{DownloadPriority, DownloadScheduler};
use crate::sparse::bitmap::{ChunkBitmapState, ChunkWatchRx};
use crate::status::{SyncEventKind, SyncMetrics};
use crate::store::MetadataStore;

#[derive(Debug, Default)]
struct SeqTracker {
    last_read_end: u64,
    streak: u32,
}

/// Active sparse backing file handle shared across concurrent readers/writers.
pub struct BackingFile {
    pub item_id: String,
    pub path: PathBuf,
    pub file: File,
    pub bitmap: Mutex<ChunkBitmapState>,
    seq: Mutex<SeqTracker>,
    pub open_handles: AtomicUsize,
    pub expected_qxh: Mutex<String>,
    pub display_name: Mutex<String>,
}

/// Sparse byte-range hydration engine with coalesced HTTP Range streaming,
/// predictive read-ahead, incremental QuickXorHash verification, and hole punching.
pub struct SparseEngine {
    config: CacheConfig,
    store: Arc<dyn MetadataStore>,
    graph: GraphClient,
    scheduler: Arc<DownloadScheduler>,
    files: DashMap<String, Arc<BackingFile>>,
    display_names: DashMap<String, String>,
    supports_punch_hole: AtomicBool,
    sync_metrics: RwLock<Option<Arc<SyncMetrics>>>,
}

impl SparseEngine {
    pub fn new(
        config: CacheConfig,
        store: Arc<dyn MetadataStore>,
        graph: GraphClient,
        scheduler: Arc<DownloadScheduler>,
    ) -> Result<Arc<Self>, CacheError> {
        std::fs::create_dir_all(config.content_dir())?;
        let punch_supported = probe_punch_hole(&config.mount_cache_dir);
        Ok(Arc::new(Self {
            config,
            store,
            graph,
            scheduler,
            files: DashMap::new(),
            display_names: DashMap::new(),
            supports_punch_hole: AtomicBool::new(punch_supported),
            sync_metrics: RwLock::new(None),
        }))
    }

    pub fn attach_metrics(&self, metrics: Arc<SyncMetrics>) {
        *self.sync_metrics.write() = Some(metrics);
    }

    pub fn set_display_name(&self, item_id: &str, name: &str) {
        self.display_names
            .insert(item_id.to_string(), name.to_string());
        if let Some(entry) = self.files.get(item_id) {
            *entry.value().display_name.lock() = name.to_string();
        }
    }

    pub fn supports_punch_hole(&self) -> bool {
        self.supports_punch_hole.load(Ordering::Acquire)
    }

    pub fn content_path(&self, item_id: &str) -> PathBuf {
        self.config.content_dir().join(item_id)
    }

    /// Reads a small cached file from local storage only if completely resident.
    /// Never issues network requests or traverses FUSE mounts.
    pub fn read_cached_resident(
        &self,
        item_id: &str,
        file_size: u64,
        e_tag: &str,
        max_bytes: usize,
    ) -> Option<Vec<u8>> {
        if file_size == 0 || file_size as usize > max_bytes {
            return None;
        }
        if let Some(entry) = self.files.get(item_id) {
            let bf = Arc::clone(entry.value());
            if !bf.bitmap.lock().all_ready() {
                return None;
            }
            let mut buf = vec![0u8; file_size as usize];
            bf.file.read_exact_at(&mut buf, 0).ok()?;
            return Some(buf);
        }
        let rec = self.store.get_chunk_bitmap(item_id, e_tag).ok()??;
        let bm = ChunkBitmapState::from_record(
            e_tag.to_string(),
            file_size,
            self.config.chunk_size_bytes,
            rec,
        );
        if !bm.all_ready() {
            return None;
        }
        let file = File::open(self.content_path(item_id)).ok()?;
        let mut buf = vec![0u8; file_size as usize];
        file.read_exact_at(&mut buf, 0).ok()?;
        Some(buf)
    }

    pub fn has_local_backing(&self, item_id: &str) -> bool {
        self.files.contains_key(item_id) || self.content_path(item_id).exists()
    }

    pub fn is_downloading(&self, item_id: &str) -> bool {
        self.files
            .get(item_id)
            .is_some_and(|bf| !bf.bitmap.lock().inflight.is_empty())
    }

    /// Returns `true` when every chunk covering `[offset..offset+size)` is already hydrated on disk.
    pub fn is_range_ready_locally(
        &self,
        item_id: &str,
        file_size: u64,
        e_tag: &str,
        offset: u64,
        size: u32,
    ) -> bool {
        if offset >= file_size || size == 0 {
            return true;
        }
        let end_exclusive = offset.saturating_add(size as u64).min(file_size);
        let chunk_sz = self.config.chunk_size_bytes;
        let first_chunk = offset / chunk_sz;
        let last_chunk = (end_exclusive - 1) / chunk_sz;

        if let Some(entry) = self.files.get(item_id) {
            let bm = entry.value().bitmap.lock();
            return (first_chunk..=last_chunk).all(|c| bm.is_ready(c));
        }
        if !self.content_path(item_id).exists() {
            return false;
        }
        let Ok(Some(rec)) = self.store.get_chunk_bitmap(item_id, e_tag) else {
            return false;
        };
        let bm = ChunkBitmapState::from_record(
            e_tag.to_string(),
            file_size,
            chunk_sz,
            rec,
        );
        (first_chunk..=last_chunk).all(|c| bm.is_ready(c))
    }

    /// Returns `true` when all chunks of the file are present locally on disk.
    pub fn is_fully_resident(&self, item_id: &str, file_size: u64, e_tag: &str) -> bool {
        if file_size == 0 {
            return true;
        }
        if let Some(entry) = self.files.get(item_id) {
            return entry.value().bitmap.lock().all_ready();
        }
        if !self.content_path(item_id).exists() {
            return false;
        }
        let Ok(Some(rec)) = self.store.get_chunk_bitmap(item_id, e_tag) else {
            return false;
        };
        let bm = ChunkBitmapState::from_record(
            e_tag.to_string(),
            file_size,
            self.config.chunk_size_bytes,
            rec,
        );
        bm.all_ready()
    }

    /// Opens or prepares a sparse placeholder backing file in `< 1 ms` with zero network I/O
    /// and increments `open_handles`.
    pub fn open_placeholder(
        &self,
        item_id: &str,
        file_size: u64,
        e_tag: &str,
        expected_qxh: &str,
        is_dirty: bool,
    ) -> Result<Arc<BackingFile>, CacheError> {
        self.open_backing_internal(item_id, file_size, e_tag, expected_qxh, is_dirty, true)
    }

    /// Ensures a backing file handle is ready in memory without altering `open_handles`.
    fn ensure_backing_file(
        &self,
        item_id: &str,
        file_size: u64,
        e_tag: &str,
        expected_qxh: &str,
        is_dirty: bool,
    ) -> Result<Arc<BackingFile>, CacheError> {
        self.open_backing_internal(item_id, file_size, e_tag, expected_qxh, is_dirty, false)
    }

    fn open_backing_internal(
        &self,
        item_id: &str,
        file_size: u64,
        e_tag: &str,
        expected_qxh: &str,
        is_dirty: bool,
        count_open_handle: bool,
    ) -> Result<Arc<BackingFile>, CacheError> {
        if let Some(existing) = self.files.get(item_id) {
            let bf = Arc::clone(existing.value());
            if count_open_handle {
                bf.open_handles.fetch_add(1, Ordering::AcqRel);
            }
            *bf.expected_qxh.lock() = expected_qxh.to_string();
            {
                let mut bm = bf.bitmap.lock();
                if !is_dirty && (bm.e_tag != e_tag || bm.file_size != file_size) {
                    bm.reset(e_tag.to_string(), file_size);
                    drop(bm);
                    bf.file.set_len(0)?;
                    bf.file.set_len(file_size)?;
                }
            }
            return Ok(bf);
        }

        let path = self.content_path(item_id);
        let existed_on_disk = path.exists();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;

        let mut bitmap_state = if existed_on_disk
            && let Some(rec) = self.store.get_chunk_bitmap(item_id, e_tag)?
        {
            ChunkBitmapState::from_record(
                e_tag.to_string(),
                file_size,
                self.config.chunk_size_bytes,
                rec,
            )
        } else {
            // Version changed or fresh file; truncate cleanly if not dirty.
            if !is_dirty {
                file.set_len(0)?;
            }
            ChunkBitmapState::new(e_tag.to_string(), file_size, self.config.chunk_size_bytes)
        };

        let disk_len = file.metadata()?.len();
        if disk_len != file_size && !is_dirty {
            file.set_len(file_size)?;
        }
        if is_dirty {
            if item_id.starts_with("local-") {
                for idx in 0..bitmap_state.total_chunks {
                    bitmap_state.bits.set(idx as usize, true);
                }
            }
            bitmap_state.verified = false;
        }

        let initial_label = self
            .display_names
            .get(item_id)
            .map(|r| r.value().clone())
            .unwrap_or_else(|| item_id.to_string());
        let bf = Arc::new(BackingFile {
            item_id: item_id.to_string(),
            path,
            file,
            bitmap: Mutex::new(bitmap_state),
            seq: Mutex::new(SeqTracker::default()),
            open_handles: AtomicUsize::new(usize::from(count_open_handle)),
            expected_qxh: Mutex::new(expected_qxh.to_string()),
            display_name: Mutex::new(initial_label),
        });

        let entry = self.files.entry(item_id.to_string()).or_insert_with(|| Arc::clone(&bf));
        Ok(Arc::clone(entry.value()))
    }

    /// Decrements open handle count and persists any pending dirty bitmap updates.
    pub fn release_handle(&self, item_id: &str) {
        if let Some(entry) = self.files.get(item_id) {
            let bf = Arc::clone(entry.value());
            let prev = bf
                .open_handles
                .try_update(Ordering::AcqRel, Ordering::Acquire, |v| Some(v.saturating_sub(1)))
                .unwrap_or(0);
            if prev <= 1 {
                let (e_tag, rec, resident, should_flush) = {
                    let mut bm = bf.bitmap.lock();
                    let dirty = bm.dirty_updates > 0;
                    if dirty {
                        bm.dirty_updates = 0;
                    }
                    (bm.e_tag.clone(), bm.to_record(), bm.resident_bytes(), dirty)
                };
                if should_flush {
                    let _ = self.store.put_chunk_bitmap(item_id, &e_tag, &rec);
                    let _ = self.store.touch_lru(item_id, now_secs(), resident);
                }
            }
        }
    }

    /// Invalidates local version on remote change, punching holes if supported.
    pub fn invalidate_remote_change(&self, item_id: &str, new_e_tag: &str, new_size: u64) -> Result<(), CacheError> {
        if let Some(entry) = self.files.get(item_id) {
            let bf = Arc::clone(entry.value());
            {
                let mut bm = bf.bitmap.lock();
                bm.reset(new_e_tag.to_string(), new_size);
            }
            if new_size > 0 && self.supports_punch_hole() {
                let _ = fallocate(
                    &bf.file,
                    FallocateFlags::PUNCH_HOLE | FallocateFlags::KEEP_SIZE,
                    0,
                    bf.file.metadata()?.len().max(new_size),
                );
            }
            bf.file.set_len(new_size)?;
        }
        self.store.delete_chunk_bitmaps(item_id)?;
        self.store.remove_lru(item_id)?;
        Ok(())
    }

    /// Swaps backing file path and in-memory key when a `local-*` ID receives its remote ID.
    pub fn swap_item_id(&self, old_id: &str, new_id: &str) -> Result<(), CacheError> {
        if old_id == new_id {
            return Ok(());
        }
        let old_path = self.content_path(old_id);
        let new_path = self.content_path(new_id);
        if old_path.exists() {
            std::fs::rename(&old_path, &new_path)?;
        }
        if let Some((_, bf)) = self.files.remove(old_id) {
            let reopened = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&new_path)?;
            let new_bf = Arc::new(BackingFile {
                item_id: new_id.to_string(),
                path: new_path,
                file: reopened,
                bitmap: Mutex::new({
                    let bm = bf.bitmap.lock();
                    let mut cloned = ChunkBitmapState::new(bm.e_tag.clone(), bm.file_size, bm.chunk_size);
                    cloned.bits = bm.bits.clone();
                    cloned.verified = bm.verified;
                    cloned.partial_qxh = bm.partial_qxh;
                    cloned
                }),
                seq: Mutex::new(SeqTracker::default()),
                open_handles: AtomicUsize::new(bf.open_handles.load(Ordering::Acquire)),
                expected_qxh: Mutex::new(bf.expected_qxh.lock().clone()),
                display_name: Mutex::new(bf.display_name.lock().clone()),
            });
            self.files.insert(new_id.to_string(), new_bf);
        }
        Ok(())
    }

    /// Removes backing content file and metadata bitmaps on deletion.
    pub fn remove_backing_file(&self, item_id: &str) -> Result<(), CacheError> {
        self.files.remove(item_id);
        let path = self.content_path(item_id);
        if path.exists() {
            let _ = std::fs::remove_file(path);
        }
        self.store.delete_chunk_bitmaps(item_id)?;
        self.store.remove_lru(item_id)?;
        Ok(())
    }

    /// Dehydrates a clean file by punching holes (`FALLOC_FL_PUNCH_HOLE`) or unlinking on fallback.
    pub fn dehydrate_file(&self, item_id: &str) -> Result<u64, CacheError> {
        if let Some(entry) = self.files.get(item_id)
            && entry.value().open_handles.load(Ordering::Acquire) > 0
        {
            return Ok(0);
        }
        let path = self.content_path(item_id);
        if !path.exists() {
            self.store.remove_lru(item_id)?;
            self.store.delete_chunk_bitmaps(item_id)?;
            return Ok(0);
        }

        let len = std::fs::metadata(&path)?.len();
        if self.supports_punch_hole() && len > 0 {
            let file = OpenOptions::new().read(true).write(true).open(&path)?;
            if fallocate(
                &file,
                FallocateFlags::PUNCH_HOLE | FallocateFlags::KEEP_SIZE,
                0,
                len,
            )
            .is_err()
            {
                drop(file);
                std::fs::remove_file(&path)?;
            }
        } else {
            std::fs::remove_file(&path)?;
        }

        if let Some(entry) = self.files.get(item_id) {
            let mut bm = entry.value().bitmap.lock();
            let e_tag = bm.e_tag.clone();
            let sz = bm.file_size;
            bm.reset(e_tag, sz);
        }
        self.store.delete_chunk_bitmaps(item_id)?;
        self.store.remove_lru(item_id)?;
        Ok(len)
    }

    /// Reads `[offset..offset+size)` with on-demand chunk hydration and sequential read-ahead.
    pub async fn read_range(
        self: &Arc<Self>,
        item_id: &str,
        file_size: u64,
        e_tag: &str,
        expected_qxh: &str,
        is_dirty: bool,
        offset: u64,
        size: u32,
        priority: DownloadPriority,
    ) -> Result<Vec<u8>, CacheError> {
        if offset >= file_size || size == 0 {
            return Ok(Vec::new());
        }
        let end_exclusive = offset.saturating_add(size as u64).min(file_size);
        let read_len = (end_exclusive - offset) as usize;

        let bf = self.ensure_backing_file(item_id, file_size, e_tag, expected_qxh, is_dirty)?;

        let chunk_sz = self.config.chunk_size_bytes;
        let first_chunk = offset / chunk_sz;
        let last_chunk = (end_exclusive - 1) / chunk_sz;

        self.ensure_chunks_hydrated(&bf, first_chunk, last_chunk, priority)
            .await?;

        // Trigger predictive read-ahead if sequential reading is detected.
        let ahead_window = {
            let mut seq = bf.seq.lock();
            let window = if seq.last_read_end == offset && offset > 0 {
                seq.streak = seq.streak.saturating_add(1).min(4);
                (2usize << (seq.streak - 1)).min(self.config.max_readahead_chunks) as u64
            } else {
                seq.streak = 0;
                if offset == 0 { 1 } else { 0 }
            };
            seq.last_read_end = end_exclusive;
            window
        };

        if ahead_window > 0 {
            let total_chunks = bf.bitmap.lock().total_chunks;
            let ahead_start = last_chunk + 1;
            if ahead_start < total_chunks {
                let ahead_end = (ahead_start + ahead_window - 1).min(total_chunks - 1);
                self.schedule_missing_span(&bf, ahead_start, ahead_end, DownloadPriority::P1Prefetch);
            }
        }

        let mut buf = vec![0u8; read_len];
        bf.file.read_exact_at(&mut buf, offset)?;
        Ok(buf)
    }

    /// Writes `data` at `offset`, enforcing the **partial-write hydration invariant**:
    /// any chunk overlapping `[offset, offset + data.len())` that is not already `Ready`
    /// is hydrated before `pwrite` so untouched holes inside the chunk are not zero-corrupted.
    pub async fn write_range(
        self: &Arc<Self>,
        item_id: &str,
        current_size: u64,
        e_tag: &str,
        expected_qxh: &str,
        is_dirty: bool,
        offset: u64,
        data: &[u8],
    ) -> Result<u64, CacheError> {
        let bf = self.ensure_backing_file(item_id, current_size, e_tag, expected_qxh, is_dirty)?;

        if data.is_empty() {
            return Ok(current_size.max(offset));
        }

        let write_end = offset + data.len() as u64;
        let chunk_sz = self.config.chunk_size_bytes;

        // Hydrate any missing overlapping chunks that overlap existing remote content.
        if current_size > 0 && offset < current_size && !item_id.starts_with("local-") {
            let overlap_end = write_end.min(current_size);
            let first_chunk = offset / chunk_sz;
            let last_chunk = (overlap_end - 1) / chunk_sz;
            self.ensure_chunks_hydrated(&bf, first_chunk, last_chunk, DownloadPriority::P0Interactive)
                .await?;
        }

        bf.file.write_all_at(data, offset)?;
        let new_size = current_size.max(write_end);
        {
            let mut bm = bf.bitmap.lock();
            bm.file_size = new_size;
            let total_chunks = if new_size == 0 {
                0
            } else {
                new_size.div_ceil(chunk_sz)
            };
            bm.total_chunks = total_chunks;
            bm.bits.resize(total_chunks as usize, false);
            let first_chunk = offset / chunk_sz;
            let last_chunk = (write_end - 1) / chunk_sz;
            for c in first_chunk..=last_chunk {
                if (c as usize) < bm.bits.len() {
                    bm.bits.set(c as usize, true);
                }
            }
            bm.verified = false;
        }
        Ok(new_size)
    }

    /// Ensures all chunks of a file are hydrated (e.g., before uploading a partially written remote file).
    pub async fn ensure_fully_hydrated(
        self: &Arc<Self>,
        item_id: &str,
        file_size: u64,
        e_tag: &str,
        expected_qxh: &str,
    ) -> Result<(), CacheError> {
        if file_size == 0 || item_id.starts_with("local-") {
            return Ok(());
        }
        let bf = self.ensure_backing_file(item_id, file_size, e_tag, expected_qxh, false)?;
        let total_chunks = bf.bitmap.lock().total_chunks;
        if total_chunks > 0 {
            self.ensure_chunks_hydrated(&bf, 0, total_chunks - 1, DownloadPriority::P0Interactive)
                .await?;
        }
        Ok(())
    }

    /// Schedules all missing chunks for background completion at `P1Prefetch` priority
    /// without blocking the interactive caller. Returns `None` if already fully resident.
    pub fn schedule_full_file_background_prefetch(
        self: &Arc<Self>,
        item_id: &str,
        file_size: u64,
        e_tag: &str,
        expected_qxh: &str,
    ) -> Option<Vec<tokio::sync::watch::Receiver<Option<Result<(), String>>>>> {
        if file_size == 0 || item_id.starts_with("local-") || self.is_fully_resident(item_id, file_size, e_tag) {
            return None;
        }
        let bf = self
            .ensure_backing_file(item_id, file_size, e_tag, expected_qxh, false)
            .ok()?;
        let total_chunks = bf.bitmap.lock().total_chunks;
        if total_chunks == 0 {
            return None;
        }
        let watchers = self.schedule_missing_span(&bf, 0, total_chunks - 1, DownloadPriority::P1Prefetch);
        if watchers.is_empty() {
            None
        } else {
            Some(watchers)
        }
    }

    async fn ensure_chunks_hydrated(
        self: &Arc<Self>,
        bf: &Arc<BackingFile>,
        first_chunk: u64,
        last_chunk: u64,
        priority: DownloadPriority,
    ) -> Result<(), CacheError> {
        let watchers = self.schedule_missing_span(bf, first_chunk, last_chunk, priority);
        for mut rx in watchers {
            loop {
                if let Some(res) = rx.borrow().clone() {
                    res.map_err(CacheError::io_or_msg)?;
                    break;
                }
                if rx.changed().await.is_err() {
                    return Err(CacheError::Canceled);
                }
            }
        }
        Ok(())
    }

    fn schedule_missing_span(
        self: &Arc<Self>,
        bf: &Arc<BackingFile>,
        first_chunk: u64,
        last_chunk: u64,
        priority: DownloadPriority,
    ) -> Vec<ChunkWatchRx> {
        let mut watchers = Vec::new();
        let mut pending_spans: Vec<(u64, u64)> = Vec::new();

        {
            let mut bm = bf.bitmap.lock();
            let max_chunks_per_req =
                (self.config.max_coalesce_bytes / self.config.chunk_size_bytes).max(1);
            let mut span_start: Option<u64> = None;

            for c in first_chunk..=last_chunk {
                if bm.is_ready(c) {
                    if let Some(s) = span_start.take() {
                        pending_spans.push((s, c - 1));
                    }
                    continue;
                }

                let (is_leader, rx) = bm.acquire_inflight(c);
                watchers.push(rx);

                if is_leader {
                    match span_start {
                        Some(s) if (c - s + 1) > max_chunks_per_req => {
                            pending_spans.push((s, c - 1));
                            span_start = Some(c);
                        }
                        None => span_start = Some(c),
                        _ => {}
                    }
                } else if let Some(s) = span_start.take() {
                    pending_spans.push((s, c - 1));
                }
            }
            if let Some(s) = span_start {
                pending_spans.push((s, last_chunk));
            }
        }

        for (start_c, end_c) in pending_spans {
            let engine = Arc::clone(self);
            let bf_c = Arc::clone(bf);
            let sched = Arc::clone(&self.scheduler);
            tokio::spawn(async move {
                sched
                    .enqueue(priority, async move {
                        engine.execute_range_download(bf_c, start_c, end_c).await;
                    })
                    .await;
            });
        }

        watchers
    }

    async fn execute_range_download(
        self: Arc<Self>,
        bf: Arc<BackingFile>,
        start_chunk: u64,
        end_chunk: u64,
    ) {
        let label = bf.display_name.lock().clone();
        let _dl_guard = self
            .sync_metrics
            .read()
            .as_ref()
            .map(|m| m.begin_download(format!("Mengunduh {label}...")));
        let (start_byte, end_byte, file_size, chunk_sz, expected_e_tag) = {
            let bm = bf.bitmap.lock();
            let (s, _) = bm.chunk_bounds(start_chunk);
            let (_, e) = bm.chunk_bounds(end_chunk);
            (s, e, bm.file_size, bm.chunk_size, bm.e_tag.clone())
        };

        let fail_all = |err_msg: String| {
            let mut bm = bf.bitmap.lock();
            for c in start_chunk..=end_chunk {
                bm.mark_failed(c, err_msg.clone());
            }
        };

        let stream_res = self
            .graph
            .download_range(&bf.item_id, start_byte, end_byte)
            .await;

        let mut stream = match stream_res {
            Ok(s) => s,
            Err(e) => {
                fail_all(e.to_string());
                return;
            }
        };

        let mut current_chunk = start_chunk;
        let mut chunk_buf = Vec::with_capacity(chunk_sz as usize);

        while let Some(item) = stream.next().await {
            let bytes = match item {
                Ok(b) => b,
                Err(e) => {
                    fail_all(e.to_string());
                    return;
                }
            };

            let mut slice = &bytes[..];
            while !slice.is_empty() && current_chunk <= end_chunk {
                let (c_start, c_end) = {
                    let bm = bf.bitmap.lock();
                    bm.chunk_bounds(current_chunk)
                };
                let target_len = (c_end - c_start + 1) as usize;
                let need = target_len.saturating_sub(chunk_buf.len());
                let take = need.min(slice.len());
                chunk_buf.extend_from_slice(&slice[..take]);
                slice = &slice[take..];

                if chunk_buf.len() == target_len {
                    if let Err(e) = bf.file.write_all_at(&chunk_buf, c_start) {
                        fail_all(e.to_string());
                        return;
                    }
                    let mut partial = QuickXorPartial::new_at_offset(c_start);
                    partial.update(&chunk_buf);

                    let mut flush_record = None;
                    let mut verify_mismatch = false;
                    let mut completed_download = false;

                    {
                        let mut bm = bf.bitmap.lock();
                        if bm.e_tag != expected_e_tag {
                            break;
                        }
                        bm.mark_ready(current_chunk, Some(&partial));

                        if bm.all_ready() && !bm.verified {
                            let expected = bf.expected_qxh.lock().clone();
                            if !expected.is_empty() {
                                let actual = bm.finalized_base64_qxh();
                                if !actual.eq_ignore_ascii_case(&expected) {
                                    verify_mismatch = true;
                                    bm.reset(expected_e_tag.clone(), file_size);
                                } else {
                                    bm.verified = true;
                                    completed_download = true;
                                }
                            } else {
                                bm.verified = true;
                                completed_download = true;
                            }
                            flush_record = Some((bm.to_record(), bm.resident_bytes()));
                        } else if bm.dirty_updates >= 16 {
                            bm.dirty_updates = 0;
                            flush_record = Some((bm.to_record(), bm.resident_bytes()));
                        }
                    }

                    if completed_download && let Some(m) = self.sync_metrics.read().as_ref() {
                        let name = bf.display_name.lock().clone();
                        m.record_event(
                            SyncEventKind::Downloaded,
                            name,
                            None,
                            Some(file_size),
                            false,
                        );
                    }

                    if verify_mismatch {
                        if let Some((rec, _)) = flush_record {
                            let _ = self.store.put_chunk_bitmap(&bf.item_id, &expected_e_tag, &rec);
                        }
                        if self.supports_punch_hole() && file_size > 0 {
                            let _ = fallocate(
                                &bf.file,
                                FallocateFlags::PUNCH_HOLE | FallocateFlags::KEEP_SIZE,
                                0,
                                file_size,
                            );
                        }
                        fail_all("QuickXorHash mismatch after hydration".to_string());
                        return;
                    }

                    if let Some((rec, resident)) = flush_record {
                        let _ = self.store.put_chunk_bitmap(&bf.item_id, &expected_e_tag, &rec);
                        let _ = self.store.touch_lru(&bf.item_id, now_secs(), resident);
                    }

                    chunk_buf.clear();
                    current_chunk += 1;
                }
            }
        }

        if current_chunk <= end_chunk {
            fail_all("unexpected EOF before range completed".to_string());
        }
    }

    /// Flushes any dirty in-memory chunk bitmaps to `redb` (called on clean shutdown).
    pub fn flush_all_bitmaps(&self) {
        let now = now_secs();
        for entry in self.files.iter() {
            let bf = entry.value();
            let pending = {
                let mut bm = bf.bitmap.lock();
                if bm.dirty_updates > 0 {
                    bm.dirty_updates = 0;
                    Some((bm.e_tag.clone(), bm.to_record(), bm.resident_bytes()))
                } else {
                    None
                }
            };
            if let Some((e_tag, rec, resident)) = pending {
                let _ = self.store.put_chunk_bitmap(&bf.item_id, &e_tag, &rec);
                let _ = self.store.touch_lru(&bf.item_id, now, resident);
            }
        }
    }
}

impl CacheError {
    fn io_or_msg(msg: String) -> Self {
        Self::Io(std::io::Error::other(msg))
    }
}

fn probe_punch_hole(dir: &Path) -> bool {
    let probe = dir.join(".punch_probe.tmp");
    let Ok(f) = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(true)
        .open(&probe)
    else {
        return false;
    };
    let res = f.set_len(4096).and_then(|_| {
        Ok(fallocate(&f, FallocateFlags::PUNCH_HOLE | FallocateFlags::KEEP_SIZE, 0, 4096)?)
    });
    drop(f);
    let _ = std::fs::remove_file(&probe);
    res.is_ok()
}

pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::RedbMetadataStore;
    use onerust_graph::quick_xor_hash_bytes;
    use std::os::unix::fs::MetadataExt;
    use tempfile::tempdir;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn sparse_open_creates_zero_blocks_and_deduplicates_concurrent_reads() {
        let dir = tempdir().unwrap();
        let store = Arc::new(RedbMetadataStore::open(&dir.path().join("db.redb")).unwrap());
        let srv = MockServer::start().await;

        let chunk_data = vec![0x5Au8; 256 * 1024];
        let mut full_sim = vec![0u8; 512 * 1024];
        full_sim[..256 * 1024].copy_from_slice(&chunk_data);
        let qxh = quick_xor_hash_bytes(&full_sim);

        Mock::given(method("GET"))
            .and(path("/me/drive/items/big-1/content"))
            .and(header("range", "bytes=0-262143"))
            .respond_with(ResponseTemplate::new(206).set_body_bytes(chunk_data.clone()))
            .expect(1)
            .mount(&srv)
            .await;

        let mut cfg = CacheConfig::for_dir(dir.path().to_path_buf());
        cfg.max_readahead_chunks = 0;
        let graph = GraphClient::new(None, srv.uri()).unwrap();
        let sched = DownloadScheduler::new(4, 1);
        let sparse = SparseEngine::new(cfg, store, graph, sched).unwrap();

        let bf = sparse
            .open_placeholder("big-1", 2 * 1024 * 1024 * 1024, "etag-1", &qxh, false)
            .unwrap();
        assert_eq!(bf.file.metadata().unwrap().blocks(), 0);

        let mut tasks = Vec::new();
        for _ in 0..8 {
            let sp = Arc::clone(&sparse);
            let q = qxh.clone();
            tasks.push(tokio::spawn(async move {
                sp.read_range(
                    "big-1",
                    2 * 1024 * 1024 * 1024,
                    "etag-1",
                    &q,
                    false,
                    0,
                    4096,
                    DownloadPriority::P0Interactive,
                )
                .await
                .unwrap()
            }));
        }
        for t in tasks {
            let bytes = t.await.unwrap();
            assert_eq!(bytes.len(), 4096);
            assert!(bytes.iter().all(|&b| b == 0x5A));
        }
    }

    #[tokio::test]
    async fn partial_write_hydrates_overlapping_chunk_before_pwrite() {
        let dir = tempdir().unwrap();
        let store = Arc::new(RedbMetadataStore::open(&dir.path().join("db.redb")).unwrap());
        let srv = MockServer::start().await;

        let remote_chunk = vec![0x33u8; 256 * 1024];
        Mock::given(method("GET"))
            .and(path("/me/drive/items/doc-1/content"))
            .and(header("range", "bytes=0-262143"))
            .respond_with(ResponseTemplate::new(206).set_body_bytes(remote_chunk))
            .expect(1)
            .mount(&srv)
            .await;

        let mut cfg = CacheConfig::for_dir(dir.path().to_path_buf());
        cfg.max_readahead_chunks = 0;
        let graph = GraphClient::new(None, srv.uri()).unwrap();
        let sched = DownloadScheduler::new(4, 1);
        let sparse = SparseEngine::new(cfg, store, graph, sched).unwrap();

        let new_sz = sparse
            .write_range(
                "doc-1",
                256 * 1024,
                "etag-1",
                "",
                false,
                100,
                b"HELLO",
            )
            .await
            .unwrap();
        assert_eq!(new_sz, 256 * 1024);

        let read_back = sparse
            .read_range(
                "doc-1",
                256 * 1024,
                "etag-1",
                "",
                true,
                95,
                15,
                DownloadPriority::P0Interactive,
            )
            .await
            .unwrap();
        assert_eq!(&read_back[0..5], &[0x33; 5]);
        assert_eq!(&read_back[5..10], b"HELLO");
        assert_eq!(&read_back[10..15], &[0x33; 5]);
    }
}
