use std::path::Path;
use redb::{Database, ReadableTable, TableDefinition};

use crate::error::CacheError;
use crate::store::{
    ChunkBitmapRecord, InodeRecord, MetadataStore, StoreSnapshot, UploadSessionRecord,
};

const TABLE_INODES: TableDefinition<&str, &[u8]> = TableDefinition::new("inodes");
const TABLE_CHILDREN: TableDefinition<(&str, &str), ()> = TableDefinition::new("children");
const TABLE_CHUNKS: TableDefinition<(&str, &str), &[u8]> = TableDefinition::new("chunks");
const TABLE_UPLOADS: TableDefinition<&str, &[u8]> = TableDefinition::new("uploads");
const TABLE_EVICTION_LRU: TableDefinition<(u64, &str), u64> =
    TableDefinition::new("eviction_lru");
const TABLE_EVICTION_BY_ID: TableDefinition<&str, (u64, u64)> =
    TableDefinition::new("eviction_by_id");
const TABLE_DELTA_STATE: TableDefinition<&str, &str> = TableDefinition::new("delta_state");

/// ACID incremental metadata & chunk persistence backed by `redb`.
pub struct RedbMetadataStore {
    db: Database,
}

impl RedbMetadataStore {
    pub fn open(path: &Path) -> Result<Self, CacheError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let db = Database::create(path)?;
        let write_txn = db.begin_write()?;
        {
            let _ = write_txn.open_table(TABLE_INODES)?;
            let _ = write_txn.open_table(TABLE_CHILDREN)?;
            let _ = write_txn.open_table(TABLE_CHUNKS)?;
            let _ = write_txn.open_table(TABLE_UPLOADS)?;
            let _ = write_txn.open_table(TABLE_EVICTION_LRU)?;
            let _ = write_txn.open_table(TABLE_EVICTION_BY_ID)?;
            let _ = write_txn.open_table(TABLE_DELTA_STATE)?;
        }
        write_txn.commit()?;
        Ok(Self { db })
    }

    fn encode<T: serde::Serialize>(val: &T) -> Result<Vec<u8>, CacheError> {
        postcard::to_allocvec(val).map_err(|e| CacheError::Db(format!("encode failed: {e}")))
    }

    fn decode<'a, T: serde::Deserialize<'a>>(bytes: &'a [u8]) -> Result<T, CacheError> {
        postcard::from_bytes(bytes).map_err(|e| CacheError::Db(format!("decode failed: {e}")))
    }
}

impl MetadataStore for RedbMetadataStore {
    fn load_snapshot(&self) -> Result<StoreSnapshot, CacheError> {
        let read_txn = self.db.begin_read()?;
        let mut snap = StoreSnapshot::default();

        {
            let delta_tbl = read_txn.open_table(TABLE_DELTA_STATE)?;
            if let Some(v) = delta_tbl.get("root_id")? {
                snap.root_id = Some(v.value().to_string());
            }
            if let Some(v) = delta_tbl.get("delta_link")? {
                snap.delta_link = Some(v.value().to_string());
            }
            if let Some(v) = delta_tbl.get("hydrating_cursor")? {
                snap.hydrating_cursor = Some(v.value().to_string());
            }
        }

        {
            let inodes_tbl = read_txn.open_table(TABLE_INODES)?;
            for item in inodes_tbl.iter()? {
                let (_, val) = item?;
                snap.inodes.push(Self::decode::<InodeRecord>(val.value())?);
            }
        }

        {
            let children_tbl = read_txn.open_table(TABLE_CHILDREN)?;
            for item in children_tbl.iter()? {
                let (k, _) = item?;
                let (p, c) = k.value();
                snap.children.push((p.to_string(), c.to_string()));
            }
        }

        {
            let uploads_tbl = read_txn.open_table(TABLE_UPLOADS)?;
            for item in uploads_tbl.iter()? {
                let (_, val) = item?;
                snap.uploads
                    .push(Self::decode::<UploadSessionRecord>(val.value())?);
            }
        }

        {
            let chunks_tbl = read_txn.open_table(TABLE_CHUNKS)?;
            for item in chunks_tbl.iter()? {
                let (k, val) = item?;
                let rec = Self::decode::<ChunkBitmapRecord>(val.value())?;
                if rec.verified {
                    let (id, etag) = k.value();
                    snap.verified_chunks
                        .insert((id.to_string(), etag.to_string()));
                }
            }
        }

        Ok(snap)
    }

