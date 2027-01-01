use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use dashmap::DashMap;
use moka::sync::Cache;
use tokio::sync::{Mutex, Notify};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DownloadPriority {
    P0Interactive = 0,
    P1Prefetch = 1,
    P2Bulk = 2,
}

const THUMBNAILER_PATTERNS: &[&str] = &[
    "thumbnail.so",
    "kio_thumbnail",
    "tumblerd",
    "tracker",
    "baloo",
    "glycin",
    "ffmpegthumbnail",
    "-thumbnailer",
    "bwrap",
    "kactivitymanagerd",
    "gvfsd",
    "pdftoppm",
    "mutool",
];

fn is_thumbnail_worker_proc(comm_l: &str, cmd_l: &str) -> bool {
    if THUMBNAILER_PATTERNS
        .iter()
        .any(|p| comm_l.contains(p) || cmd_l.contains(p))
    {
        return true;
    }
    if comm_l == "gs"
        && (cmd_l.contains("-dfirstpage=1")
            || cmd_l.contains("-dlastpage=1")
            || cmd_l.contains("-sdevice=png16m")
            || cmd_l.contains("-dparanoidsafer"))
    {
        return true;
    }
    if comm_l == "ffmpeg" && cmd_l.contains("-vframes 1") {
        return true;
    }
    if (comm_l == "magick" || comm_l == "convert") && cmd_l.contains("[0]") {
        return true;
    }
    if comm_l == "dolphin" {
        return true;
    }
    (comm_l.contains("kioslave") || comm_l.contains("kioworker")) && !cmd_l.contains("file.so")
}

fn is_strict_thumbnail_parent(comm_l: &str, cmd_l: &str) -> bool {
    THUMBNAILER_PATTERNS
        .iter()
        .any(|p| comm_l.contains(p) || cmd_l.contains(p))
        || ((comm_l.contains("kioslave") || comm_l.contains("kioworker"))
            && cmd_l.contains("thumbnail"))
}

fn read_ppid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rparen = stat.rfind(')')?;
    let after = stat.get(rparen + 2..)?;
    let mut parts = after.split_whitespace();
    let _state = parts.next()?;
    parts.next()?.parse::<u32>().ok()
}

const VIEWER_BINARIES: &[&str] = &[
    "nomacs",
    "gwenview",
    "eog",
    "loupe",
    "ristretto",
    "gthumb",
    "viewnior",
    "qimgv",
    "lximage-qt",
    "shotwell",
    "feh",
    "imv",
];

const EXPLICIT_TARGET_EXTS: &[&str] = &[
    ".jpg", ".jpeg", ".png", ".webp", ".gif", ".bmp", ".tif", ".tiff", ".heic", ".avif", ".ico",
    ".raw", ".cr2", ".nef", ".arw", ".dng", ".svg",
];

/// Returns `true` when an image viewer was launched for a specific file in `cmdline`
/// and is now silently scanning/preloading a *different* sibling file in the folder.
fn is_viewer_sibling_preload(comm_l: &str, cmd_l: &str, item_name: &str) -> bool {
    if item_name.is_empty() {
        return false;
    }
    let is_viewer = VIEWER_BINARIES
        .iter()
        .any(|v| comm_l.contains(v) || cmd_l.contains(v));
    if !is_viewer {
        return false;
    }
    let has_explicit_media_target = EXPLICIT_TARGET_EXTS
        .iter()
        .any(|ext| cmd_l.contains(ext));
    if !has_explicit_media_target {
        return false;
    }
    let name_l = item_name.to_ascii_lowercase();
    let encoded_name = name_l.replace(' ', "%20");
    !(cmd_l.contains(&name_l) || cmd_l.contains(&encoded_name))
}

