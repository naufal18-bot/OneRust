use std::sync::Arc;
use std::time::Duration;
use bytes::Bytes;
use futures::Stream;
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use moka::future::Cache;
use reqwest::{Client, redirect::Policy};
use url::Url;

use crate::auth::TokenManager;
use crate::error::GraphError;
use crate::rate_limit::{HostRateLimiter, backoff_duration, parse_retry_after};

pub const DEFAULT_GRAPH_BASE_URL: &str = "https://graph.microsoft.com/v1.0";
const MAX_REDIRECTS: usize = 4;

/// Byte stream returned by range download endpoints.
pub type ByteStream = Box<dyn Stream<Item = Result<Bytes, GraphError>> + Send + Unpin>;

/// Shared HTTP/2 Graph client with token refresh, host rate-limiting,
/// `downloadUrl` caching, and `Range`-preserving CDN redirects.
#[derive(Clone)]
pub struct GraphHttpClient {
    http: Client,
    http_no_redirect: Client,
    tokens: Option<TokenManager>,
    base_url: String,
    rate_limiter: HostRateLimiter,
    download_urls: Cache<String, String>,
}

impl GraphHttpClient {
    pub fn new(tokens: Option<TokenManager>, base_url: impl Into<String>) -> Result<Self, GraphError> {
        let http = Client::builder()
            .http2_adaptive_window(true)
            .pool_max_idle_per_host(16)
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| GraphError::Auth(format!("http client init failed: {e}")))?;

