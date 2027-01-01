//! Mount orchestration, YAML config, systemd D-Bus integration, and telemetry.

pub mod config;
pub mod daemon;
pub mod status;
pub mod systemd;
pub mod telemetry;
pub mod thumbnails;

pub use config::{
    AppConfig, default_cache_dir, default_config_path, normalize_language, normalize_log_level,
};
pub use daemon::{RunOptions, ensure_xdg_volume_info, mount_cache_dir_for, run_daemon, validate_empty_mountpoint};
pub use status::{
    MountStatusReport, is_pid_alive, parse_xdg_volume_name, read_account_from_tokens,
    read_cached_xdg_volume_name, read_mount_status, read_xdg_volume_name, spawn_status_reporter,
    write_xdg_volume_info_file,
};
pub use systemd::{SystemdClient, systemd_escape_path, systemd_unescape_path, unit_name_for_escaped};
pub use telemetry::init_tracing;
pub use thumbnails::{freedesktop_thumb_paths, save_freedesktop_thumb, spawn_thumbnail_prefetcher};
