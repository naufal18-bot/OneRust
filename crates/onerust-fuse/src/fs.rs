use std::ffi::OsStr;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use bytes::Bytes;
use dashmap::DashMap;
use fuse3::notify::Notify;
use fuse3::raw::Filesystem;
use fuse3::raw::Request;
use fuse3::raw::reply::{
    DirectoryEntry, DirectoryEntryPlus, ReplyAttr, ReplyCreated, ReplyData, ReplyDirectory,
    ReplyDirectoryPlus, ReplyEntry, ReplyInit, ReplyOpen, ReplyStatFs, ReplyWrite, ReplyXAttr,
};
use fuse3::{Errno, Inode, SetAttr};
use futures::stream;
use onerust_cache::{CacheEngine, ROOT_INO};
use tokio_util::sync::CancellationToken;

use crate::attr::{quota_to_statfs, snapshot_to_file_attr};
use crate::dir::{build_readdir_entries, build_readdirplus_entries};
use crate::error::{InflightRegistry, map_cache_error};
use crate::notify::spawn_kernel_notifier;

/// Kernel `FOPEN_KEEP_CACHE` flag (`fuse_common.h`).
pub const FOPEN_KEEP_CACHE: u32 = 1 << 1;
/// Kernel `FOPEN_CACHE_DIR` flag (`fuse_common.h`).
pub const FOPEN_CACHE_DIR: u32 = 1 << 3;

const DEFAULT_OP_DEADLINE: Duration = Duration::from_secs(45);
const MAX_WRITE_SIZE: u32 = 1024 * 1024; // 1 MiB (vs upstream 64 KiB)

/// Async `fuse3::raw::Filesystem` adapter backed by `CacheEngine`.
pub struct OneDriveFuseFs {
    engine: Arc<CacheEngine>,
    inflight: InflightRegistry,
    handles: DashMap<u64, bool>,
    next_fh: AtomicU64,
    uid: u32,
    gid: u32,
    cancel: CancellationToken,
}

impl OneDriveFuseFs {
    pub fn new(engine: Arc<CacheEngine>, cancel: CancellationToken) -> Self {
        let uid = unsafe { libc::geteuid() };
        let gid = unsafe { libc::getegid() };
        Self {
            engine,
            inflight: InflightRegistry::new(),
            handles: DashMap::new(),
            next_fh: AtomicU64::new(1),
            uid,
            gid,
            cancel,
        }
    }

    fn entry_reply(&self, snap: &onerust_cache::InodeAttrSnapshot) -> ReplyEntry {
        ReplyEntry {
            ttl: self.engine.kernel_ttl(),
            attr: snapshot_to_file_attr(snap, self.uid, self.gid),
            generation: 0,
        }
    }

    fn attr_reply(&self, snap: &onerust_cache::InodeAttrSnapshot) -> ReplyAttr {
        ReplyAttr {
            ttl: self.engine.kernel_ttl(),
            attr: snapshot_to_file_attr(snap, self.uid, self.gid),
        }
    }
}

impl Filesystem for OneDriveFuseFs {
    async fn init(&self, _req: Request) -> fuse3::Result<ReplyInit> {
        let mut reply = ReplyInit::new(NonZeroU32::new(MAX_WRITE_SIZE).expect("non-zero"));
        reply.max_background = Some(1024);
        reply.congestion_threshold = Some(768);
        Ok(reply)
    }

    async fn ready(&self, notify: Notify) {
        spawn_kernel_notifier(
            notify,
            self.engine.invalidations.clone(),
            self.cancel.clone(),
        );
    }

    async fn destroy(&self, _req: Request) {
        self.cancel.cancel();
    }

    async fn interrupt(&self, _req: Request, unique: u64) -> fuse3::Result<()> {
        self.inflight.cancel(unique);
        Ok(())
    }

    async fn lookup(&self, req: Request, parent: Inode, name: &OsStr) -> fuse3::Result<ReplyEntry> {
        let name_str = name.to_str().ok_or_else(|| Errno::from(libc::ENOENT))?;
        let snap = self
            .inflight
            .run_guarded(req.unique, DEFAULT_OP_DEADLINE, async {
                self.engine.lookup(parent, name_str).await
            })
            .await?;
        Ok(self.entry_reply(&snap))
    }

    async fn forget(&self, _req: Request, inode: Inode, nlookup: u64) {
        self.engine.forget(inode, nlookup);
    }

