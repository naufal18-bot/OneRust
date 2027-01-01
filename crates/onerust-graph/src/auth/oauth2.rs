use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use rand::RngCore;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use url::Url;

use crate::error::GraphError;
use crate::model::User;

pub const DEFAULT_CLIENT_ID: &str = "3470c3fa-bc10-45ab-a0a9-2d30836485d1";
pub const DEFAULT_CODE_URL: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/authorize";
pub const DEFAULT_TOKEN_URL: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/token";
pub const DEFAULT_REDIRECT_URL: &str = "https://login.live.com/oauth20_desktop.srf";
pub const DEFAULT_SCOPES: &str = "user.read files.readwrite.all offline_access";

/// OAuth2 client configuration (matches `auth` block in `config.yml` and `auth_tokens.json`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuthConfig {
    #[serde(rename = "clientID", default = "default_client_id")]
    pub client_id: String,
    #[serde(rename = "codeURL", default = "default_code_url")]
    pub code_url: String,
    #[serde(rename = "tokenURL", default = "default_token_url")]
    pub token_url: String,
    #[serde(rename = "redirectURL", default = "default_redirect_url")]
    pub redirect_url: String,
}

fn default_client_id() -> String {
    DEFAULT_CLIENT_ID.to_string()
}
fn default_code_url() -> String {
    DEFAULT_CODE_URL.to_string()
}
fn default_token_url() -> String {
    DEFAULT_TOKEN_URL.to_string()
}
fn default_redirect_url() -> String {
    DEFAULT_REDIRECT_URL.to_string()
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            client_id: DEFAULT_CLIENT_ID.to_string(),
            code_url: DEFAULT_CODE_URL.to_string(),
            token_url: DEFAULT_TOKEN_URL.to_string(),
            redirect_url: DEFAULT_REDIRECT_URL.to_string(),
        }
    }
}

impl AuthConfig {
    pub fn with_defaults(mut self) -> Self {
        if self.client_id.trim().is_empty() {
            self.client_id = DEFAULT_CLIENT_ID.to_string();
        }
        if self.code_url.trim().is_empty() {
            self.code_url = DEFAULT_CODE_URL.to_string();
        }
        if self.token_url.trim().is_empty() {
            self.token_url = DEFAULT_TOKEN_URL.to_string();
        }
        if self.redirect_url.trim().is_empty() {
            self.redirect_url = DEFAULT_REDIRECT_URL.to_string();
        }
        self
    }

    pub fn is_loopback_redirect(&self) -> bool {
        Url::parse(&self.redirect_url)
            .ok()
            .and_then(|u| u.host_str().map(|h| h == "127.0.0.1" || h == "localhost"))
            .unwrap_or(false)
    }
}

/// Persisted OAuth2 token payload stored in `auth_tokens.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TokenSet {
    #[serde(default)]
    pub config: AuthConfig,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub expires_in: i64,
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
}

impl TokenSet {
    pub fn is_expired(&self) -> bool {
        // Refresh 60 seconds early to avoid race conditions at token boundary.
        self.expires_at <= Utc::now().timestamp() + 60
    }

    pub fn load_from_file(path: &Path) -> Result<Self, GraphError> {
        let raw = fs::read_to_string(path)?;
        serde_json::from_str(&raw)
            .map_err(|e| GraphError::Auth(format!("invalid auth_tokens.json: {e}")))
    }

