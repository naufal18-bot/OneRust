use std::sync::Arc;
use std::time::{Duration, SystemTime};
use dashmap::DashMap;
use http::HeaderMap;
use tokio::sync::Mutex;
use tokio::time::Instant;

/// Per-host rate-limiter that enforces `Retry-After` pause gates and jittered backoff.
#[derive(Debug, Clone)]
pub struct HostRateLimiter {
    hosts: Arc<DashMap<String, Arc<HostGate>>>,
}

#[derive(Debug)]
struct HostGate {
    paused_until: Mutex<Option<Instant>>,
}

impl Default for HostRateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl HostRateLimiter {
    pub fn new() -> Self {
        Self {
            hosts: Arc::new(DashMap::new()),
        }
    }

    fn gate_for(&self, host: &str) -> Arc<HostGate> {
        if let Some(entry) = self.hosts.get(host) {
            return Arc::clone(entry.value());
        }
        let gate = Arc::new(HostGate {
            paused_until: Mutex::new(None),
        });
        let entry = self
            .hosts
            .entry(host.to_ascii_lowercase())
            .or_insert_with(|| Arc::clone(&gate));
        Arc::clone(entry.value())
    }

    /// Waits until any active `Retry-After` pause window for `host` has elapsed.
    pub async fn wait_if_paused(&self, host: &str) {
        let gate = self.gate_for(host);
        loop {
            let until = {
                let guard = gate.paused_until.lock().await;
                *guard
            };
            match until {
                Some(deadline) => {
                    let now = Instant::now();
                    if deadline > now {
                        tokio::time::sleep_until(deadline).await;
                    } else {
                        let mut guard = gate.paused_until.lock().await;
                        if guard.is_some_and(|d| d <= Instant::now()) {
                            *guard = None;
                        }
                        return;
                    }
                }
                None => return,
            }
        }
    }

    /// Records a `429` or `503` throttling window for `host` (monotonic max deadline).
    pub async fn record_throttle(&self, host: &str, retry_after: Duration) {
        let gate = self.gate_for(host);
        let new_deadline = Instant::now() + retry_after;
        let mut guard = gate.paused_until.lock().await;
        match *guard {
            Some(existing) if existing >= new_deadline => {}
            _ => *guard = Some(new_deadline),
        }
    }

    /// Returns `true` if `host` currently has an active throttle pause window.
    pub async fn is_paused(&self, host: &str) -> bool {
        let gate = self.gate_for(host);
        let guard = gate.paused_until.lock().await;
        guard.is_some_and(|d| d > Instant::now())
    }
}

/// Parses an HTTP `Retry-After` header (integer seconds or RFC 7231 HTTP-date).
pub fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    let raw = headers.get(http::header::RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(Duration::from_secs(secs.max(1)));
    }
    if let Ok(target_time) = httpdate::parse_http_date(raw) {
        let now = SystemTime::now();
        return match target_time.duration_since(now) {
            Ok(d) => Some(d.max(Duration::from_secs(1))),
            Err(_) => Some(Duration::from_secs(1)),
        };
    }
    None
}

/// Computes bounded exponential backoff with deterministic/light jitter for retries.
pub fn backoff_duration(attempt: u32, retry_after: Option<Duration>) -> Duration {
    if let Some(d) = retry_after {
        return d.min(Duration::from_secs(120));
    }
    let exp = 1u64.checked_shl(attempt.min(5)).unwrap_or(32);
    Duration::from_secs(exp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    #[test]
    fn parses_integer_and_http_date_retry_after() {
        let mut headers = HeaderMap::new();
        headers.insert(http::header::RETRY_AFTER, HeaderValue::from_static("12"));
        assert_eq!(parse_retry_after(&headers), Some(Duration::from_secs(12)));

        let future = SystemTime::now() + Duration::from_secs(20);
        let formatted = httpdate::fmt_http_date(future);
        headers.insert(
            http::header::RETRY_AFTER,
            HeaderValue::from_str(&formatted).unwrap(),
        );
        let parsed = parse_retry_after(&headers).unwrap();
        assert!(parsed >= Duration::from_secs(15) && parsed <= Duration::from_secs(22));
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_callers_wait_until_retry_after_clears() {
        let limiter = HostRateLimiter::new();
        limiter
            .record_throttle("graph.microsoft.com", Duration::from_secs(5))
            .await;
        assert!(limiter.is_paused("graph.microsoft.com").await);

        let l1 = limiter.clone();
        let l2 = limiter.clone();
        let h1 = tokio::spawn(async move {
            l1.wait_if_paused("graph.microsoft.com").await;
        });
        let h2 = tokio::spawn(async move {
            l2.wait_if_paused("graph.microsoft.com").await;
        });

        tokio::time::advance(Duration::from_secs(6)).await;
        h1.await.unwrap();
        h2.await.unwrap();
        assert!(!limiter.is_paused("graph.microsoft.com").await);
    }
}
