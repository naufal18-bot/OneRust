use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dashmap::DashMap;
use onerust_graph::DriveItem;
use parking_lot::RwLock;
use slab::Slab;

use crate::store::InodeRecord;

pub const ROOT_INO: u64 = 1;

/// Compact copyable metadata snapshot read atomically by `getattr` in a single borrow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InodeAttrSnapshot {
    pub ino: u64,
    pub id: String,
    pub parent_id: String,
    pub name: String,
    pub size: u64,
    pub mtime: i64,
    pub ctime: i64,
    pub is_dir: bool,
    pub mode: u32,
    pub nlink: u32,
    pub e_tag: String,
    pub c_tag: String,
    pub quick_xor_hash: String,
    pub dirty: bool,
    pub pinned: bool,
    pub cached: bool,
    pub children_hydrated: bool,
    pub deleted: bool,
}

/// Per-inode hot in-memory entry.
pub struct InodeEntry {
    pub ino: u64,
    pub attr: RwLock<InodeAttrSnapshot>,
    pub lookup_count: AtomicU64,
    pub local_write_gen: AtomicU64,
}

impl InodeEntry {
    pub fn snapshot(&self) -> InodeAttrSnapshot {
        self.attr.read().clone()
    }
}

/// Case-insensitive `O(1)` directory child lookup index (no temporary map allocations).
#[derive(Debug, Clone, Default)]
pub struct ChildIndex {
    /// Folded lowercase name -> `ItemId`.
    by_lower_name: HashMap<String, String>,
    /// Ordered list of child `ItemId`s for fast `readdir`/`readdirplus`.
    ordered_ids: Vec<String>,
}

impl ChildIndex {
    pub fn from_items<'a, I>(items: I) -> Self
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        let mut by_lower_name = HashMap::new();
        let mut ordered_ids = Vec::new();
        for (name, id) in items {
            by_lower_name.insert(name.to_ascii_lowercase(), id.to_string());
            ordered_ids.push(id.to_string());
        }
        Self {
            by_lower_name,
            ordered_ids,
        }
    }

    pub fn lookup_id(&self, name: &str) -> Option<&str> {
        self.by_lower_name
            .get(&name.to_ascii_lowercase())
            .map(|s| s.as_str())
    }

    pub fn child_ids(&self) -> &[String] {
        &self.ordered_ids
    }

    pub fn len(&self) -> usize {
        self.ordered_ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ordered_ids.is_empty()
    }

    pub fn with_inserted(&self, name: &str, id: &str) -> Self {
        let mut next = self.clone();
        let lower = name.to_ascii_lowercase();
        if let Some(old_id) = next.by_lower_name.insert(lower, id.to_string()) {
            next.ordered_ids.retain(|existing| existing != &old_id);
        }
        if !next.ordered_ids.iter().any(|existing| existing == id) {
            next.ordered_ids.push(id.to_string());
        }
        next
    }

    pub fn with_removed(&self, id: &str) -> Self {
        let mut next = self.clone();
        next.by_lower_name.retain(|_, v| v != id);
        next.ordered_ids.retain(|existing| existing != id);
        next
    }
}

/// Slot inside `Slab` mapping FUSE `u64` inode numbers (1-indexed; slot 0 = root `ino 1`).
#[derive(Debug, Clone)]
struct InodeSlot {
    item_id: String,
}

/// Hot concurrent in-memory inode arena with `Forget` refcounting and `Slab` reclamation.
pub struct InodeMemoryStore {
    slab: RwLock<Slab<InodeSlot>>,
    ino_by_id: DashMap<String, u64>,
    entries_by_id: DashMap<String, Arc<InodeEntry>>,
    children: DashMap<String, Arc<ChildIndex>>,
    offline: AtomicBool,
}

impl Default for InodeMemoryStore {
    fn default() -> Self {
        Self::new()
    }
}

impl InodeMemoryStore {
    pub fn new() -> Self {
        Self {
            slab: RwLock::new(Slab::with_capacity(4096)),
            ino_by_id: DashMap::new(),
            entries_by_id: DashMap::new(),
            children: DashMap::new(),
            offline: AtomicBool::new(false),
        }
    }