    pub fn save_to_file(&self, path: &Path) -> Result<(), GraphError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let payload = serde_json::to_vec_pretty(self)
            .map_err(|e| GraphError::Auth(format!("serialize token failed: {e}")))?;

        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        fs::rename(tmp, path)?;
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
struct OAuthTokenResponse {
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    expires_at: i64,
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_description: String,
}

/// Manages access tokens with singleflight refresh and `0600` persistence.
#[derive(Debug, Clone)]
pub struct TokenManager {
    inner: Arc<Mutex<TokenSet>>,
    token_path: PathBuf,
    http: Client,
    headless: bool,
}

impl TokenManager {
    pub fn from_tokens(
        tokens: TokenSet,
        token_path: PathBuf,
        http: Client,
        _graph_base_url: String,
        headless: bool,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(tokens)),
            token_path,
            http,
            headless,
        }
    }

    /// Loads `auth_tokens.json` or runs interactive OAuth2 authentication if missing.
    pub async fn authenticate(
        config: AuthConfig,
        token_path: &Path,
        http: Client,
        graph_base_url: &str,
        headless: bool,
    ) -> Result<Self, GraphError> {
        let config = config.with_defaults();
        if token_path.exists() {
            let tokens = TokenSet::load_from_file(token_path)?;
            let mgr = Self::from_tokens(
                tokens,
                token_path.to_path_buf(),
                http,
                graph_base_url.to_string(),
                headless,
            );
            // Attempt refresh if expired; ignore offline errors so cached mode still works.
            if let Err(err) = mgr.ensure_fresh(false).await
                && !err.is_offline()
            {
                return Err(err);
            }
            return Ok(mgr);
        }

        let tokens = acquire_new_tokens(&http, &config, graph_base_url, headless, None).await?;
        tokens.save_to_file(token_path)?;
        Ok(Self::from_tokens(
            tokens,
            token_path.to_path_buf(),
            http,
            graph_base_url.to_string(),
            headless,
        ))
    }

    /// Returns a current bearer token, refreshing atomically if expired.
    pub async fn access_token(&self) -> Result<String, GraphError> {
        {
            let guard = self.inner.lock().await;
            if !guard.access_token.is_empty() && !guard.is_expired() {
                return Ok(guard.access_token.clone());
            }
        }
        self.ensure_fresh(false).await?;
        let guard = self.inner.lock().await;
        Ok(guard.access_token.clone())
    }

    pub async fn account(&self) -> String {
        self.inner.lock().await.account.clone()
    }

    /// Forces or conditionally triggers a singleflight OAuth2 token refresh.
    pub async fn ensure_fresh(&self, force: bool) -> Result<String, GraphError> {
        let mut guard = self.inner.lock().await;
        if !force && !guard.access_token.is_empty() && !guard.is_expired() {
            return Ok(guard.access_token.clone());
        }
        if guard.refresh_token.is_empty() {
            return Err(GraphError::Auth("missing refresh_token".to_string()));
        }

        let params = [
            ("client_id", guard.config.client_id.as_str()),
            ("redirect_uri", guard.config.redirect_url.as_str()),
            ("refresh_token", guard.refresh_token.as_str()),
            ("grant_type", "refresh_token"),
        ];

        let resp = self
            .http
            .post(&guard.config.token_url)
            .form(&params)
            .send()
            .await
            .map_err(GraphError::from_reqwest)?;

        let status = resp.status();
        let body = resp.text().await.map_err(GraphError::from_reqwest)?;
        let parsed: OAuthTokenResponse = serde_json::from_str(&body).map_err(|e| {
            GraphError::InvalidPayload(format!("token refresh HTTP {status}: {e}"))
        })?;

        if !parsed.error.is_empty() || parsed.access_token.is_empty() {
            if force && !self.headless {
                return Err(GraphError::Unauthorized(format!(
                    "{}: {}",
                    parsed.error, parsed.error_description
                )));
            }
            return Err(GraphError::Auth(format!(
                "refresh failed ({}): {}",
                parsed.error, parsed.error_description
            )));
        }

        guard.access_token = parsed.access_token;
        if !parsed.refresh_token.is_empty() {
            guard.refresh_token = parsed.refresh_token;
        }
        if parsed.expires_in > 0 {
            guard.expires_in = parsed.expires_in;
        }
        guard.expires_at = if parsed.expires_at > 0 {
            parsed.expires_at
        } else {
            Utc::now().timestamp() + guard.expires_in.max(300)
        };
        guard.save_to_file(&self.token_path)?;
        Ok(guard.access_token.clone())
    }
}

/// Generates a cryptographically random PKCE verifier and S256 challenge.
pub fn generate_pkce_pair() -> (String, String) {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let verifier = URL_SAFE_NO_PAD.encode(bytes);
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(digest);
    (verifier, challenge)
}

/// Generates a cryptographically random OAuth2 CSRF `state` token.
pub fn generate_oauth_state() -> String {
    let mut bytes = [0u8; 24];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Builds the Microsoft OAuth2 authorization URL.
pub fn build_auth_url(config: &AuthConfig, pkce_challenge: Option<&str>) -> Result<String, GraphError> {
    build_auth_url_with_state(config, pkce_challenge, None)
}

/// Builds the Microsoft OAuth2 authorization URL with optional PKCE and CSRF `state`.
pub fn build_auth_url_with_state(
    config: &AuthConfig,
    pkce_challenge: Option<&str>,
    state: Option<&str>,
) -> Result<String, GraphError> {
    let mut url = Url::parse(&config.code_url)
        .map_err(|e| GraphError::Auth(format!("invalid codeURL: {e}")))?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("client_id", &config.client_id);
        q.append_pair("scope", DEFAULT_SCOPES);
        q.append_pair("response_type", "code");
        q.append_pair("redirect_uri", &config.redirect_url);
        if let Some(st) = state
            && !st.is_empty()
        {
            q.append_pair("state", st);
        }
        if let Some(challenge) = pkce_challenge {
            q.append_pair("code_challenge", challenge);
            q.append_pair("code_challenge_method", "S256");
        }
    }
    Ok(url.into())
}

