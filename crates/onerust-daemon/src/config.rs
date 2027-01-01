use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use anyhow::{Context, Result};
use directories::BaseDirs;
use onerust_cache::CacheConfig;
use onerust_graph::AuthConfig;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CacheSection {
    #[serde(rename = "maxBytes", default = "default_max_bytes")]
    pub max_bytes: u64,
    #[serde(rename = "chunkSizeKiB", default = "default_chunk_size_kib")]
    pub chunk_size_kib: u64,
}

fn default_max_bytes() -> u64 {
    10 * 1024 * 1024 * 1024
}

fn default_chunk_size_kib() -> u64 {
    256
}

impl Default for CacheSection {
    fn default() -> Self {
        Self {
            max_bytes: default_max_bytes(),
            chunk_size_kib: default_chunk_size_kib(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NetworkSection {
    #[serde(rename = "maxConcurrentDownloads", default = "default_max_concurrent_downloads")]
    pub max_concurrent_downloads: usize,
    #[serde(rename = "maxReadAheadChunks", default = "default_max_readahead_chunks")]
    pub max_readahead_chunks: usize,
}

fn default_max_concurrent_downloads() -> usize {
    12
}

fn default_max_readahead_chunks() -> usize {
    16
}

impl Default for NetworkSection {
    fn default() -> Self {
        Self {
            max_concurrent_downloads: default_max_concurrent_downloads(),
            max_readahead_chunks: default_max_readahead_chunks(),
        }
    }
}

/// YAML config stored at `~/.config/onerust/config.yml`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppConfig {
    #[serde(rename = "cacheDir", default = "default_cache_dir_string")]
    pub cache_dir: String,
    #[serde(default = "default_log_level")]
    pub log: String,
    #[serde(default = "default_notifications_enabled")]
    pub notifications: bool,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub cache: CacheSection,
    #[serde(default)]
    pub network: NetworkSection,
}

fn default_cache_dir_string() -> String {
    default_cache_dir().to_string_lossy().into_owned()
}

fn default_log_level() -> String {
    "info".to_string()
}

fn default_notifications_enabled() -> bool {
    true
}

fn default_language() -> String {
    "en".to_string()
}

pub fn normalize_language(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "id" | "id-id" | "indonesian" | "indonesia" | "bahasa" => "id".to_string(),
        _ => "en".to_string(),
    }
}

pub fn normalize_log_level(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "trace" => "trace".to_string(),
        "debug" => "debug".to_string(),
        "warn" | "warning" => "warn".to_string(),
        "error" => "error".to_string(),
        _ => "info".to_string(),
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            cache_dir: default_cache_dir_string(),
            log: default_log_level(),
            notifications: default_notifications_enabled(),
            language: default_language(),
            auth: AuthConfig::default(),
            cache: CacheSection::default(),
            network: NetworkSection::default(),
        }
    }
}

impl AppConfig {
    pub fn resolved_cache_dir(&self) -> PathBuf {
        expand_tilde(&self.cache_dir)
    }

    pub fn to_cache_config(&self, mount_cache_dir: PathBuf) -> CacheConfig {
        let mut cfg = CacheConfig::for_dir(mount_cache_dir);
        cfg.max_cache_bytes = self.cache.max_bytes;
        cfg.chunk_size_bytes = self.cache.chunk_size_kib.clamp(64, 4096) * 1024;
        cfg.max_concurrent_downloads = self.network.max_concurrent_downloads.max(2);
        cfg.max_readahead_chunks = self.network.max_readahead_chunks;
        cfg
    }

    pub fn load_or_init(path: &Path) -> Result<Self> {
        if !path.exists() {
            let cfg = Self::default();
            cfg.save(path)?;
            return Ok(cfg);
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read config at {}", path.display()))?;
        let mut cfg: Self = serde_yaml_ng::from_str(&raw)
            .with_context(|| format!("invalid YAML config at {}", path.display()))?;
        if cfg.cache_dir.trim().is_empty() {
            cfg.cache_dir = default_cache_dir_string();
        }
        cfg.log = normalize_log_level(&cfg.log);
        cfg.language = normalize_language(&cfg.language);
        cfg.auth = cfg.auth.with_defaults();
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
        let yaml = serde_yaml_ng::to_string(self)?;
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(yaml.as_bytes())?;
        file.sync_all()?;
        Ok(())
    }
}

pub fn default_config_path() -> PathBuf {
    if let Some(dirs) = BaseDirs::new() {
        return dirs.config_dir().join("onerust").join("config.yml");
    }
    PathBuf::from(".config/onerust/config.yml")
}

pub fn default_cache_dir() -> PathBuf {
    if let Some(dirs) = BaseDirs::new() {
        return dirs.cache_dir().join("onerust");
    }
    PathBuf::from(".cache/onerust")
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~"
        && let Some(dirs) = BaseDirs::new()
    {
        return dirs.home_dir().to_path_buf();
    }
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(dirs) = BaseDirs::new()
    {
        return dirs.home_dir().join(rest);
    }
    PathBuf::from(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn loads_legacy_upstream_yaml_without_new_sections_and_enforces_perms() {
        let dir = tempdir().unwrap();
        let cfg_dir = dir.path().join("onerust");
        let cfg_path = cfg_dir.join("config.yml");

        // Verify fresh creation sets 0700 dir and 0600 file.
        let created = AppConfig::load_or_init(&cfg_path).unwrap();
        assert_eq!(created.log, "info");
        assert_eq!(created.language, "en");
        assert_eq!(fs::metadata(&cfg_dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777, 0o600);

        // Verify upstream YAML without `cache`, `network`, or `language` deserializes cleanly.
        let legacy_yaml = "cacheDir: ~/my-cache\nlog: bogus-level\nlanguage: Indonesia\nauth:\n  clientID: custom-id\n";
        fs::write(&cfg_path, legacy_yaml).unwrap();
        let loaded = AppConfig::load_or_init(&cfg_path).unwrap();
        assert_eq!(loaded.log, "info");
        assert_eq!(loaded.language, "id");
        assert_eq!(loaded.auth.client_id, "custom-id");
        assert_eq!(loaded.cache.chunk_size_kib, 256);
        assert_eq!(loaded.network.max_concurrent_downloads, 12);
        assert!(loaded.resolved_cache_dir().ends_with("my-cache"));
    }
}