fn is_background_scanner_proc_tree(
    classifier: &CallerClassifier,
    pid: u32,
    item_name: &str,
) -> (bool, String) {
    let (comm, cmdline) = classifier.read_pid_info(pid);
    let comm_l = comm.to_ascii_lowercase();
    let cmd_l = cmdline.to_ascii_lowercase();
    let desc = if cmdline.trim().is_empty() {
        comm.clone()
    } else {
        format!("{comm} ({})", cmdline.trim())
    };

    if is_thumbnail_worker_proc(&comm_l, &cmd_l)
        || is_viewer_sibling_preload(&comm_l, &cmd_l, item_name)
    {
        return (true, desc);
    }

    // Walk up to 4 ancestor PIDs to catch child thumbnail helpers (e.g. `gs` spawned by `thumbnail.so`).
    let mut cur = pid;
    for _ in 0..4 {
        let Some(ppid) = read_ppid(cur) else {
            break;
        };
        if ppid <= 1 || ppid == cur {
            break;
        }
        let (pcomm, pcmd) = classifier.read_pid_info(ppid);
        let pcomm_l = pcomm.to_ascii_lowercase();
        let pcmd_l = pcmd.to_ascii_lowercase();
        if is_strict_thumbnail_parent(&pcomm_l, &pcmd_l) {
            return (true, format!("{desc} [parent:{pcomm}]"));
        }
        cur = ppid;
    }

    (false, desc)
}

#[derive(Debug)]
struct DirBurstState {
    window_start: Instant,
    distinct_items: Vec<String>,
}

/// Classifies FUSE read callers into `P0` (interactive) vs `P2` (thumbnailer/indexer/burst).
pub struct CallerClassifier {
    pid_info_cache: Cache<u32, (String, String)>,
    dir_bursts: DashMap<String, DirBurstState>,
    burst_threshold: usize,
    burst_window: Duration,
}

impl Default for CallerClassifier {
    fn default() -> Self {
        Self::new()
    }
}

impl CallerClassifier {
    pub fn new() -> Self {
        let pid_info_cache = Cache::builder()
            .max_capacity(4096)
            .time_to_live(Duration::from_secs(5))
            .build();
        Self {
            pid_info_cache,
            dir_bursts: DashMap::new(),
            burst_threshold: 6,
            burst_window: Duration::from_millis(500),
        }
    }

    /// Inspects `pid` at `open()` time and returns `(skip_if_uncached, process_description)`
    /// so kernel page-cache readahead (`req.pid == 0` during `read()`) still honors the
    /// original opener's policy.
    pub fn classify_opener(&self, pid: u32, item_name: &str) -> (bool, String) {
        if matches!(item_name, ".xdg-volume-info" | ".directory") {
            return (false, "metadata".to_string());
        }
        if pid == 0 {
            return (false, "kernel".to_string());
        }
        is_background_scanner_proc_tree(self, pid, item_name)
    }

    /// Classifies a read access into `(priority, skip_if_uncached)`.
    ///
    /// Background thumbnailers, child renderers (`gs`/`pdftoppm`), indexers, Dolphin
    /// preview sniffers, viewer sibling preloaders, and rapid directory header scans get
    /// `skip_if_uncached = true`.
    pub fn classify_access(
        &self,
        pid: u32,
        parent_id: &str,
        item_id: &str,
        item_name: &str,
        offset: u64,
    ) -> (DownloadPriority, bool) {
        if matches!(item_name, ".xdg-volume-info" | ".directory") {
            return (DownloadPriority::P0Interactive, false);
        }

        if pid > 0 && is_background_scanner_proc_tree(self, pid, item_name).0 {
            return (DownloadPriority::P2Bulk, true);
        }

        // Only detect directory-wide header-read storms on first-chunk opens (`offset < 256 KiB`).
        if offset < 256 * 1024 && !parent_id.is_empty() {
            let now = Instant::now();
            let mut entry = self
                .dir_bursts
                .entry(parent_id.to_string())
                .or_insert_with(|| DirBurstState {
                    window_start: now,
                    distinct_items: Vec::new(),
                });

            if now.duration_since(entry.window_start) > self.burst_window {
                entry.window_start = now;
                entry.distinct_items.clear();
            }
            if !entry.distinct_items.iter().any(|id| id == item_id) {
                entry.distinct_items.push(item_id.to_string());
            }
            if entry.distinct_items.len() > self.burst_threshold {
                return (DownloadPriority::P2Bulk, false);
            }
        }

        (DownloadPriority::P0Interactive, false)
    }

