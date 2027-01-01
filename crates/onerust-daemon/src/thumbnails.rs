use std::ffi::{CString, c_char, c_int, c_uchar};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use directories::BaseDirs;
use onerust_cache::{CacheEngine, ThumbnailJob};
use onerust_graph::GraphClient;
use tokio::sync::Semaphore;
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;
use tracing::{debug, trace};
use url::Url;

unsafe extern "C" {
    fn onerust_save_freedesktop_thumb(
        raw: *const c_uchar,
        len: usize,
        uri: *const c_char,
        mtime_str: *const c_char,
        size_str: *const c_char,
        normal_out: *const c_char,
        large_out: *const c_char,
    ) -> c_int;

    fn onerust_md5_hex(input: *const c_char, out_buf: *mut c_char, out_cap: usize) -> c_int;
}

pub fn md5_hex(input: &str) -> Option<String> {
    let c_in = CString::new(input).ok()?;
    let mut buf = vec![0u8; 33];
    let rc = unsafe { onerust_md5_hex(c_in.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return None;
    }
    let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8(buf[..nul].to_vec()).ok()
}

pub fn freedesktop_thumb_paths(base_thumb_dir: &Path, abs_file_path: &Path) -> Option<(String, PathBuf, PathBuf)> {
    let uri = Url::from_file_path(abs_file_path).ok()?.to_string();
    let hash = md5_hex(&uri)?;
    let normal = base_thumb_dir.join("normal").join(format!("{hash}.png"));
    let large = base_thumb_dir.join("large").join(format!("{hash}.png"));
    Some((uri, normal, large))
}

pub fn save_freedesktop_thumb(
    raw_bytes: &[u8],
    uri: &str,
    mtime: i64,
    size: u64,
    normal_out: &Path,
    large_out: Option<&Path>,
) -> bool {
    if raw_bytes.is_empty() {
        return false;
    }
    let Ok(c_uri) = CString::new(uri) else {
        return false;
    };
    let Ok(c_mtime) = CString::new(mtime.to_string()) else {
        return false;
    };
    let Ok(c_size) = CString::new(size.to_string()) else {
        return false;
    };
    let Ok(c_normal) = CString::new(normal_out.to_string_lossy().as_ref()) else {
        return false;
    };
    let c_large = large_out.and_then(|p| CString::new(p.to_string_lossy().as_ref()).ok());
    let empty_c = CString::new("").unwrap();
    let rc = unsafe {
        onerust_save_freedesktop_thumb(
            raw_bytes.as_ptr(),
            raw_bytes.len(),
            c_uri.as_ptr(),
            c_mtime.as_ptr(),
            c_size.as_ptr(),
            c_normal.as_ptr(),
            c_large.as_ref().map_or(empty_c.as_ptr(), |c| c.as_ptr()),
        )
    };
    rc == 0
}

fn default_thumbnails_dir() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("thumbnails"));
    }
    BaseDirs::new().map(|b| b.home_dir().join(".cache/thumbnails"))
}

fn png_has_matching_thumb_meta(path: &Path, expected_mtime: i64, expected_size: u64) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    let mtime_needle = format!("Thumb::MTime\0{expected_mtime}");
    let size_needle = format!("Thumb::Size\0{expected_size}");
    bytes.windows(mtime_needle.len()).any(|w| w == mtime_needle.as_bytes())
        && bytes.windows(size_needle.len()).any(|w| w == size_needle.as_bytes())
}

/// Background worker fetching small cloud thumbnails from Microsoft Graph (`/thumbnails`)
/// into `~/.cache/thumbnails/{normal,large}/` without downloading the actual file contents.
pub fn spawn_thumbnail_prefetcher(
    engine: Arc<CacheEngine>,
    mountpoint: PathBuf,
    graph: GraphClient,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Some(thumb_dir) = default_thumbnails_dir() else {
            return;
        };
        let mut rx = engine.subscribe_thumbnails();
        let sem = Arc::new(Semaphore::new(4));

        loop {
            let job: ThumbnailJob = tokio::select! {
                _ = cancel.cancelled() => break,
                res = rx.recv() => match res {
                    Ok(job) => job,
                    Err(RecvError::Lagged(n)) => {
                        debug!(missed = n, "thumbnail prefetcher lagged");
                        continue;
                    }
                    Err(RecvError::Closed) => break,
                }
            };

            let Some(rel_path) = engine.relative_path_for_id(&job.item_id) else {
                continue;
            };
            let abs_path = mountpoint.join(rel_path);
            let Some((uri, normal_path, large_path)) =
                freedesktop_thumb_paths(&thumb_dir, &abs_path)
            else {
                continue;
            };

            if png_has_matching_thumb_meta(&normal_path, job.mtime, job.size) {
                continue;
            }

            let Some(url) = job.large_url.or(job.medium_url) else {
                continue;
            };

            let graph_c = graph.clone();
            let sem_c = Arc::clone(&sem);
            let cancel_c = cancel.clone();
            tokio::spawn(async move {
                let Ok(_permit) = sem_c.acquire().await else {
                    return;
                };
                if cancel_c.is_cancelled() {
                    return;
                }
                match graph_c.fetch_thumbnail_bytes(&url).await {
                    Ok(bytes) if !bytes.is_empty() => {
                        let ok = tokio::task::spawn_blocking(move || {
                            save_freedesktop_thumb(
                                &bytes,
                                &uri,
                                job.mtime,
                                job.size,
                                &normal_path,
                                Some(&large_path),
                            )
                        })
                        .await
                        .unwrap_or(false);
                        trace!(file = %job.name, ok, "saved cloud thumbnail");
                    }
                    Ok(_) => {}
                    Err(err) => {
                        trace!(file = %job.name, ?err, "cloud thumbnail fetch skipped");
                    }
                }
            });
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn converts_image_bytes_into_freedesktop_png_with_thumb_metadata() {
        let dir = tempdir().unwrap();
        // Minimal valid 1x1 RGB PNG bytes
        let tiny_png: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let sample_file = Path::new("/tmp/Folder Test/foto libur.jpg");
        let (uri, normal, large) = freedesktop_thumb_paths(dir.path(), sample_file).unwrap();
        assert_eq!(uri, "file:///tmp/Folder%20Test/foto%20libur.jpg");

        let ok = save_freedesktop_thumb(tiny_png, &uri, 1_700_000_123, 45_678, &normal, Some(&large));
        assert!(ok);
        assert!(normal.exists());
        assert!(large.exists());
        assert!(png_has_matching_thumb_meta(&normal, 1_700_000_123, 45_678));
    }
}