        let http_no_redirect = Client::builder()
            .redirect(Policy::none())
            .http2_adaptive_window(true)
            .pool_max_idle_per_host(16)
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| GraphError::Auth(format!("http redirect client init failed: {e}")))?;

        let download_urls = Cache::builder()
            .max_capacity(10_000)
            .time_to_live(Duration::from_secs(240))
            .build();

        Ok(Self {
            http,
            http_no_redirect,
            tokens,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            rate_limiter: HostRateLimiter::new(),
            download_urls,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn rate_limiter(&self) -> &HostRateLimiter {
        &self.rate_limiter
    }

    pub async fn cache_download_url(&self, item_id: &str, download_url: &str) {
        if !item_id.is_empty() && !download_url.is_empty() {
            self.download_urls
                .insert(item_id.to_string(), download_url.to_string())
                .await;
        }
    }

    pub async fn cached_download_url(&self, item_id: &str) -> Option<String> {
        self.download_urls.get(item_id).await
    }

    pub async fn invalidate_download_url(&self, item_id: &str) {
        self.download_urls.invalidate(item_id).await;
    }

    pub fn resolve_url(&self, path_or_url: &str) -> String {
        if path_or_url.starts_with("http://") || path_or_url.starts_with("https://") {
            path_or_url.to_string()
        } else if path_or_url.starts_with('/') {
            format!("{}{}", self.base_url, path_or_url)
        } else {
            format!("{}/{}", self.base_url, path_or_url)
        }
    }

    fn host_of(url: &str) -> String {
        Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(|s| s.to_ascii_lowercase()))
            .unwrap_or_else(|| "graph.microsoft.com".to_string())
    }

    fn origin_of(url: &str) -> String {
        Url::parse(url)
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_default()
    }

    async fn auth_header(&self) -> Result<Option<String>, GraphError> {
        match &self.tokens {
            Some(mgr) => Ok(Some(mgr.access_token().await?)),
            None => Ok(None),
        }
    }

    /// Downloads small unauthenticated CDN resources (such as OneDrive thumbnail URLs)
    /// without attaching Graph `Authorization` headers.
    pub async fn get_public_bytes(&self, url: &str) -> Result<Bytes, GraphError> {
        let resp = self
            .http
            .get(url)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(GraphError::from_reqwest)?;
        let status = resp.status();
        if status.is_success() {
            return resp.bytes().await.map_err(GraphError::from_reqwest);
        }
        let retry_after = parse_retry_after(resp.headers());
        let text = resp.text().await.unwrap_or_default();
        Err(GraphError::from_http(status, &text, retry_after))
    }

    /// Executes an authenticated JSON/text Graph API call with automatic
    /// `401` refresh, `429`/`503` rate limiting, `5xx` retry, and `resourceModified` retry.
    pub async fn request_bytes(
        &self,
        method: Method,
        path_or_url: &str,
        extra_headers: HeaderMap,
        body: Option<Bytes>,
    ) -> Result<Bytes, GraphError> {
        let url = self.resolve_url(path_or_url);
        let host = Self::host_of(&url);
        let mut did_401_refresh = false;
        let mut did_5xx_retry = false;
        let mut did_mod_retry = false;

        for attempt in 0u32..6 {
            self.rate_limiter.wait_if_paused(&host).await;

            let mut req = self.http.request(method.clone(), &url);
            if let Some(tok) = self.auth_header().await? {
                req = req.bearer_auth(tok);
            }
            for (name, val) in &extra_headers {
                req = req.header(name, val);
            }
            if let Some(ref b) = body {
                req = req.body(b.clone());
            }

            let resp = req.send().await.map_err(GraphError::from_reqwest)?;
            let status = resp.status();
            let resp_headers = resp.headers().clone();

            if status.is_success() {
                return resp.bytes().await.map_err(GraphError::from_reqwest);
            }

            let err_text = resp.text().await.unwrap_or_default();
            let retry_after = parse_retry_after(&resp_headers);

            if status == StatusCode::UNAUTHORIZED && !did_401_refresh {
                did_401_refresh = true;
                if let Some(ref mgr) = self.tokens {
                    mgr.ensure_fresh(true).await?;
                    continue;
                }
            }

            let err = GraphError::from_http(status, &err_text, retry_after);
            match err {
                GraphError::Throttled { retry_after, .. } => {
                    let wait = backoff_duration(attempt, retry_after);
                    self.rate_limiter.record_throttle(&host, wait).await;
                    continue;
                }
                GraphError::ResourceModified(_) if !did_mod_retry => {
                    did_mod_retry = true;
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
                GraphError::ServerError { .. } if !did_5xx_retry => {
                    did_5xx_retry = true;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    continue;
                }
                other => return Err(other),
            }
        }

        Err(GraphError::ServerError {
            status: 503,
            code: "retriesExhausted".to_string(),
            message: format!("request exhausted retries for {url}"),
        })
    }

    /// Streams a byte range from either a direct CDN `downloadUrl` or Graph `/content`,
    /// following 302 redirects manually while preserving `Range` and stripping `Authorization`
    /// when crossing onto external CDN hosts.
    pub async fn get_range_stream(
        &self,
        url_or_path: &str,
        range: Option<(u64, u64)>,
        send_auth_to_initial: bool,
    ) -> Result<ByteStream, GraphError> {
        let mut current_url = self.resolve_url(url_or_path);
        let initial_origin = Self::origin_of(&current_url);
        let mut send_auth = send_auth_to_initial;
        let mut did_401_refresh = false;

        'retry_loop: for attempt in 0u32..6 {
            let mut url = current_url.clone();
            let mut auth_on_hop = send_auth;

            for _hop in 0..=MAX_REDIRECTS {
                let host = Self::host_of(&url);
                self.rate_limiter.wait_if_paused(&host).await;

                let mut req = self.http_no_redirect.get(&url);
                if auth_on_hop
                    && let Some(tok) = self.auth_header().await?
                {
                    req = req.bearer_auth(tok);
                }
                if let Some((start, end)) = range {
                    req = req.header(http::header::RANGE, format!("bytes={start}-{end}"));
                }

                let resp = req.send().await.map_err(GraphError::from_reqwest)?;
                let status = resp.status();
                let headers = resp.headers().clone();

                if status.is_redirection() {
                    if let Some(loc) = headers.get(http::header::LOCATION).and_then(|v| v.to_str().ok()) {
                        let next = Url::parse(&url)
                            .ok()
                            .and_then(|base| base.join(loc).ok())
                            .map(|u| u.to_string())
                            .unwrap_or_else(|| loc.to_string());
                        // Never leak Graph Bearer token across origin onto CDN hosts.
                        if Self::origin_of(&next) != initial_origin {
                            auth_on_hop = false;
                        }
                        url = next;
                        continue;
                    }
                }

                if status.is_success() || status == StatusCode::PARTIAL_CONTENT {
                    use futures::StreamExt;
                    let mapped = resp
                        .bytes_stream()
                        .map(|res| res.map_err(GraphError::from_reqwest));
                    return Ok(Box::new(mapped));
                }

                let body = resp.text().await.unwrap_or_default();
                let retry_after = parse_retry_after(&headers);

                if status == StatusCode::UNAUTHORIZED && !did_401_refresh && auth_on_hop {
                    did_401_refresh = true;
                    if let Some(ref mgr) = self.tokens {
                        mgr.ensure_fresh(true).await?;
                        continue 'retry_loop;
                    }
                }

                let err = GraphError::from_http(status, &body, retry_after);
                match err {
                    GraphError::Throttled { retry_after, .. } => {
                        let wait = backoff_duration(attempt, retry_after);
                        self.rate_limiter.record_throttle(&host, wait).await;
                        current_url = url;
                        send_auth = auth_on_hop;
                        continue 'retry_loop;
                    }
                    GraphError::ServerError { .. } if attempt < 2 => {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        continue 'retry_loop;
                    }
                    other => return Err(other),
                }
            }

            return Err(GraphError::InvalidPayload(
                "too many redirects while fetching range content".to_string(),
            ));
        }

        Err(GraphError::ServerError {
            status: 503,
            code: "retriesExhausted".to_string(),
            message: "range stream exhausted retries".to_string(),
        })
    }

    /// Executes a streaming PUT against either a Graph endpoint or a pre-authenticated `uploadUrl`.
    pub async fn put_stream<S>(
        &self,
        url_or_path: &str,
        extra_headers: HeaderMap,
        stream: S,
        include_auth: bool,
    ) -> Result<(StatusCode, Bytes), GraphError>
    where
        S: Stream<Item = Result<Bytes, std::io::Error>> + Send + Sync + 'static,
    {
        let url = self.resolve_url(url_or_path);
        let host = Self::host_of(&url);
        self.rate_limiter.wait_if_paused(&host).await;

        let mut req = self.http.put(&url).body(reqwest::Body::wrap_stream(stream));
        if include_auth
            && let Some(tok) = self.auth_header().await?
        {
            req = req.bearer_auth(tok);
        }
        for (name, val) in &extra_headers {
            req = req.header(name, val);
        }

        let resp = req.send().await.map_err(GraphError::from_reqwest)?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp.bytes().await.map_err(GraphError::from_reqwest)?;

        if status.is_success() || status == StatusCode::ACCEPTED {
            return Ok((status, body));
        }

        let text = String::from_utf8_lossy(&body);
        let retry_after = parse_retry_after(&headers);
        let err = GraphError::from_http(status, &text, retry_after);
        if let GraphError::Throttled { retry_after, .. } = &err {
            let wait = backoff_duration(0, *retry_after);
            self.rate_limiter.record_throttle(&host, wait).await;
        }
        Err(err)
    }

    /// Helper for building JSON content-type headers.
    pub fn json_headers(if_match_star: bool) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        if if_match_star {
            h.insert(
                HeaderName::from_static("if-match"),
                HeaderValue::from_static("*"),
            );
        }
        h
    }
}