    /// Classifies a read at `offset` for `item_id` under `parent_id` from OS `pid`.
    pub fn classify(&self, pid: u32, parent_id: &str, item_id: &str, offset: u64) -> DownloadPriority {
        self.classify_access(pid, parent_id, item_id, "", offset).0
    }

    fn read_pid_info(&self, pid: u32) -> (String, String) {
        if let Some(cached) = self.pid_info_cache.get(&pid) {
            return cached;
        }
        let comm = std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline"))
            .map(|raw| {
                raw.into_iter()
                    .map(|b| if b == 0 { b' ' } else { b })
                    .collect::<Vec<u8>>()
            })
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .unwrap_or_default();
        let info = (comm, cmdline);
        self.pid_info_cache.insert(pid, info.clone());
        info
    }
}

type BoxTask = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

struct SchedulerQueues {
    p0: VecDeque<BoxTask>,
    p1: VecDeque<BoxTask>,
    p2: VecDeque<BoxTask>,
}

/// 3-tier priority scheduler bounding concurrent downloads and preventing thumbnail
/// storms (`P2`) from starving interactive user reads (`P0`).
pub struct DownloadScheduler {
    queues: Mutex<SchedulerQueues>,
    notify: Notify,
    total_inflight: AtomicUsize,
    p2_inflight: AtomicUsize,
    max_total: usize,
    max_p2: usize,
}

impl DownloadScheduler {
    pub fn new(max_total: usize, max_p2: usize) -> Arc<Self> {
        let max_total = max_total.max(2);
        let max_p2 = max_p2.clamp(1, max_total.saturating_sub(1).max(1));
        let sched = Arc::new(Self {
            queues: Mutex::new(SchedulerQueues {
                p0: VecDeque::new(),
                p1: VecDeque::new(),
                p2: VecDeque::new(),
            }),
            notify: Notify::new(),
            total_inflight: AtomicUsize::new(0),
            p2_inflight: AtomicUsize::new(0),
            max_total,
            max_p2,
        });
        let runner = Arc::clone(&sched);
        tokio::spawn(async move {
            runner.dispatch_loop().await;
        });
        sched
    }

    pub async fn enqueue<F>(&self, priority: DownloadPriority, fut: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        {
            let mut q = self.queues.lock().await;
            let boxed: BoxTask = Box::pin(fut);
            match priority {
                DownloadPriority::P0Interactive => q.p0.push_back(boxed),
                DownloadPriority::P1Prefetch => q.p1.push_back(boxed),
                DownloadPriority::P2Bulk => q.p2.push_back(boxed),
            }
        }
        self.notify.notify_one();
    }