    async fn batch_forget(&self, _req: Request, inodes: &[(Inode, u64)]) {
        for &(ino, n) in inodes {
            self.engine.forget(ino, n);
        }
    }

    async fn getattr(
        &self,
        _req: Request,
        inode: Inode,
        _fh: Option<u64>,
        _flags: u32,
    ) -> fuse3::Result<ReplyAttr> {
        let snap = self.engine.getattr(inode).map_err(|e| map_cache_error(&e))?;
        Ok(self.attr_reply(&snap))
    }

    async fn setattr(
        &self,
        req: Request,
        inode: Inode,
        _fh: Option<u64>,
        set_attr: SetAttr,
    ) -> fuse3::Result<ReplyAttr> {
        let new_mtime = set_attr.mtime.map(|ts| ts.sec);
        let new_mode = set_attr.mode;
        let new_size = set_attr.size;

        let snap = self
            .inflight
            .run_guarded(req.unique, DEFAULT_OP_DEADLINE, async {
                self.engine
                    .setattr(inode, new_size, new_mtime, new_mode)
                    .await
            })
            .await?;
        Ok(self.attr_reply(&snap))
    }

    async fn mkdir(
        &self,
        req: Request,
        parent: Inode,
        name: &OsStr,
        mode: u32,
        _umask: u32,
    ) -> fuse3::Result<ReplyEntry> {
        let name_str = name.to_str().ok_or_else(|| Errno::from(libc::EINVAL))?;
        let snap = self
            .inflight
            .run_guarded(req.unique, DEFAULT_OP_DEADLINE, async {
                self.engine.mkdir(parent, name_str, mode).await
            })
            .await?;
        Ok(self.entry_reply(&snap))
    }

    async fn unlink(&self, req: Request, parent: Inode, name: &OsStr) -> fuse3::Result<()> {
        let name_str = name.to_str().ok_or_else(|| Errno::from(libc::ENOENT))?;
        self.inflight
            .run_guarded(req.unique, DEFAULT_OP_DEADLINE, async {
                self.engine.unlink(parent, name_str).await
            })
            .await
    }

    async fn rmdir(&self, req: Request, parent: Inode, name: &OsStr) -> fuse3::Result<()> {
        let name_str = name.to_str().ok_or_else(|| Errno::from(libc::ENOENT))?;
        self.inflight
            .run_guarded(req.unique, DEFAULT_OP_DEADLINE, async {
                self.engine.rmdir(parent, name_str).await
            })
            .await
    }

    async fn rename(
        &self,
        req: Request,
        parent: Inode,
        name: &OsStr,
        new_parent: Inode,
        new_name: &OsStr,
    ) -> fuse3::Result<()> {
        let old_str = name.to_str().ok_or_else(|| Errno::from(libc::ENOENT))?;
        let new_str = new_name.to_str().ok_or_else(|| Errno::from(libc::EINVAL))?;
        self.inflight
            .run_guarded(req.unique, DEFAULT_OP_DEADLINE, async {
                self.engine
                    .rename(parent, old_str, new_parent, new_str)
                    .await
            })
            .await
    }

    async fn rename2(
        &self,
        req: Request,
        parent: Inode,
        name: &OsStr,
        new_parent: Inode,
        new_name: &OsStr,
        _flags: u32,
    ) -> fuse3::Result<()> {
        self.rename(req, parent, name, new_parent, new_name).await
    }

    async fn create(
        &self,
        req: Request,
        parent: Inode,
        name: &OsStr,
        mode: u32,
        _flags: u32,
    ) -> fuse3::Result<ReplyCreated> {
        let name_str = name.to_str().ok_or_else(|| Errno::from(libc::EINVAL))?;
        let snap = self
            .inflight
            .run_guarded(req.unique, DEFAULT_OP_DEADLINE, async {
                self.engine.create_file(parent, name_str, mode).await
            })
            .await?;
        let fh = self.next_fh.fetch_add(1, Ordering::Relaxed);
        self.handles.insert(fh, false);
        Ok(ReplyCreated {
            ttl: self.engine.kernel_ttl(),
            attr: snapshot_to_file_attr(&snap, self.uid, self.gid),
            generation: 0,
            fh,
            flags: FOPEN_KEEP_CACHE,
        })
    }