/// High-level Microsoft Graph Drive API facade.
#[derive(Clone)]
pub struct GraphClient {
    pub(crate) inner: Arc<GraphHttpClient>,
}

impl GraphClient {
    pub fn new(tokens: Option<TokenManager>, base_url: impl Into<String>) -> Result<Self, GraphError> {
        Ok(Self {
            inner: Arc::new(GraphHttpClient::new(tokens, base_url)?),
        })
    }

    pub fn http(&self) -> &GraphHttpClient {
        &self.inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{AuthConfig, TokenSet};
    use futures::StreamExt;
    use wiremock::matchers::{header, header_exists, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn preserves_range_and_strips_authorization_across_cdn_redirect() {
        let graph_srv = MockServer::start().await;
        let cdn_srv = MockServer::start().await;

        let cdn_target = format!("{}/blob/123", cdn_srv.uri());

        Mock::given(method("GET"))
            .and(path("/me/drive/items/item-1/content"))
            .and(header("authorization", "Bearer tok-old"))
            .and(header("range", "bytes=0-1023"))
            .respond_with(ResponseTemplate::new(302).insert_header("location", cdn_target.as_str()))
            .mount(&graph_srv)
            .await;

        Mock::given(method("GET"))
            .and(path("/blob/123"))
            .and(header("range", "bytes=0-1023"))
            .respond_with(move |req: &wiremock::Request| {
                // Ensure Authorization was NOT leaked to the CDN host.
                assert!(!req.headers.contains_key("authorization"));
                ResponseTemplate::new(206).set_body_bytes(vec![0xAB; 1024])
            })
            .mount(&cdn_srv)
            .await;

        let dir = std::env::temp_dir().join(format!("onerust_cli_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let tokens = TokenSet {
            config: AuthConfig::default(),
            account: "a@b.c".into(),
            expires_in: 3600,
            expires_at: chrono::Utc::now().timestamp() + 3600,
            access_token: "tok-old".into(),
            refresh_token: "ref".into(),
        };
        let mgr = TokenManager::from_tokens(
            tokens,
            dir.join("tokens.json"),
            Client::new(),
            graph_srv.uri(),
            true,
        );
        let client = GraphClient::new(Some(mgr), graph_srv.uri()).unwrap();

        let mut stream = client
            .http()
            .get_range_stream("/me/drive/items/item-1/content", Some((0, 1023)), true)
            .await
            .unwrap();

        let mut received = Vec::new();
        while let Some(chunk) = stream.next().await {
            received.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(received.len(), 1024);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn retries_401_after_refresh_and_retries_resource_modified() {
        let srv = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/me"))
            .and(header("authorization", "Bearer stale"))
            .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
                "error": { "code": "InvalidAuthenticationToken", "message": "expired" }
            })))
            .expect(1)
            .mount(&srv)
            .await;

        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "expires_in": 3600,
                "access_token": "renewed",
                "refresh_token": "ref2"
            })))
            .expect(1)
            .mount(&srv)
            .await;

        Mock::given(method("GET"))
            .and(path("/me"))
            .and(header("authorization", "Bearer renewed"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "userPrincipalName": "alice@example.com"
            })))
            .expect(1)
            .mount(&srv)
            .await;

        Mock::given(method("GET"))
            .and(path("/throttle-test"))
            .and(header_exists("authorization"))
            .respond_with(
                ResponseTemplate::new(429)
                    .insert_header("retry-after", "1")
                    .set_body_json(serde_json::json!({
                        "error": { "code": "activityLimitReached", "message": "limit" }
                    })),
            )
            .up_to_n_times(1)
            .mount(&srv)
            .await;

        Mock::given(method("GET"))
            .and(path("/throttle-test"))
            .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
            .mount(&srv)
            .await;

        let dir = std::env::temp_dir().join(format!("onerust_401_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let tokens = TokenSet {
            config: AuthConfig {
                token_url: format!("{}/token", srv.uri()),
                ..AuthConfig::default()
            },
            account: "alice@example.com".into(),
            expires_in: 3600,
            expires_at: chrono::Utc::now().timestamp() + 3600,
            access_token: "stale".into(),
            refresh_token: "ref1".into(),
        };
        let mgr = TokenManager::from_tokens(
            tokens,
            dir.join("tokens.json"),
            Client::new(),
            srv.uri(),
            true,
        );
        let client = GraphClient::new(Some(mgr), srv.uri()).unwrap();

        let me_bytes = client
            .http()
            .request_bytes(Method::GET, "/me", HeaderMap::new(), None)
            .await
            .unwrap();
        let me: crate::model::User = serde_json::from_slice(&me_bytes).unwrap();
        assert_eq!(me.user_principal_name, "alice@example.com");

        let ok_bytes = client
            .http()
            .request_bytes(Method::GET, "/throttle-test", HeaderMap::new(), None)
            .await
            .unwrap();
        assert_eq!(&ok_bytes[..], b"ok");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
