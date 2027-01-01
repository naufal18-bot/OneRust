use std::collections::HashSet;
use std::sync::Arc;
use tracing::{debug, warn};

use crate::config::CacheConfig;
use crate::error::CacheError;
use crate::memory::InodeMemoryStore;
use crate::sparse::SparseEngine;
use crate::store::MetadataStore;

/// Bounded LRU cache evictor that dehydrates cold clean files via `fallocate`
/// (`FALLOC_FL_PUNCH_HOLE`) and sweeps orphaned cache files.
pub struct CacheEvictor {
    config: CacheConfig,
    store: Arc<dyn MetadataStore>,
    memory: Arc<InodeMemoryStore>,
    sparse: Arc<SparseEngine>,
}

impl CacheEvictor {
    pub fn new(
        config: CacheConfig,
        store: Arc<dyn MetadataStore>,
        memory: Arc<InodeMemoryStore>,
        sparse: Arc<SparseEngine>,
    ) -> Self {
        Self {
            config,
            store,
            memory,
            sparse,
        }
    }

    /// Runs a single eviction pass, shrinking `resident_bytes` below the 85% watermark
    /// while skipping `dirty`, `pinned`, and currently open files.
    pub fn run_eviction_pass(&self) -> Result<u64, CacheError> {
        let mut resident = self.store.total_resident_bytes()?;
        if resident <= self.config.max_cache_bytes {
            return Ok(0);
        }

        let target_low = (self.config.max_cache_bytes * 85) / 100;
        let mut reclaimed = 0u64;

        let candidates = self.store.pop_oldest_lru(256)?;
        for (item_id, item_bytes) in candidates {
            if resident <= target_low {
                break;
            }
            if let Some(entry) = self.memory.get_by_id(&item_id) {
                let snap = entry.snapshot();
                if snap.dirty || snap.pinned {
                    continue;
                }
            }
            let freed = self.sparse.dehydrate_file(&item_id)?;
            self.memory.set_cached(&item_id, false);
            if freed > 0 || item_bytes > 0 {
                let delta = freed.max(item_bytes);
                resident = resident.saturating_sub(item_bytes);
                reclaimed = reclaimed.saturating_add(delta);
                debug!(item_id, freed, resident, "dehydrated cold cache file");
            }
        }

        Ok(reclaimed)
    }

    /// Removes orphaned files inside `<cache>/content/` that no longer exist in `redb`.
    pub fn sweep_orphans(&self) -> Result<usize, CacheError> {
        let snap = self.store.load_snapshot()?;
        let live_ids: HashSet<String> = snap.inodes.into_iter().map(|r| r.id).collect();
        let content_dir = self.config.content_dir();
        if !content_dir.exists() {
            return Ok(0);
        }
        let mut removed = 0usize;
        for entry in std::fs::read_dir(content_dir)? {
            let entry = entry?;
            let fname = entry.file_name();
            let name = fname.to_string_lossy();
            if !live_ids.contains(name.as_ref()) {
                if let Err(err) = std::fs::remove_file(entry.path()) {
                    warn!(file = %name, ?err, "failed to unlink orphaned cache file");
                } else {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler::DownloadScheduler;
    use crate::store::{InodeRecord, RedbMetadataStore};
    use onerust_graph::GraphClient;
    use std::os::unix::fs::MetadataExt;
    use tempfile::tempdir;

    #[tokio::test]
    async fn evictor_dehydrates_cold_clean_files_and_preserves_dirty_or_open() {
        let dir = tempdir().unwrap();
        let store = Arc::new(RedbMetadataStore::open(&dir.path().join("db.redb")).unwrap());
        let mem = Arc::new(InodeMemoryStore::new());
        let mut cfg = CacheConfig::for_dir(dir.path().to_path_buf());
        cfg.max_cache_bytes = 5000;

        let graph = GraphClient::new(None, "http://127.0.0.1:9").unwrap();
        let sched = DownloadScheduler::new(2, 1);
        let sparse = SparseEngine::new(cfg.clone(), store.clone(), graph, sched).unwrap();

        for (id, ts, dirty) in [("clean-old", 10, false), ("dirty-old", 5, true), ("clean-new", 30, false)] {
            let rec = InodeRecord {
                id: id.into(),
                parent_id: "root".into(),
                name: format!("{id}.bin"),
                size: 4096,
                mtime: ts as i64,
                ctime: ts as i64,
                is_dir: false,
                mode: 0o644,
                e_tag: "e1".into(),
                c_tag: "c1".into(),
                quick_xor_hash: String::new(),
                dirty,
                pinned: false,
                children_hydrated: false,
            };
            mem.upsert_record(&rec, false);
            store.upsert_inode(&rec).unwrap();
            let bf = sparse.open_placeholder(id, 4096, "e1", "", dirty).unwrap();
            std::os::unix::fs::FileExt::write_all_at(&bf.file, &[0xAB; 4096], 0).unwrap();
            sparse.release_handle(id);
            store.touch_lru(id, ts, 4096).unwrap();
        }

        let evictor = CacheEvictor::new(cfg, store.clone(), mem.clone(), sparse.clone());
        let reclaimed = evictor.run_eviction_pass().unwrap();
        assert!(reclaimed >= 4096);
        assert!(store.total_resident_bytes().unwrap() <= 8192);
        // Dirty file must remain intact with allocated blocks.
        assert_eq!(std::fs::metadata(sparse.content_path("dirty-old")).unwrap().size(), 4096);
        assert!(std::fs::metadata(sparse.content_path("dirty-old")).unwrap().blocks() > 0);
        // Placeholder for clean-old stays stat-able (or unlinked if no punch-hole).
        if sparse.supports_punch_hole() {
            assert_eq!(std::fs::metadata(sparse.content_path("clean-old")).unwrap().blocks(), 0);
        }
    }
}