    fn upsert_inode(&self, record: &InodeRecord) -> Result<(), CacheError> {
        let encoded = Self::encode(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut inodes_tbl = write_txn.open_table(TABLE_INODES)?;
            inodes_tbl.insert(record.id.as_str(), encoded.as_slice())?;
            if !record.parent_id.is_empty() && record.parent_id != record.id {
                let mut children_tbl = write_txn.open_table(TABLE_CHILDREN)?;
                children_tbl.insert((record.parent_id.as_str(), record.id.as_str()), ())?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    fn upsert_inodes_batch(&self, records: &[InodeRecord]) -> Result<(), CacheError> {
        if records.is_empty() {
            return Ok(());
        }
        let encoded: Vec<(&InodeRecord, Vec<u8>)> = records
            .iter()
            .map(|r| Ok((r, Self::encode(r)?)))
            .collect::<Result<_, CacheError>>()?;

        let write_txn = self.db.begin_write()?;
        {
            let mut inodes_tbl = write_txn.open_table(TABLE_INODES)?;
            let mut children_tbl = write_txn.open_table(TABLE_CHILDREN)?;
            for (rec, bytes) in encoded {
                inodes_tbl.insert(rec.id.as_str(), bytes.as_slice())?;
                if !rec.parent_id.is_empty() && rec.parent_id != rec.id {
                    children_tbl.insert((rec.parent_id.as_str(), rec.id.as_str()), ())?;
                }
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    fn delete_inode_cascade(&self, item_id: &str, parent_id: Option<&str>) -> Result<(), CacheError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut inodes_tbl = write_txn.open_table(TABLE_INODES)?;
            let mut children_tbl = write_txn.open_table(TABLE_CHILDREN)?;
            let mut chunks_tbl = write_txn.open_table(TABLE_CHUNKS)?;
            let mut uploads_tbl = write_txn.open_table(TABLE_UPLOADS)?;
            let mut lru_tbl = write_txn.open_table(TABLE_EVICTION_LRU)?;
            let mut lru_by_id = write_txn.open_table(TABLE_EVICTION_BY_ID)?;

            let resolved_parent = if let Some(p) = parent_id {
                Some(p.to_string())
            } else {
                inodes_tbl
                    .get(item_id)?
                    .and_then(|v| Self::decode::<InodeRecord>(v.value()).ok())
                    .map(|r| r.parent_id)
            };

            inodes_tbl.remove(item_id)?;
            uploads_tbl.remove(item_id)?;

            if let Some(p) = resolved_parent
                && !p.is_empty()
            {
                children_tbl.remove((p.as_str(), item_id))?;
            }

            // Remove any children entries if this was a directory
            let child_keys: Vec<(String, String)> = {
                let mut keys = Vec::new();
                for entry in children_tbl.range((item_id, "")..=(item_id, "\u{10ffff}"))? {
                    let (k, _) = entry?;
                    let (p, c) = k.value();
                    keys.push((p.to_string(), c.to_string()));
                }
                keys
            };
            for (p, c) in child_keys {
                children_tbl.remove((p.as_str(), c.as_str()))?;
            }

            // Remove chunk bitmaps for item_id
            let chunk_keys: Vec<(String, String)> = {
                let mut keys = Vec::new();
                for entry in chunks_tbl.range((item_id, "")..=(item_id, "\u{10ffff}"))? {
                    let (k, _) = entry?;
                    let (id, etag) = k.value();
                    keys.push((id.to_string(), etag.to_string()));
                }
                keys
            };
            for (id, etag) in chunk_keys {
                chunks_tbl.remove((id.as_str(), etag.as_str()))?;
            }

            if let Some(old) = lru_by_id.remove(item_id)? {
                let (ts, _) = old.value();
                lru_tbl.remove((ts, item_id))?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    fn move_inode(
        &self,
        item_id: &str,
        old_parent_id: &str,
        new_parent_id: &str,
        new_name: &str,
    ) -> Result<(), CacheError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut inodes_tbl = write_txn.open_table(TABLE_INODES)?;
            let mut children_tbl = write_txn.open_table(TABLE_CHILDREN)?;

            let existing = inodes_tbl
                .get(item_id)?
                .map(|v| Self::decode::<InodeRecord>(v.value()))
                .transpose()?;

            if let Some(mut rec) = existing {
                rec.parent_id = new_parent_id.to_string();
                rec.name = new_name.to_string();
                let encoded = Self::encode(&rec)?;
                inodes_tbl.insert(item_id, encoded.as_slice())?;
            }

            if !old_parent_id.is_empty() {
                children_tbl.remove((old_parent_id, item_id))?;
            }
            if !new_parent_id.is_empty() {
                children_tbl.insert((new_parent_id, item_id), ())?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    fn set_children_hydrated(&self, parent_id: &str, child_ids: &[String]) -> Result<(), CacheError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut inodes_tbl = write_txn.open_table(TABLE_INODES)?;
            let mut children_tbl = write_txn.open_table(TABLE_CHILDREN)?;

            let old_keys: Vec<String> = {
                let mut v = Vec::new();
                for entry in children_tbl.range((parent_id, "")..=(parent_id, "\u{10ffff}"))? {
                    let (k, _) = entry?;
                    v.push(k.value().1.to_string());
                }
                v
            };
            for c in old_keys {
                children_tbl.remove((parent_id, c.as_str()))?;
            }
            for c in child_ids {
                children_tbl.insert((parent_id, c.as_str()), ())?;
            }

            let parent_rec = inodes_tbl
                .get(parent_id)?
                .map(|v| Self::decode::<InodeRecord>(v.value()))
                .transpose()?;
            if let Some(mut rec) = parent_rec {
                rec.children_hydrated = true;
                let encoded = Self::encode(&rec)?;
                inodes_tbl.insert(parent_id, encoded.as_slice())?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    fn get_children(&self, parent_id: &str) -> Result<Vec<String>, CacheError> {
        let read_txn = self.db.begin_read()?;
        let children_tbl = read_txn.open_table(TABLE_CHILDREN)?;
        let mut out = Vec::new();
        for entry in children_tbl.range((parent_id, "")..=(parent_id, "\u{10ffff}"))? {
            let (k, _) = entry?;
            out.push(k.value().1.to_string());
        }
        Ok(out)
    }

    fn get_chunk_bitmap(
        &self,
        item_id: &str,
        e_tag: &str,
    ) -> Result<Option<ChunkBitmapRecord>, CacheError> {
        let read_txn = self.db.begin_read()?;
        let chunks_tbl = read_txn.open_table(TABLE_CHUNKS)?;
        match chunks_tbl.get((item_id, e_tag))? {
            Some(v) => Ok(Some(Self::decode::<ChunkBitmapRecord>(v.value())?)),
            None => Ok(None),
        }
    }

    fn put_chunk_bitmap(
        &self,
        item_id: &str,
        e_tag: &str,
        record: &ChunkBitmapRecord,
    ) -> Result<(), CacheError> {
        let encoded = Self::encode(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut chunks_tbl = write_txn.open_table(TABLE_CHUNKS)?;
            chunks_tbl.insert((item_id, e_tag), encoded.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    fn delete_chunk_bitmaps(&self, item_id: &str) -> Result<(), CacheError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut chunks_tbl = write_txn.open_table(TABLE_CHUNKS)?;
            let keys: Vec<(String, String)> = {
                let mut v = Vec::new();
                for entry in chunks_tbl.range((item_id, "")..=(item_id, "\u{10ffff}"))? {
                    let (k, _) = entry?;
                    v.push((k.value().0.to_string(), k.value().1.to_string()));
                }
                v
            };
            for (id, etag) in keys {
                chunks_tbl.remove((id.as_str(), etag.as_str()))?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    fn get_upload_session(&self, item_id: &str) -> Result<Option<UploadSessionRecord>, CacheError> {
        let read_txn = self.db.begin_read()?;
        let uploads_tbl = read_txn.open_table(TABLE_UPLOADS)?;
        match uploads_tbl.get(item_id)? {
            Some(v) => Ok(Some(Self::decode::<UploadSessionRecord>(v.value())?)),
            None => Ok(None),
        }
    }

    fn put_upload_session(&self, record: &UploadSessionRecord) -> Result<(), CacheError> {
        let encoded = Self::encode(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut uploads_tbl = write_txn.open_table(TABLE_UPLOADS)?;
            uploads_tbl.insert(record.item_id.as_str(), encoded.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    fn delete_upload_session(&self, item_id: &str) -> Result<(), CacheError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut uploads_tbl = write_txn.open_table(TABLE_UPLOADS)?;
            uploads_tbl.remove(item_id)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    fn touch_lru(
        &self,
        item_id: &str,
        last_access_secs: u64,
        resident_bytes: u64,
    ) -> Result<(), CacheError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut lru_tbl = write_txn.open_table(TABLE_EVICTION_LRU)?;
            let mut lru_by_id = write_txn.open_table(TABLE_EVICTION_BY_ID)?;
            if let Some(prev) = lru_by_id.get(item_id)? {
                let (old_ts, _) = prev.value();
                lru_tbl.remove((old_ts, item_id))?;
            }
            if resident_bytes > 0 {
                lru_tbl.insert((last_access_secs, item_id), resident_bytes)?;
                lru_by_id.insert(item_id, (last_access_secs, resident_bytes))?;
            } else {
                lru_by_id.remove(item_id)?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    fn remove_lru(&self, item_id: &str) -> Result<(), CacheError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut lru_tbl = write_txn.open_table(TABLE_EVICTION_LRU)?;
            let mut lru_by_id = write_txn.open_table(TABLE_EVICTION_BY_ID)?;
            if let Some(prev) = lru_by_id.remove(item_id)? {
                let (old_ts, _) = prev.value();
                lru_tbl.remove((old_ts, item_id))?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    fn pop_oldest_lru(&self, limit: usize) -> Result<Vec<(String, u64)>, CacheError> {
        let read_txn = self.db.begin_read()?;
        let lru_tbl = read_txn.open_table(TABLE_EVICTION_LRU)?;
        let mut out = Vec::new();
        for entry in lru_tbl.iter()? {
            if out.len() >= limit {
                break;
            }
            let (k, v) = entry?;
            let (_, id) = k.value();
            out.push((id.to_string(), v.value()));
        }
        Ok(out)
    }

    fn total_resident_bytes(&self) -> Result<u64, CacheError> {
        let read_txn = self.db.begin_read()?;
        let lru_by_id = read_txn.open_table(TABLE_EVICTION_BY_ID)?;
        let mut total = 0u64;
        for entry in lru_by_id.iter()? {
            let (_, v) = entry?;
            total = total.saturating_add(v.value().1);
        }
        Ok(total)
    }

    fn get_delta_state(&self, key: &str) -> Result<Option<String>, CacheError> {
        let read_txn = self.db.begin_read()?;
        let tbl = read_txn.open_table(TABLE_DELTA_STATE)?;
        Ok(tbl.get(key)?.map(|v| v.value().to_string()))
    }

    fn set_delta_state(&self, key: &str, value: &str) -> Result<(), CacheError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut tbl = write_txn.open_table(TABLE_DELTA_STATE)?;
            tbl.insert(key, value)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    fn delete_delta_state(&self, key: &str) -> Result<(), CacheError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut tbl = write_txn.open_table(TABLE_DELTA_STATE)?;
            tbl.remove(key)?;
        }
        write_txn.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn sample_inode(id: &str, parent: &str, name: &str, is_dir: bool) -> InodeRecord {
        InodeRecord {
            id: id.to_string(),
            parent_id: parent.to_string(),
            name: name.to_string(),
            size: if is_dir { 0 } else { 4096 },
            mtime: 1_700_000_000,
            ctime: 1_700_000_000,
            is_dir,
            mode: if is_dir { 0o755 } else { 0o644 },
            e_tag: "etag-1".to_string(),
            c_tag: "ctag-1".to_string(),
            quick_xor_hash: String::new(),
            dirty: false,
            pinned: false,
            children_hydrated: false,
        }
    }

    #[test]
    fn acid_persistence_and_cascade_delete_across_reopen() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("test.redb");

        {
            let store = RedbMetadataStore::open(&db_path).unwrap();
            store.set_delta_state("root_id", "root-1").unwrap();
            store.upsert_inode(&sample_inode("root-1", "", "", true)).unwrap();
            store.upsert_inode(&sample_inode("dir-a", "root-1", "Docs", true)).unwrap();
            store.upsert_inode(&sample_inode("file-1", "dir-a", "notes.txt", false)).unwrap();
            store
                .put_chunk_bitmap(
                    "file-1",
                    "etag-1",
                    &ChunkBitmapRecord {
                        verified: true,
                        total_chunks: 1,
                        partial_qxh: [0u8; 20],
                        bitmap_bytes: vec![1],
                    },
                )
                .unwrap();
            store.touch_lru("file-1", 100, 4096).unwrap();
            store.touch_lru("file-1", 200, 4096).unwrap();
            assert_eq!(store.total_resident_bytes().unwrap(), 4096);
            store.move_inode("file-1", "dir-a", "root-1", "moved.txt").unwrap();
        }

        let reopened = RedbMetadataStore::open(&db_path).unwrap();
        let snap = reopened.load_snapshot().unwrap();
        assert_eq!(snap.root_id.as_deref(), Some("root-1"));
        assert_eq!(snap.inodes.len(), 3);
        assert_eq!(reopened.get_children("root-1").unwrap().len(), 2);
        assert!(reopened.get_children("dir-a").unwrap().is_empty());

        reopened.delete_inode_cascade("file-1", Some("root-1")).unwrap();
        assert!(reopened.get_chunk_bitmap("file-1", "etag-1").unwrap().is_none());
        assert_eq!(reopened.total_resident_bytes().unwrap(), 0);
    }
}
