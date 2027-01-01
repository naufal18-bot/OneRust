use std::future::Future;
use std::time::Duration;
use dashmap::DashMap;
use fuse3::Errno;
use onerust_cache::CacheError;
use tokio_util::sync::CancellationToken;

/// Maps domain `CacheError` / `GraphError` into Linux `libc` `Errno`.
pub fn map_cache_error(err: &CacheError) -> Errno {
    Errno::from(err.to_libc_errno())
}

/// Tracks in-flight FUSE request cancellation tokens so `FUSE_INTERRUPT` cancels work cleanly.
#[derive(Default)]
pub struct InflightRegistry {
    tokens: DashMap<u64, CancellationToken>,
}

impl InflightRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self, unique: u64) {
        if let Some(tok) = self.tokens.get(&unique) {
            tok.cancel();
        }
    }

    pub async fn run_guarded<F, T>(
        &self,
        unique: u64,
        deadline: Duration,
        fut: F,
    ) -> fuse3::Result<T>
    where
        F: Future<Output = Result<T, CacheError>>,
    {
        let token = CancellationToken::new();
        self.tokens.insert(unique, token.clone());

        struct Guard<'a> {
            reg: &'a InflightRegistry,
            unique: u64,
        }
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.reg.tokens.remove(&self.unique);
            }
        }
        let _guard = Guard { reg: self, unique };

        tokio::select! {
            _ = token.cancelled() => Err(Errno::from(libc::EINTR)),
            _ = tokio::time::sleep(deadline) => Err(Errno::from(libc::ETIMEDOUT)),
            res = fut => res.map_err(|e| map_cache_error(&e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_domain_errors_to_expected_errno() {
        assert_eq!(map_cache_error(&CacheError::NotFound("x".into())), Errno::from(libc::ENOENT));
        assert_eq!(map_cache_error(&CacheError::AlreadyExists("x".into())), Errno::from(libc::EEXIST));
        assert_eq!(map_cache_error(&CacheError::NotEmpty("x".into())), Errno::from(libc::ENOTEMPTY));
        assert_eq!(map_cache_error(&CacheError::IsDir("x".into())), Errno::from(libc::EISDIR));
        assert_eq!(map_cache_error(&CacheError::NotDir("x".into())), Errno::from(libc::ENOTDIR));
        assert_eq!(map_cache_error(&CacheError::Canceled), Errno::from(libc::EINTR));
        assert_eq!(map_cache_error(&CacheError::TimedOut), Errno::from(libc::ETIMEDOUT));
        assert_eq!(map_cache_error(&CacheError::HashMismatch("bad".into())), Errno::from(libc::EIO));
    }

    #[tokio::test]
    async fn interrupt_cancels_inflight_request_immediately_with_eintr() {
        let reg = std::sync::Arc::new(InflightRegistry::new());
        let r2 = std::sync::Arc::clone(&reg);
        let task = tokio::spawn(async move {
            r2.run_guarded(77, Duration::from_secs(30), async {
                std::future::pending::<Result<(), CacheError>>().await
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        reg.cancel(77);
        let res = task.await.unwrap();
        assert_eq!(res.unwrap_err(), Errno::from(libc::EINTR));
    }
}
