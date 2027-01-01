use tokio::sync::broadcast;

/// Kernel cache invalidation events emitted by `onerust-cache` and consumed by
/// `onerust-fuse` (`KernelNotifier`), keeping the crate dependency DAG acyclic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidationEvent {
    InvalEntry {
        parent_ino: u64,
        name: String,
    },
    Delete {
        parent_ino: u64,
        child_ino: u64,
        name: String,
    },
    InvalInode {
        ino: u64,
        offset: i64,
        len: i64,
    },
}

/// Non-blocking sink for publishing kernel invalidation events.
#[derive(Debug, Clone)]
pub struct InvalidationBus {
    tx: broadcast::Sender<InvalidationEvent>,
}

impl Default for InvalidationBus {
    fn default() -> Self {
        Self::new(1024)
    }
}

impl InvalidationBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        Self { tx }
    }

    pub fn emit(&self, event: InvalidationEvent) {
        let _ = self.tx.send(event);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<InvalidationEvent> {
        self.tx.subscribe()
    }
}
