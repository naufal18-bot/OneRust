use fuse3::notify::Notify;
use onerust_cache::{InvalidationBus, InvalidationEvent};
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;
use tracing::debug;

/// Bridges `onerust-cache` `InvalidationEvent` broadcasts to the kernel FUSE notifier.
pub fn spawn_kernel_notifier(
    notify: Notify,
    bus: InvalidationBus,
    cancel: CancellationToken,
) {
    let mut rx = bus.subscribe();
    tokio::spawn(async move {
        loop {
            let ev = tokio::select! {
                _ = cancel.cancelled() => break,
                res = rx.recv() => match res {
                    Ok(ev) => ev,
                    Err(RecvError::Lagged(n)) => {
                        debug!(missed = n, "kernel invalidation subscriber lagged");
                        continue;
                    }
                    Err(RecvError::Closed) => break,
                }
            };

            let n = notify.clone();
            // Note: fuse3 0.10.0's `Notify::invalid_entry` and `Notify::delete` omit the entry
            // `name` bytes in `send2`, causing the kernel to reject them with `EINVAL` and
            // tear down the FUSE session. Invalidate the inode / parent directory inode instead.
            match ev {
                InvalidationEvent::InvalEntry { parent_ino, .. } => {
                    n.invalid_inode(parent_ino, 0, 0).await;
                }
                InvalidationEvent::Delete {
                    parent_ino,
                    child_ino,
                    ..
                } => {
                    n.clone().invalid_inode(child_ino, 0, 0).await;
                    n.invalid_inode(parent_ino, 0, 0).await;
                }
                InvalidationEvent::InvalInode { ino, offset, len } => {
                    n.invalid_inode(ino, offset, len).await;
                }
            }
        }
    });
}
