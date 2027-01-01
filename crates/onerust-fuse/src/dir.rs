use std::ffi::OsString;
use std::time::Duration;
use fuse3::FileType;
use fuse3::raw::reply::{DirectoryEntry, DirectoryEntryPlus};
use onerust_cache::InodeAttrSnapshot;

use crate::attr::snapshot_to_file_attr;

/// Builds the full entry slice for `readdir`, including `.` and `..`, sliced from `offset`.
pub fn build_readdir_entries(
    parent_ino: u64,
    grandparent_ino: u64,
    children: &[InodeAttrSnapshot],
    offset: i64,
) -> Vec<fuse3::Result<DirectoryEntry>> {
    let mut all = Vec::with_capacity(children.len() + 2);
    all.push(DirectoryEntry {
        inode: parent_ino,
        kind: FileType::Directory,
        name: OsString::from("."),
        offset: 1,
    });
    all.push(DirectoryEntry {
        inode: grandparent_ino,
        kind: FileType::Directory,
        name: OsString::from(".."),
        offset: 2,
    });
    for (idx, child) in children.iter().enumerate() {
        all.push(DirectoryEntry {
            inode: child.ino,
            kind: if child.is_dir {
                FileType::Directory
            } else {
                FileType::RegularFile
            },
            name: OsString::from(&child.name),
            offset: (idx + 3) as i64,
        });
    }

    let start = (offset.max(0)) as usize;
    all.into_iter().skip(start).map(Ok).collect()
}

/// Builds the full entry slice for `readdirplus`, allowing `fuse3` to pack multiple
/// `DirectoryEntryPlus` items into a single kernel buffer.
pub fn build_readdirplus_entries(
    parent: &InodeAttrSnapshot,
    grandparent: &InodeAttrSnapshot,
    children: &[InodeAttrSnapshot],
    offset: u64,
    ttl: Duration,
    uid: u32,
    gid: u32,
) -> Vec<fuse3::Result<DirectoryEntryPlus>> {
    let mut all = Vec::with_capacity(children.len() + 2);
    all.push(DirectoryEntryPlus {
        inode: parent.ino,
        generation: 0,
        kind: FileType::Directory,
        name: OsString::from("."),
        offset: 1,
        attr: snapshot_to_file_attr(parent, uid, gid),
        entry_ttl: ttl,
        attr_ttl: ttl,
    });
    all.push(DirectoryEntryPlus {
        inode: grandparent.ino,
        generation: 0,
        kind: FileType::Directory,
        name: OsString::from(".."),
        offset: 2,
        attr: snapshot_to_file_attr(grandparent, uid, gid),
        entry_ttl: ttl,
        attr_ttl: ttl,
    });

    for (idx, child) in children.iter().enumerate() {
        all.push(DirectoryEntryPlus {
            inode: child.ino,
            generation: 0,
            kind: if child.is_dir {
                FileType::Directory
            } else {
                FileType::RegularFile
            },
            name: OsString::from(&child.name),
            offset: (idx + 3) as i64,
            attr: snapshot_to_file_attr(child, uid, gid),
            entry_ttl: ttl,
            attr_ttl: ttl,
        });
    }

    let start = offset as usize;
    all.into_iter().skip(start).map(Ok).collect()
}