    async fn dispatch_loop(self: Arc<Self>) {
        loop {
            let mut dispatched = false;
            loop {
                let total = self.total_inflight.load(Ordering::Acquire);
                if total >= self.max_total {
                    break;
                }

                let next_task: Option<(DownloadPriority, BoxTask)> = {
                    let mut q = self.queues.lock().await;
                    if let Some(t) = q.p0.pop_front() {
                        Some((DownloadPriority::P0Interactive, t))
                    } else if let Some(t) = q.p1.pop_front() {
                        Some((DownloadPriority::P1Prefetch, t))
                    } else if self.p2_inflight.load(Ordering::Acquire) < self.max_p2 {
                        q.p2.pop_front().map(|t| (DownloadPriority::P2Bulk, t))
                    } else {
                        None
                    }
                };

                let Some((prio, task)) = next_task else {
                    break;
                };

                dispatched = true;
                self.total_inflight.fetch_add(1, Ordering::AcqRel);
                if prio == DownloadPriority::P2Bulk {
                    self.p2_inflight.fetch_add(1, Ordering::AcqRel);
                }

                let sched = Arc::clone(&self);
                tokio::spawn(async move {
                    task.await;
                    if prio == DownloadPriority::P2Bulk {
                        sched.p2_inflight.fetch_sub(1, Ordering::AcqRel);
                    }
                    sched.total_inflight.fetch_sub(1, Ordering::AcqRel);
                    sched.notify.notify_one();
                });
            }

            if !dispatched {
                self.notify.notified().await;
            } else {
                tokio::task::yield_now().await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn p0_preempts_large_p2_backlog() {
        let sched = DownloadScheduler::new(4, 1);
        let order = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));

        let gate = Arc::new(Notify::new());
        // Saturate the single P2 slot with a slow task plus 10 queued P2 tasks.
        let g0 = Arc::clone(&gate);
        let o0 = Arc::clone(&order);
        sched
            .enqueue(DownloadPriority::P2Bulk, async move {
                g0.notified().await;
                o0.lock().unwrap().push("p2-0".into());
            })
            .await;

        for i in 1..=10 {
            let o = Arc::clone(&order);
            sched
                .enqueue(DownloadPriority::P2Bulk, async move {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    o.lock().unwrap().push(format!("p2-{i}"));
                })
                .await;
        }

        tokio::time::sleep(Duration::from_millis(10)).await;

        let (tx, rx) = tokio::sync::oneshot::channel();
        let o_p0 = Arc::clone(&order);
        sched
            .enqueue(DownloadPriority::P0Interactive, async move {
                o_p0.lock().unwrap().push("p0-fast".into());
                let _ = tx.send(());
            })
            .await;

        rx.await.unwrap();
        gate.notify_waiters();

        let recorded = order.lock().unwrap().clone();
        assert_eq!(recorded.first().map(String::as_str), Some("p0-fast"));
    }

    #[test]
    fn burst_detector_demotes_rapid_directory_header_reads() {
        let cls = CallerClassifier::new();
        for i in 0..6 {
            assert_eq!(
                cls.classify(0, "dir-photos", &format!("img-{i}"), 0),
                DownloadPriority::P0Interactive
            );
        }
        assert_eq!(
            cls.classify(0, "dir-photos", "img-6", 0),
            DownloadPriority::P2Bulk
        );
    }

    #[test]
    fn volume_info_is_never_skipped_and_own_pid_cmdline_is_inspected() {
        let cls = CallerClassifier::new();
        let pid = std::process::id();
        assert_eq!(
            cls.classify_access(pid, "root", "xdg-1", ".xdg-volume-info", 0),
            (DownloadPriority::P0Interactive, false)
        );
        // Self test binary isn't dolphin or thumbnailer, so single read is allowed.
        assert_eq!(
            cls.classify_access(pid, "root", "doc-1", "report.pdf", 0),
            (DownloadPriority::P0Interactive, false)
        );
        // Ghostscript PDF thumbnailer invocation is blocked; normal PDF viewer is allowed.
        assert!(is_thumbnail_worker_proc(
            "gs",
            "gs -sdevice=png16m -dsafer -dparanoidsafer -dfirstpage=1 -dlastpage=1 /tmp/x.pdf"
        ));
        assert!(!is_thumbnail_worker_proc("okular", "okular /tmp/x.pdf"));

        // Opening 1 photo in nomacs must allow only the clicked target and block sibling gallery preloads.
        let nomacs_cmd = "/usr/bin/nomacs /mnt/onedrive/20261107_091724.jpg";
        assert!(!is_viewer_sibling_preload("thread (pooled)", nomacs_cmd, "20261107_091724.jpg"));
        assert!(is_viewer_sibling_preload("thread (pooled)", nomacs_cmd, "BKBA.PNG"));
        assert!(is_viewer_sibling_preload("thread (pooled)", nomacs_cmd, "Arkan & Itya.png"));
    }
}
