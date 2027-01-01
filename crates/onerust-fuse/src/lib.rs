//! Async FUSE3 VFS adapter decoupled from Graph and storage specifics.

pub mod attr;
pub mod dir;
pub mod error;
pub mod fs;
pub mod notify;

use std::path::Path;
use std::sync::Arc;
use fuse3::MountOptions;
use fuse3::raw::{MountHandle, Session};
use onerust_cache::CacheEngine;
use tokio_util::sync::CancellationToken;

pub use fs::OneDriveFuseFs;

/// Mounts `CacheEngine` at `mountpoint` using unprivileged `fusermount3`.
pub async fn mount_unprivileged(
    engine: Arc<CacheEngine>,
    mountpoint: &Path,
    _debug: bool,
    cancel: CancellationToken,
) -> std::io::Result<MountHandle> {
    let mut opts = MountOptions::default();
    opts.fs_name("onerust");
    opts.force_readdir_plus(false);

    let fuse_fs = OneDriveFuseFs::new(engine, cancel);
    Session::new(opts)
        .mount_with_unprivileged(fuse_fs, mountpoint)
        .await
}