    pub fn is_offline(&self) -> bool {
        self.offline.load(Ordering::Acquire)
    }

    pub fn set_offline(&self, offline: bool) {
        self.offline.store(offline, Ordering::Release);
    }

    /// Allocates or fetches the stable FUSE `u64` inode number (`1` for root).
    fn alloc_ino(&self, item_id: &str, is_root: bool) -> u64 {
        if is_root {
            let mut slab = self.slab.write();
            if slab.is_empty() {
                let key = slab.insert(InodeSlot {
                    item_id: item_id.to_string(),
                });
                debug_assert_eq!(key, 0);
            } else if let Some(slot) = slab.get_mut(0) {
                slot.item_id = item_id.to_string();
            }
            self.ino_by_id.insert(item_id.to_string(), ROOT_INO);
            return ROOT_INO;
        }

        if let Some(existing) = self.ino_by_id.get(item_id) {
            return *existing.value();
        }

        let mut slab = self.slab.write();
        if slab.is_empty() {
            // Reserve slot 0 -> ROOT_INO (1)
            let _ = slab.insert(InodeSlot {
                item_id: String::new(),
            });
        }
        if let Some(existing) = self.ino_by_id.get(item_id) {
            return *existing.value();
        }
        let key = slab.insert(InodeSlot {
            item_id: item_id.to_string(),
        });
        let ino = (key as u64) + 1;
        self.ino_by_id.insert(item_id.to_string(), ino);
        ino
    }

    pub fn item_id_for_ino(&self, ino: u64) -> Option<String> {
        if ino == 0 {
            return None;
        }
        let slab = self.slab.read();
        slab.get((ino - 1) as usize)
            .map(|s| s.item_id.clone())
            .filter(|id| !id.is_empty())
    }

    pub fn get_by_ino(&self, ino: u64) -> Option<Arc<InodeEntry>> {
        let id = self.item_id_for_ino(ino)?;
        self.entries_by_id.get(&id).map(|e| Arc::clone(e.value()))
    }

    pub fn get_by_id(&self, item_id: &str) -> Option<Arc<InodeEntry>> {
        self.entries_by_id
            .get(item_id)
            .map(|e| Arc::clone(e.value()))
    }

    pub fn ino_for_id(&self, item_id: &str) -> Option<u64> {
        self.ino_by_id.get(item_id).map(|v| *v.value())
    }

    pub fn set_cached(&self, item_id: &str, cached: bool) -> Option<u64> {
        if let Some(entry) = self.entries_by_id.get(item_id) {
            let mut attr = entry.attr.write();
            if !attr.is_dir {
                attr.cached = cached;
            }
            return Some(entry.ino);
        }
        None
    }

    pub fn upsert_record(&self, rec: &InodeRecord, is_root: bool) -> Arc<InodeEntry> {
        let ino = self.alloc_ino(&rec.id, is_root);
        let nlink = if rec.is_dir { 2 } else { 1 };
        let preserved_cached = self
            .entries_by_id
            .get(&rec.id)
            .map(|existing| {
                let prev = existing.snapshot();
                !rec.is_dir && !rec.dirty && prev.cached && prev.e_tag == rec.e_tag
            })
            .unwrap_or_else(|| !rec.is_dir && !rec.dirty && rec.size == 0);
        let snapshot = InodeAttrSnapshot {
            ino,
            id: rec.id.clone(),
            parent_id: rec.parent_id.clone(),
            name: rec.name.clone(),
            size: rec.size,
            mtime: rec.mtime,
            ctime: rec.ctime,
            is_dir: rec.is_dir,
            mode: rec.mode,
            nlink,
            e_tag: rec.e_tag.clone(),
            c_tag: rec.c_tag.clone(),
            quick_xor_hash: rec.quick_xor_hash.clone(),
            dirty: rec.dirty,
            pinned: rec.pinned,
            cached: preserved_cached,
            children_hydrated: rec.children_hydrated,
            deleted: false,
        };

        if let Some(existing) = self.entries_by_id.get(&rec.id) {
            *existing.attr.write() = snapshot;
            return Arc::clone(existing.value());
        }

        let entry = Arc::new(InodeEntry {
            ino,
            attr: RwLock::new(snapshot),
            lookup_count: AtomicU64::new(0),
            local_write_gen: AtomicU64::new(0),
        });
        self.entries_by_id.insert(rec.id.clone(), Arc::clone(&entry));
        entry
    }