/// Extracts `(?code, ?state)` from a redirected callback URL or raw query string.
pub fn parse_auth_callback(redirected_url: &str) -> Result<(String, Option<String>), GraphError> {
    let trimmed = redirected_url.trim();
    let parsed = Url::parse(trimmed).map_err(|e| {
        GraphError::Auth(format!("failed to parse redirect URL '{trimmed}': {e}"))
    })?;
    let mut code = None;
    let mut state = None;
    let mut oauth_err = None;
    let mut oauth_desc = None;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "code" if !v.is_empty() => code = Some(v.into_owned()),
            "state" if !v.is_empty() => state = Some(v.into_owned()),
            "error" if !v.is_empty() => oauth_err = Some(v.into_owned()),
            "error_description" if !v.is_empty() => oauth_desc = Some(v.into_owned()),
            _ => {}
        }
    }
    if let Some(err) = oauth_err {
        return Err(GraphError::Auth(format!(
            "OAuth2 authorization error ({err}): {}",
            oauth_desc.unwrap_or_default()
        )));
    }
    let code = code.ok_or_else(|| {
        GraphError::Auth("redirect URL did not contain an authorization 'code' parameter".to_string())
    })?;
    Ok((code, state))
}

/// Extracts `?code=` from a redirected callback URL or raw query string.
pub fn parse_auth_code(redirected_url: &str) -> Result<String, GraphError> {
    parse_auth_callback(redirected_url).map(|(code, _)| code)
}

