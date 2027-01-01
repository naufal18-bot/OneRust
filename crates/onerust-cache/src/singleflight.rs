use std::future::Future;
use std::hash::Hash;
use std::sync::Arc;
use dashmap::DashMap;
use tokio::sync::Notify;

/// Per-key singleflight deduplicator ensuring only one caller executes the
/// underlying async work while concurrent waiters await its completion.
pub struct SingleflightMap<K, V> {
    inflight: DashMap<K, Arc<InflightEntry<V>>>,
}

struct InflightEntry<V> {
    notify: Notify,
    result: parking_lot::Mutex<Option<Result<V, String>>>,
}

impl<K: Eq + Hash + Clone, V: Clone> Default for SingleflightMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Eq + Hash + Clone, V: Clone> SingleflightMap<K, V> {
    pub fn new() -> Self {
        Self {
            inflight: DashMap::new(),
        }
    }

    /// Runs `work` for `key` if not currently in flight, or awaits the active leader.
    pub async fn run<F, Fut, E>(&self, key: K, work: F) -> Result<V, String>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<V, E>>,
        E: ToString,
    {
        loop {
            let existing = self.inflight.get(&key).map(|r| Arc::clone(r.value()));
            if let Some(entry) = existing {
                if let Some(res) = entry.result.lock().clone() {
                    return res;
                }
                entry.notify.notified().await;
                if let Some(res) = entry.result.lock().clone() {
                    return res;
                }
                continue;
            }

            let new_entry = Arc::new(InflightEntry {
                notify: Notify::new(),
                result: parking_lot::Mutex::new(None),
            });
            let mut inserted = false;
            let entry = {
                let map_entry = self.inflight.entry(key.clone());
                match map_entry {
                    dashmap::mapref::entry::Entry::Occupied(occ) => Arc::clone(occ.get()),
                    dashmap::mapref::entry::Entry::Vacant(vac) => {
                        inserted = true;
                        vac.insert(Arc::clone(&new_entry));
                        new_entry
                    }
                }
            };

            if !inserted {
                entry.notify.notified().await;
                if let Some(res) = entry.result.lock().clone() {
                    return res;
                }
                continue;
            }

            struct CleanupGuard<'a, K: Eq + Hash + Clone, V> {
                map: &'a DashMap<K, Arc<InflightEntry<V>>>,
                key: K,
                entry: Arc<InflightEntry<V>>,
                completed: bool,
            }

            impl<K: Eq + Hash + Clone, V> Drop for CleanupGuard<'_, K, V> {
                fn drop(&mut self) {
                    if !self.completed {
                        *self.entry.result.lock() =
                            Some(Err("leader task canceled".to_string()));
                    }
                    self.map.remove(&self.key);
                    self.entry.notify.notify_waiters();
                }
            }

            let mut guard = CleanupGuard {
                map: &self.inflight,
                key: key.clone(),
                entry: Arc::clone(&entry),
                completed: false,
            };

            let res = work().await.map_err(|e| e.to_string());
            *guard.entry.result.lock() = Some(res.clone());
            guard.completed = true;
            drop(guard);
            return res;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[tokio::test]
    async fn deduplicates_concurrent_callers_into_one_execution() {
        let sf = Arc::new(SingleflightMap::<String, usize>::new());
        let counter = Arc::new(AtomicUsize::new(0));

        let mut handles = Vec::new();
        for _ in 0..25 {
            let sf_c = Arc::clone(&sf);
            let cnt_c = Arc::clone(&counter);
            handles.push(tokio::spawn(async move {
                sf_c.run("dir-1".to_string(), || async move {
                    cnt_c.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    Ok::<usize, String>(42)
                })
                .await
            }));
        }

        for h in handles {
            assert_eq!(h.await.unwrap().unwrap(), 42);
        }
        assert_eq!(counter.load(Ordering::SeqCst), 1);
    }
}