    pub fn record_from_drive_item(item: &DriveItem, hydrated: bool) -> InodeRecord {
        let is_dir = item.is_dir();
        let ts = item.mod_time_unix();
        InodeRecord {
            id: item.id.clone(),
            parent_id: item.parent_id().unwrap_or_default().to_string(),
            name: item.name.clone(),
            size: if is_dir { 0 } else { item.size },
            mtime: ts,
            ctime: ts,
            is_dir,
            mode: if is_dir { 0o755 } else { 0o644 },
            e_tag: item.e_tag.clone(),
            c_tag: item.c_tag.clone(),
            quick_xor_hash: item.quick_xor_hash().unwrap_or_default().to_string(),
            dirty: false,
            pinned: false,
            children_hydrated: hydrated,
        }
    }

    pub fn set_children(&self, parent_id: &str, items: &[(String, String)]) {
        let refs: Vec<(&str, &str)> = items
            .iter()
            .map(|(name, id)| (name.as_str(), id.as_str()))
            .collect();
        let idx = Arc::new(ChildIndex::from_items(refs));
        self.children.insert(parent_id.to_string(), idx);
        if let Some(parent) = self.get_by_id(parent_id) {
            let mut attr = parent.attr.write();
            attr.children_hydrated = true;
            attr.nlink = 2 + items
                .iter()
                .filter(|(_, cid)| {
                    self.get_by_id(cid)
                        .map(|c| c.snapshot().is_dir)
                        .unwrap_or(false)
                })
                .count() as u32;
        }
    }

    pub fn get_children(&self, parent_id: &str) -> Option<Arc<ChildIndex>> {
        self.children
            .get(parent_id)
            .map(|r| Arc::clone(r.value()))
    }

    pub fn insert_child_link(&self, parent_id: &str, name: &str, child_id: &str) {
        let existing = self.children.get(parent_id).map(|r| Arc::clone(r.value()));
        let next = match existing {
            Some(idx) => Arc::new(idx.with_inserted(name, child_id)),
            None => Arc::new(ChildIndex::from_items([(name, child_id)])),
        };
        self.children.insert(parent_id.to_string(), next);
    }

    pub fn remove_child_link(&self, parent_id: &str, child_id: &str) {
        let existing = self.children.get(parent_id).map(|r| Arc::clone(r.value()));
        if let Some(idx) = existing {
            let next = Arc::new(idx.with_removed(child_id));
            self.children.insert(parent_id.to_string(), next);
        }
    }

    /// Exchanges a `local-*` item ID for its newly assigned remote `DriveItem.id`.
    pub fn swap_item_id(&self, old_id: &str, new_id: &str) {
        if old_id == new_id {
            return;
        }
        if let Some((_, entry)) = self.entries_by_id.remove(old_id) {
            let parent_id = {
                let mut attr = entry.attr.write();
                attr.id = new_id.to_string();
                attr.parent_id.clone()
            };
            let ino = entry.ino;
            self.ino_by_id.remove(old_id);
            self.ino_by_id.insert(new_id.to_string(), ino);
            {
                let mut slab = self.slab.write();
                if let Some(slot) = slab.get_mut((ino - 1) as usize) {
                    slot.item_id = new_id.to_string();
                }
            }
            self.entries_by_id.insert(new_id.to_string(), Arc::clone(&entry));

            if !parent_id.is_empty()
                && let Some(idx) = self.get_children(&parent_id)
            {
                let snap = entry.snapshot();
                let updated = idx.with_removed(old_id).with_inserted(&snap.name, new_id);
                self.children.insert(parent_id, Arc::new(updated));
            }
        }
    }

