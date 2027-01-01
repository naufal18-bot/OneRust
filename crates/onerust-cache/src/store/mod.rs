pub mod redb_store;

use std::collections::HashSet;
use serde::{Deserialize, Serialize};

use crate::error::CacheError;

pub use redb_store::RedbMetadataStore;

/// Persistent metadata record for an inode in `redb`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InodeRecord {
    pub id: String,
    pub parent_id: String,
    pub name: String,
    pub size: u64,
    pub mtime: i64,
    pub ctime: i64,
    pub is_dir: bool,
    pub mode: u32,
    pub e_tag: String,
    pub c_tag: String,
    pub quick_xor_hash: String,
    pub dirty: bool,
    pub pinned: bool,
    pub children_hydrated: bool,
}

/// Persistent chunk bitmap record keyed by `(item_id, e_tag)`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChunkBitmapRecord {
    pub verified: bool,
    pub total_chunks: u64,
    pub partial_qxh: [u8; 20],
    pub bitmap_bytes: Vec<u8>,
}

/// Lightweight persistent upload session metadata (zero file bytes).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UploadSessionRecord {
    pub item_id: String,
    pub local_gen: u64,
    pub parent_id: String,
    pub name: String,
    pub upload_url: Option<String>,
    pub expiration_ts: i64,
    pub next_offset: u64,
    pub total_size: u64,
    pub expected_qxh: String,
    pub mtime: i64,
    pub pending_remote_rename: Option<(String, String)>,
}

/// Cold-start snapshot loaded from `MetadataStore`.
#[derive(Debug, Default)]
pub struct StoreSnapshot {
    pub root_id: Option<String>,
    pub delta_link: Option<String>,
    pub hydrating_cursor: Option<String>,
    pub inodes: Vec<InodeRecord>,
    pub children: Vec<(String, String)>,
    pub uploads: Vec<UploadSessionRecord>,
    pub verified_chunks: HashSet<(String, String)>,
}

/// Narrow persistence trait allowing reversible storage engine swaps.
pub trait MetadataStore: Send + Sync {
    fn load_snapshot(&self) -> Result<StoreSnapshot, CacheError>;

    fn upsert_inode(&self, record: &InodeRecord) -> Result<(), CacheError>;
    fn upsert_inodes_batch(&self, records: &[InodeRecord]) -> Result<(), CacheError>;
    fn delete_inode_cascade(&self, item_id: &str, parent_id: Option<&str>) -> Result<(), CacheError>;
    fn move_inode(
        &self,
        item_id: &str,
        old_parent_id: &str,
        new_parent_id: &str,
        new_name: &str,
    ) -> Result<(), CacheError>;

    fn set_children_hydrated(&self, parent_id: &str, child_ids: &[String]) -> Result<(), CacheError>;
    fn get_children(&self, parent_id: &str) -> Result<Vec<String>, CacheError>;

    fn get_chunk_bitmap(&self, item_id: &str, e_tag: &str) -> Result<Option<ChunkBitmapRecord>, CacheError>;
    fn put_chunk_bitmap(
        &self,
        item_id: &str,
        e_tag: &str,
        record: &ChunkBitmapRecord,
    ) -> Result<(), CacheError>;
    fn delete_chunk_bitmaps(&self, item_id: &str) -> Result<(), CacheError>;

    fn get_upload_session(&self, item_id: &str) -> Result<Option<UploadSessionRecord>, CacheError>;
    fn put_upload_session(&self, record: &UploadSessionRecord) -> Result<(), CacheError>;
    fn delete_upload_session(&self, item_id: &str) -> Result<(), CacheError>;

    fn touch_lru(&self, item_id: &str, last_access_secs: u64, resident_bytes: u64) -> Result<(), CacheError>;
    fn remove_lru(&self, item_id: &str) -> Result<(), CacheError>;
    fn pop_oldest_lru(&self, limit: usize) -> Result<Vec<(String, u64)>, CacheError>;
    fn total_resident_bytes(&self) -> Result<u64, CacheError>;

    fn get_delta_state(&self, key: &str) -> Result<Option<String>, CacheError>;
    fn set_delta_state(&self, key: &str, value: &str) -> Result<(), CacheError>;
    fn delete_delta_state(&self, key: &str) -> Result<(), CacheError>;
}
