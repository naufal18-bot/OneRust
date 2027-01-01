use fuse3::raw::reply::{FileAttr, ReplyStatFs};
use fuse3::{FileType, Timestamp};
use onerust_cache::{DriveQuota, InodeAttrSnapshot};

const BLOCK_SIZE: u32 = 4096;

/// Converts an atomic `InodeAttrSnapshot` into a FUSE `FileAttr`.
pub fn snapshot_to_file_attr(snap: &InodeAttrSnapshot, uid: u32, gid: u32) -> FileAttr {
    let kind = if snap.is_dir {
        FileType::Directory
    } else {
        FileType::RegularFile
    };
    let blocks = if snap.is_dir || (!snap.cached && !snap.dirty) {
        0
    } else {
        snap.size.div_ceil(512)
    };
    FileAttr {
        ino: snap.ino,
        size: snap.size,
        blocks,
        atime: Timestamp::new(snap.mtime, 0),
        mtime: Timestamp::new(snap.mtime, 0),
        ctime: Timestamp::new(snap.ctime, 0),
        kind,
        perm: (snap.mode & 0o7777) as u16,
        nlink: snap.nlink.max(1),
        uid,
        gid,
        rdev: 0,
        blksize: BLOCK_SIZE,
    }
}

/// Converts OneDrive `DriveQuota` into FUSE `ReplyStatFs`.
pub fn quota_to_statfs(quota: &DriveQuota) -> ReplyStatFs {
    let bsize = BLOCK_SIZE as u64;
    let total_blocks = quota.total / bsize;
    let free_blocks = quota.remaining / bsize;
    ReplyStatFs {
        blocks: total_blocks,
        bfree: free_blocks,
        bavail: free_blocks,
        files: quota.file_count,
        ffree: u64::MAX / 2,
        bsize: BLOCK_SIZE,
        namelen: 255,
        frsize: BLOCK_SIZE,
    }
}