    /// Marks an inode deleted; immediately reclaims slab if `lookup_count == 0`.
    pub fn mark_deleted(&self, item_id: &str) {
        if let Some(entry) = self.get_by_id(item_id) {
            let parent_id = {
                let mut attr = entry.attr.write();
                attr.deleted = true;
                attr.parent_id.clone()
            };
            if !parent_id.is_empty() {
                self.remove_child_link(&parent_id, item_id);
            }
            if entry.lookup_count.load(Ordering::Acquire) == 0 && entry.ino != ROOT_INO {
                self.reclaim_entry(item_id, entry.ino);
            }
        }
    }

    pub fn inc_lookup(&self, ino: u64) {
        if let Some(entry) = self.get_by_ino(ino) {
            entry.lookup_count.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub fn lookup_count(&self, ino: u64) -> u64 {
        self.get_by_ino(ino)
            .map(|e| e.lookup_count.load(Ordering::Acquire))
            .unwrap_or(0)
    }

    /// Kernel `forget(ino, nlookup)` handler; reclaims slab slots for deleted/evicted entries.
    pub fn forget(&self, ino: u64, nlookup: u64) {
        if ino == ROOT_INO || ino == 0 {
            return;
        }
        if let Some(entry) = self.get_by_ino(ino) {
            let prev = entry.lookup_count.load(Ordering::Acquire);
            let next = prev.saturating_sub(nlookup);
            entry.lookup_count.store(next, Ordering::Release);
            if next == 0 && entry.snapshot().deleted {
                let id = entry.snapshot().id;
                self.reclaim_entry(&id, ino);
            }
        }
    }

    fn reclaim_entry(&self, item_id: &str, ino: u64) {
        self.entries_by_id.remove(item_id);
        self.ino_by_id.remove(item_id);
        self.children.remove(item_id);
        let mut slab = self.slab.write();
        let idx = (ino - 1) as usize;
        if slab.contains(idx) {
            slab.remove(idx);
        }
    }

    pub fn slab_len(&self) -> usize {
        self.slab.read().len()
    }

    pub fn all_snapshots(&self) -> Vec<InodeAttrSnapshot> {
        self.entries_by_id
            .iter()
            .filter_map(|kv| {
                let snap = kv.value().snapshot();
                if snap.deleted { None } else { Some(snap) }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_is_ino_one_and_forget_reclaims_deleted_slab_slots() {
        let mem = InodeMemoryStore::new();
        let root_rec = InodeRecord {
            id: "root-id".into(),
            parent_id: String::new(),
            name: String::new(),
            size: 0,
            mtime: 10,
            ctime: 10,
            is_dir: true,
            mode: 0o755,
            e_tag: String::new(),
            c_tag: String::new(),
            quick_xor_hash: String::new(),
            dirty: false,
            pinned: false,
            children_hydrated: true,
        };
        let root = mem.upsert_record(&root_rec, true);
        assert_eq!(root.ino, ROOT_INO);

        let file_rec = InodeRecord {
            id: "f1".into(),
            parent_id: "root-id".into(),
            name: "Report.PDF".into(),
            size: 1024,
            mtime: 20,
            ctime: 20,
            is_dir: false,
            mode: 0o644,
            e_tag: "e1".into(),
            c_tag: "c1".into(),
            quick_xor_hash: String::new(),
            dirty: false,
            pinned: false,
            children_hydrated: false,
        };
        let f1 = mem.upsert_record(&file_rec, false);
        mem.insert_child_link("root-id", "Report.PDF", "f1");
        assert_eq!(
            mem.get_children("root-id").unwrap().lookup_id("report.pdf"),
            Some("f1")
        );

        mem.inc_lookup(f1.ino);
        mem.inc_lookup(f1.ino);
        mem.mark_deleted("f1");
        assert_eq!(mem.slab_len(), 2); // kept while lookup_count == 2

        mem.forget(f1.ino, 1);
        assert_eq!(mem.slab_len(), 2);

        mem.forget(f1.ino, 1);
        assert_eq!(mem.slab_len(), 1); // reclaimed once lookup_count == 0
        assert!(mem.get_by_id("f1").is_none());
    }
}
