use std::path::PathBuf;

/// Runtime configuration for metadata, sparse chunk storage, scheduler, and sync.
#[derive(Debug, Clone)]
pub struct CacheConfig {
    pub mount_cache_dir: PathBuf,
    pub chunk_size_bytes: u64,
    pub max_cache_bytes: u64,
    pub max_concurrent_downloads: usize,
    pub max_p2_downloads: usize,
    pub max_readahead_chunks: usize,
    pub max_coalesce_bytes: u64,
    pub delta_interval_secs: u64,
    pub upload_debounce_ms: u64,
    pub max_uploads_in_flight: usize,
}

impl CacheConfig {
    pub fn for_dir(mount_cache_dir: PathBuf) -> Self {
        Self {
            mount_cache_dir,
            chunk_size_bytes: 256 * 1024, // 256 KiB default
            max_cache_bytes: 10 * 1024 * 1024 * 1024, // 10 GiB default
            max_concurrent_downloads: 12,
            max_p2_downloads: 3,
            max_readahead_chunks: 16,
            max_coalesce_bytes: 2 * 1024 * 1024, // 2 MiB
            delta_interval_secs: 30,
            upload_debounce_ms: 250,
            max_uploads_in_flight: 5,
        }
    }

    pub fn db_path(&self) -> PathBuf {
        self.mount_cache_dir.join("onerust.redb")
    }

    pub fn content_dir(&self) -> PathBuf {
        self.mount_cache_dir.join("content")
    }
}
