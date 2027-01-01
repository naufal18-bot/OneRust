use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use anyhow::{Context, Result, bail};
use clap::Parser;
use onerust_daemon::{AppConfig, RunOptions, default_config_path, init_tracing, run_daemon};

#[derive(Debug, Parser)]
#[command(
    name = "onerust",
    about = "OneRust — On-demand OneDrive FUSE3 client",
    disable_version_flag = true
)]
struct Cli {
    /// Authenticate and write auth_tokens.json without mounting
    #[arg(short = 'a', long = "auth-only")]
    auth_only: bool,

    /// Disable opening browser and prompt for redirect URL in terminal
    #[arg(short = 'n', long = "no-browser")]
    no_browser: bool,

    /// Path to YAML configuration file
    #[arg(short = 'f', long = "config-file")]
    config_file: Option<PathBuf>,

    /// Override log level (fatal, error, warn, info, debug, trace)
    #[arg(short = 'l', long = "log")]
    log: Option<String>,

    /// Override cache directory
    #[arg(short = 'c', long = "cache-dir")]
    cache_dir: Option<PathBuf>,

    /// Delete the local cache directory and exit
    #[arg(short = 'w', long = "wipe-cache")]
    wipe_cache: bool,

    /// Download and pin one or more files/folders for offline use
    #[arg(long = "pin", num_args = 1..)]
    pin: Vec<PathBuf>,

    /// Dehydrate one or more files/folders back to cloud-only placeholders
    #[arg(long = "dehydrate", num_args = 1..)]
    dehydrate: Vec<PathBuf>,

    /// Enable verbose FUSE debug logging
    #[arg(short = 'd', long = "debug")]
    debug: bool,

    /// Print version information and exit
    #[arg(short = 'v', long = "version")]
    version: bool,

    /// Directory mountpoint
    mountpoint: Option<PathBuf>,
}

fn set_fuse_xattr(path: &Path, name: &str, value: &[u8]) -> Result<()> {
    let c_path = CString::new(path.as_os_str().as_bytes())
        .with_context(|| format!("invalid path {}", path.display()))?;
    let c_name = CString::new(name)?;
    let rc = unsafe {
        libc::lsetxattr(
            c_path.as_ptr(),
            c_name.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error()).with_context(|| {
            format!("gagal mengatur atribut {name} pada {}", path.display())
        });
    }
    Ok(())
}

fn collect_target_files(root: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let meta = std::fs::symlink_metadata(root)
        .with_context(|| format!("tidak dapat mengakses {}", root.display()))?;
    if meta.is_file() {
        out.push(root.to_path_buf());
        return Ok(());
    }
    if meta.is_dir() {
        for entry in std::fs::read_dir(root)? {
            let entry = entry?;
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && name.starts_with('.')
            {
                continue;
            }
            collect_target_files(&path, out)?;
        }
    }
    Ok(())
}

fn apply_offline_xattr(targets: &[PathBuf], attr_name: &str, value: &[u8], action_label: &str) -> Result<()> {
    let mut files = Vec::new();
    for target in targets {
        collect_target_files(target, &mut files)?;
    }
    if files.is_empty() {
        bail!("Tidak ada file yang ditemukan untuk {action_label}.");
    }
    for file in &files {
        set_fuse_xattr(file, attr_name, value)?;
        println!("{action_label}: {}", file.display());
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    if cli.version {
        println!("onerust v{}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    if !cli.pin.is_empty() {
        return apply_offline_xattr(&cli.pin, "user.onerust.pinned", b"1", "Offline pinned");
    }
    if !cli.dehydrate.is_empty() {
        return apply_offline_xattr(
            &cli.dehydrate,
            "user.onerust.dehydrate",
            b"1",
            "Cloud-only dehydrated",
        );
    }

    let cfg_path = cli.config_file.unwrap_or_else(default_config_path);
    let mut config = AppConfig::load_or_init(&cfg_path)?;

    if let Some(ref cdir) = cli.cache_dir {
        config.cache_dir = cdir.to_string_lossy().into_owned();
    }
    if let Some(ref lvl) = cli.log {
        config.log = lvl.clone();
    }

    init_tracing(&config.log);

    run_daemon(RunOptions {
        mountpoint: cli.mountpoint,
        config,
        auth_only: cli.auth_only,
        no_browser: cli.no_browser,
        wipe_cache: cli.wipe_cache,
        debug: cli.debug,
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_parity_cli_flags() {
        let cli = Cli::try_parse_from([
            "onerust",
            "-a",
            "-n",
            "-f",
            "/tmp/cfg.yml",
            "-l",
            "trace",
            "-c",
            "/tmp/cache",
            "-d",
            "/tmp/mnt",
        ])
        .unwrap();

        assert!(cli.auth_only);
        assert!(cli.no_browser);
        assert_eq!(cli.config_file.unwrap(), PathBuf::from("/tmp/cfg.yml"));
        assert_eq!(cli.log.as_deref(), Some("trace"));
        assert_eq!(cli.cache_dir.unwrap(), PathBuf::from("/tmp/cache"));
        assert!(cli.debug);
        assert_eq!(cli.mountpoint.unwrap(), PathBuf::from("/tmp/mnt"));

        let wipe = Cli::try_parse_from(["onerust", "--wipe-cache"]).unwrap();
        assert!(wipe.wipe_cache);
    }
}