    async fn open(&self, req: Request, inode: Inode, flags: u32) -> fuse3::Result<ReplyOpen> {
        let accmode = flags as i32 & libc::O_ACCMODE;
        let write_req = accmode == libc::O_WRONLY || accmode == libc::O_RDWR;
        let snap = self
            .engine
            .open_file(inode, write_req)
            .map_err(|e| map_cache_error(&e))?;
        let (skip_if_uncached, proc_desc) = self
            .engine
            .classifier
            .classify_opener(req.pid, &snap.name);
        if !skip_if_uncached && !snap.cached && !snap.dirty && snap.size > 0 {
            tracing::info!(
                pid = req.pid,
                proc = %proc_desc,
                file = %snap.name,
                "opening cloud-only file for on-demand hydration"
            );
        }
        let fh = self.next_fh.fetch_add(1, Ordering::Relaxed);
        self.handles.insert(fh, skip_if_uncached);
        let open_flags = if snap.dirty { 0 } else { FOPEN_KEEP_CACHE };
        Ok(ReplyOpen {
            fh,
            flags: open_flags,
        })
    }

    async fn read(
        &self,
        req: Request,
        inode: Inode,
        fh: u64,
        offset: u64,
        size: u32,
    ) -> fuse3::Result<ReplyData> {
        let opener_skip = self.handles.get(&fh).map(|v| *v).unwrap_or(false);
        let bytes = self
            .inflight
            .run_guarded(req.unique, DEFAULT_OP_DEADLINE, async {
                self.engine
                    .read_file_with_opener(inode, req.pid, opener_skip, offset, size)
                    .await
            })
            .await?;
        Ok(ReplyData {
            data: Bytes::from(bytes),
        })
    }

    async fn write(
        &self,
        req: Request,
        inode: Inode,
        _fh: u64,
        offset: u64,
        data: &[u8],
        _write_flags: u32,
        _flags: u32,
    ) -> fuse3::Result<ReplyWrite> {
        let written = self
            .inflight
            .run_guarded(req.unique, DEFAULT_OP_DEADLINE, async {
                self.engine.write_file(inode, offset, data).await
            })
            .await?;
        Ok(ReplyWrite {
            written: written as u32,
        })
    }

    async fn flush(
        &self,
        _req: Request,
        inode: Inode,
        _fh: u64,
        _lock_owner: u64,
    ) -> fuse3::Result<()> {
        self.engine
            .flush_file(inode)
            .map_err(|e| map_cache_error(&e))
    }

    async fn fsync(
        &self,
        _req: Request,
        inode: Inode,
        _fh: u64,
        _datasync: bool,
    ) -> fuse3::Result<()> {
        self.engine
            .flush_file(inode)
            .map_err(|e| map_cache_error(&e))
    }

    async fn release(
        &self,
        _req: Request,
        inode: Inode,
        fh: u64,
        _flags: u32,
        _lock_owner: u64,
        _flush: bool,
    ) -> fuse3::Result<()> {
        self.handles.remove(&fh);
        self.engine.release_file(inode);
        Ok(())
    }

    async fn opendir(&self, req: Request, inode: Inode, _flags: u32) -> fuse3::Result<ReplyOpen> {
        let _ = self
            .inflight
            .run_guarded(req.unique, DEFAULT_OP_DEADLINE, async {
                self.engine.readdir(inode).await
            })
            .await?;
        Ok(ReplyOpen {
            fh: inode,
            flags: FOPEN_CACHE_DIR,
        })
    }