/// Constant-length-safe OAuth2 CSRF `state` verification.
pub fn verify_oauth_state(expected: &str, received: Option<&str>) -> Result<(), GraphError> {
    let Some(got) = received else {
        return Err(GraphError::Auth(
            "missing OAuth2 'state' parameter — callback rejected".to_string(),
        ));
    };
    if expected.len() != got.len()
        || expected
            .bytes()
            .zip(got.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            != 0
    {
        return Err(GraphError::Auth(
            "OAuth2 'state' mismatch — possible CSRF callback rejected".to_string(),
        ));
    }
    Ok(())
}

async fn acquire_new_tokens(
    http: &Client,
    config: &AuthConfig,
    graph_base_url: &str,
    headless: bool,
    previous_account: Option<String>,
) -> Result<TokenSet, GraphError> {
    let mut effective_config = config.clone();
    let (auth_code, code_verifier) = if effective_config.is_loopback_redirect() {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let mut redir = Url::parse(&effective_config.redirect_url)
            .map_err(|e| GraphError::Auth(format!("invalid redirectURL: {e}")))?;
        redir.set_port(Some(port)).map_err(|_| GraphError::Auth("cannot set loopback port".into()))?;
        effective_config.redirect_url = redir.to_string();

        let (verifier, challenge) = generate_pkce_pair();
        let oauth_state = generate_oauth_state();
        let auth_url = build_auth_url_with_state(&effective_config, Some(&challenge), Some(&oauth_state))?;
        if !headless {
            let _ = open::that(&auth_url);
        }
        println!("Open this URL to authorize OneRust:\n{auth_url}\nWaiting for loopback callback on {redir} ...");
        let code = await_loopback_code(listener, Some(&oauth_state)).await?;
        (code, Some(verifier))
    } else {
        let oauth_state = generate_oauth_state();
        let auth_url = build_auth_url_with_state(&effective_config, None, Some(&oauth_state))?;
        let helper_code = if !headless && has_graphical_display() {
            match resolve_auth_helper() {
                Some(helper_path) => {
                    println!("Opening Microsoft OneDrive login window (OneRust)...");
                    match invoke_auth_helper(&helper_path, &auth_url, &effective_config.redirect_url).await {
                        Ok(code) => Some(code),
                        Err(err) => {
                            return Err(err);
                        }
                    }
                }
                None => None,
            }
        } else {
            None
        };

        if let Some(code) = helper_code {
            (code, None)
        } else {
            if !headless {
                let _ = open::that(&auth_url);
            }
            println!(
                "Visit the following URL in your browser to authorize OneDrive:\n{auth_url}\n\nPaste the final redirect URL here and press Enter:"
            );
            let input = tokio::task::spawn_blocking(|| {
                let mut line = String::new();
                io::stdin().lock().read_line(&mut line)?;
                Ok::<String, io::Error>(line)
            })
            .await
            .map_err(|e| GraphError::Auth(e.to_string()))??;
            let (code, recv_state) = parse_auth_callback(&input)?;
            if recv_state.is_some() {
                verify_oauth_state(&oauth_state, recv_state.as_deref())?;
            }
            (code, None)
        }
    };

    exchange_code(
        http,
        &effective_config,
        graph_base_url,
        &auth_code,
        code_verifier.as_deref(),
        previous_account,
    )
    .await
}

fn has_graphical_display() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

fn resolve_auth_helper() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("ONEDRIVE_AUTH_HELPER") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for name in ["onerust-auth"] {
            let sibling = dir.join(name);
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            for name in ["onerust-auth"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

async fn invoke_auth_helper(
    helper_path: &Path,
    auth_url: &str,
    redirect_prefix: &str,
) -> Result<String, GraphError> {
    let output = tokio::process::Command::new(helper_path)
        .arg("--auth-url")
        .arg(auth_url)
        .arg("--redirect-prefix")
        .arg(redirect_prefix)
        .output()
        .await
        .map_err(|e| GraphError::Auth(format!("failed to launch auth helper: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(GraphError::Auth(format!(
            "login popup did not complete: {}",
            stderr.trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_auth_code(&stdout)
}

async fn await_loopback_code(listener: TcpListener, expected_state: Option<&str>) -> Result<String, GraphError> {
    let (mut stream, _) = listener.accept().await?;
    let mut reader = BufReader::new(&mut stream);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).await?;
    let path = request_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| GraphError::Auth("malformed loopback HTTP request".to_string()))?;
    let full_url = format!("http://127.0.0.1{path}");
    let parsed = parse_auth_callback(&full_url).and_then(|(code, recv_state)| {
        if let Some(expected) = expected_state {
            verify_oauth_state(expected, recv_state.as_deref())?;
        }
        Ok(code)
    });
    match parsed {
        Ok(code) => {
            let body = "<html><body><h3>Authorization complete. You may close this tab.</h3></body></html>";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.flush().await;
            Ok(code)
        }
        Err(err) => {
            let body = "<html><body><h3>Authorization rejected (invalid state or callback).</h3></body></html>";
            let resp = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.flush().await;
            Err(err)
        }
    }
}

async fn exchange_code(
    http: &Client,
    config: &AuthConfig,
    graph_base_url: &str,
    code: &str,
    code_verifier: Option<&str>,
    previous_account: Option<String>,
) -> Result<TokenSet, GraphError> {
    let mut form: Vec<(&str, &str)> = vec![
        ("client_id", config.client_id.as_str()),
        ("redirect_uri", config.redirect_url.as_str()),
        ("code", code),
        ("grant_type", "authorization_code"),
    ];
    if let Some(verifier) = code_verifier {
        form.push(("code_verifier", verifier));
    }

    let resp = http
        .post(&config.token_url)
        .form(&form)
        .send()
        .await
        .map_err(GraphError::from_reqwest)?;
    let status = resp.status();
    let body = resp.text().await.map_err(GraphError::from_reqwest)?;
    let parsed: OAuthTokenResponse = serde_json::from_str(&body)
        .map_err(|e| GraphError::InvalidPayload(format!("token exchange HTTP {status}: {e}")))?;

    if !parsed.error.is_empty() || parsed.access_token.is_empty() || parsed.refresh_token.is_empty() {
        return Err(GraphError::Auth(format!(
            "token exchange failed ({}): {}",
            parsed.error, parsed.error_description
        )));
    }

    let expires_at = if parsed.expires_at > 0 {
        parsed.expires_at
    } else {
        Utc::now().timestamp() + parsed.expires_in.max(300)
    };

    let account = match previous_account {
        Some(acc) if !acc.is_empty() => acc,
        _ => fetch_account_upn(http, graph_base_url, &parsed.access_token)
            .await
            .unwrap_or_default(),
    };

    Ok(TokenSet {
        config: config.clone(),
        account,
        expires_in: parsed.expires_in,
        expires_at,
        access_token: parsed.access_token,
        refresh_token: parsed.refresh_token,
    })
}

async fn fetch_account_upn(
    http: &Client,
    graph_base_url: &str,
    access_token: &str,
) -> Result<String, GraphError> {
    let url = format!("{}/me", graph_base_url.trim_end_matches('/'));
    let resp = http
        .get(&url)
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(GraphError::from_reqwest)?;
    if !resp.status().is_success() {
        return Ok(String::new());
    }
    let user: User = resp
        .json()
        .await
        .map_err(|e| GraphError::InvalidPayload(e.to_string()))?;
    Ok(user.user_principal_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn auth_tokens_json_matches_upstream_fields_and_permissions() {
        let dir = std::env::temp_dir().join(format!("onerust_auth_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let token_file = dir.join("auth_tokens.json");

        let tokens = TokenSet {
            config: AuthConfig::default(),
            account: "user@example.com".to_string(),
            expires_in: 3600,
            expires_at: 1_900_000_000,
            access_token: "acc-123".to_string(),
            refresh_token: "ref-456".to_string(),
        };
        tokens.save_to_file(&token_file).unwrap();

        let mode = fs::metadata(&token_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let raw = fs::read_to_string(&token_file).unwrap();
        let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(json["config"]["clientID"], DEFAULT_CLIENT_ID);
        assert_eq!(json["account"], "user@example.com");
        assert_eq!(json["access_token"], "acc-123");
        assert_eq!(json["refresh_token"], "ref-456");

        let loaded = TokenSet::load_from_file(&token_file).unwrap();
        assert_eq!(loaded, tokens);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn singleflight_refresh_and_loopback_pkce_capture() {
        let server = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/token"))
            .and(body_string_contains("grant_type=refresh_token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "expires_in": 3600,
                "access_token": "fresh-access",
                "refresh_token": "fresh-refresh"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let dir = std::env::temp_dir().join(format!("onerust_sf_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let token_file = dir.join("auth_tokens.json");

        let expired = TokenSet {
            config: AuthConfig {
                token_url: format!("{}/token", server.uri()),
                ..AuthConfig::default()
            },
            account: "user@example.com".into(),
            expires_in: 3600,
            expires_at: 1, // expired
            access_token: "old-access".into(),
            refresh_token: "old-refresh".into(),
        };

        let mgr = Arc::new(TokenManager::from_tokens(
            expired,
            token_file,
            Client::new(),
            server.uri(),
            true,
        ));

        let mut handles = Vec::new();
        for _ in 0..8 {
            let m = Arc::clone(&mgr);
            handles.push(tokio::spawn(async move { m.access_token().await.unwrap() }));
        }
        for h in handles {
            assert_eq!(h.await.unwrap(), "fresh-access");
        }

        // Verify loopback capture + PKCE URL construction
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let cfg = AuthConfig {
            redirect_url: format!("http://127.0.0.1:{port}/callback"),
            ..AuthConfig::default()
        };
        let (_, challenge) = generate_pkce_pair();
        let state = generate_oauth_state();
        let url = build_auth_url_with_state(&cfg, Some(&challenge), Some(&state)).unwrap();
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("state="));

        // Reject CSRF state mismatch on loopback callback
        let bad_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bad_port = bad_listener.local_addr().unwrap().port();
        let bad_srv = tokio::spawn({
            let expected = state.clone();
            async move { await_loopback_code(bad_listener, Some(&expected)).await }
        });
        let client = Client::new();
        let _ = client
            .get(format!("http://127.0.0.1:{bad_port}/callback?code=AUTH_CODE_99&state=wrong-state"))
            .send()
            .await
            .unwrap();
        assert!(bad_srv.await.unwrap().is_err());

        let srv = tokio::spawn({
            let expected = state.clone();
            async move { await_loopback_code(listener, Some(&expected)).await }
        });
        let _ = client
            .get(format!(
                "http://127.0.0.1:{port}/callback?code=AUTH_CODE_99&state={state}"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(srv.await.unwrap().unwrap(), "AUTH_CODE_99");

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn invokes_auth_helper_binary_and_extracts_code() {
        let dir = std::env::temp_dir().join(format!("onerust_helper_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let script = dir.join("mock-auth-helper.sh");
        fs::write(
            &script,
            "#!/bin/sh\necho 'https://login.live.com/oauth20_desktop.srf?code=HELPER_CODE_777&lc=1057'\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let code = invoke_auth_helper(
            &script,
            "https://login.microsoftonline.com/common/oauth2/v2.0/authorize?client_id=x",
            DEFAULT_REDIRECT_URL,
        )
        .await
        .unwrap();
        assert_eq!(code, "HELPER_CODE_777");
        let _ = fs::remove_dir_all(&dir);
    }
}