    async fn readdir<'a>(
        &'a self,
        req: Request,
        parent: Inode,
        _fh: u64,
        offset: i64,
    ) -> fuse3::Result<ReplyDirectory<impl futures::Stream<Item = fuse3::Result<DirectoryEntry>> + Send + 'a>> {
        let children = self
            .inflight
            .run_guarded(req.unique, DEFAULT_OP_DEADLINE, async {
                self.engine.readdir(parent).await
            })
            .await?;
        let parent_snap = self.engine.getattr(parent).map_err(|e| map_cache_error(&e))?;
        let grandparent_ino = self
            .engine
            .memory
            .ino_for_id(&parent_snap.parent_id)
            .unwrap_or(ROOT_INO);
        let entries = build_readdir_entries(parent, grandparent_ino, &children, offset);
        Ok(ReplyDirectory {
            entries: stream::iter(entries),
        })
    }

    async fn readdirplus<'a>(
        &'a self,
        req: Request,
        parent: Inode,
        _fh: u64,
        offset: u64,
        _lock_owner: u64,
    ) -> fuse3::Result<
        ReplyDirectoryPlus<impl futures::Stream<Item = fuse3::Result<DirectoryEntryPlus>> + Send + 'a>,
    > {
        let children = self
            .inflight
            .run_guarded(req.unique, DEFAULT_OP_DEADLINE, async {
                self.engine.readdir(parent).await
            })
            .await?;
        let parent_snap = self.engine.getattr(parent).map_err(|e| map_cache_error(&e))?;
        let grandparent_ino = self
            .engine
            .memory
            .ino_for_id(&parent_snap.parent_id)
            .unwrap_or(ROOT_INO);
        let grandparent_snap = self
            .engine
            .getattr(grandparent_ino)
            .unwrap_or_else(|_| parent_snap.clone());
        let entries = build_readdirplus_entries(
            &parent_snap,
            &grandparent_snap,
            &children,
            offset,
            self.engine.kernel_ttl(),
            self.uid,
            self.gid,
        );
        use futures::StreamExt;
        Ok(ReplyDirectoryPlus {
            entries: stream::iter(entries).map(move |res| {
                if let Ok(ref entry) = res
                    && entry.name != "."
                    && entry.name != ".."
                {
                    self.engine.memory.inc_lookup(entry.inode);
                }
                res
            }),
        })
    }

    async fn releasedir(
        &self,
        _req: Request,
        _inode: Inode,
        _fh: u64,
        _flags: u32,
    ) -> fuse3::Result<()> {
        Ok(())
    }

    async fn statfs(&self, req: Request, _inode: Inode) -> fuse3::Result<ReplyStatFs> {
        let quota = self
            .inflight
            .run_guarded(req.unique, DEFAULT_OP_DEADLINE, async {
                self.engine.statfs().await
            })
            .await?;
        Ok(quota_to_statfs(&quota))
    }

    async fn listxattr(&self, _req: Request, inode: Inode, size: u32) -> fuse3::Result<ReplyXAttr> {
        let _ = self.engine.getattr(inode).map_err(|e| map_cache_error(&e))?;
        let names = b"user.onerust.state\0user.onerust.pinned\0";
        if size == 0 {
            return Ok(ReplyXAttr::Size(names.len() as u32));
        }
        if (size as usize) < names.len() {
            return Err(Errno::from(libc::ERANGE));
        }
        Ok(ReplyXAttr::Data(Bytes::from_static(names)))
    }

    async fn getxattr(
        &self,
        _req: Request,
        inode: Inode,
        name: &OsStr,
        size: u32,
    ) -> fuse3::Result<ReplyXAttr> {
        let key = name.to_string_lossy();
        let val: &'static [u8] = match key.as_ref() {
            "user.onerust.state" => self
                .engine
                .item_visual_state(inode)
                .map_err(|e| map_cache_error(&e))?
                .as_bytes(),
            "user.onerust.pinned" => {
                let snap = self.engine.getattr(inode).map_err(|e| map_cache_error(&e))?;
                if snap.pinned { b"1" } else { b"0" }
            }
            _ => return Err(Errno::from(libc::ENODATA)),
        };
        if size == 0 {
            return Ok(ReplyXAttr::Size(val.len() as u32));
        }
        if (size as usize) < val.len() {
            return Err(Errno::from(libc::ERANGE));
        }
        Ok(ReplyXAttr::Data(Bytes::from_static(val)))
    }

    async fn setxattr(
        &self,
        req: Request,
        inode: Inode,
        name: &OsStr,
        value: &[u8],
        _flags: u32,
        _position: u32,
    ) -> fuse3::Result<()> {
        let key = name.to_string_lossy();
        match key.as_ref() {
            "user.onerust.pinned" => {
                let pin = matches!(value, b"1" | b"true" | b"yes");
                self.inflight
                    .run_guarded(req.unique, Duration::from_secs(300), async {
                        self.engine.set_pinned(inode, pin).await
                    })
                    .await
            }
            "user.onerust.dehydrate" => {
                self.engine
                    .dehydrate_item(inode)
                    .map_err(|e| map_cache_error(&e))
            }
            _ => Err(Errno::from(libc::ENOTSUP)),
        }
    }

    async fn removexattr(&self, _req: Request, _inode: Inode, _name: &OsStr) -> fuse3::Result<()> {
        Err(Errno::from(libc::ENODATA))
    }
}
