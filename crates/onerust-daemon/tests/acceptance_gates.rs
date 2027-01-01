use std::sync::Arc;
use std::time::{Duration, Instant};
use onerust_cache::{
    CacheConfig, CacheEngine, DownloadPriority, InodeRecord, ROOT_INO, UploadSessionRecord,
};
use onerust_graph::{GraphClient, quick_xor_hash_bytes};
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Gate 1: Cold-open + first 4 KiB read on a 2 GiB remote placeholder completes in < 150 ms
/// and fetches ONLY chunk 0 (`bytes=0-262143`), never downloading the remaining ~2 GiB.
#[tokio::test]
async fn gate1_cold_open_2gib_first_4k_under_150ms() {
    let dir = tempdir().unwrap();
    let srv = MockServer::start().await;

    let two_gib: u64 = 2 * 1024 * 1024 * 1024;
    let chunk0 = vec![0x42u8; 256 * 1024];

    Mock::given(method("GET"))
        .and(path("/me/drive/root"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "root-1",
            "name": "root",
            "folder": { "childCount": 1 }
        })))
        .mount(&srv)
        .await;

    Mock::given(method("GET"))
        .and(path("/me/drive/items/root-1/children"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "value": [{
                "id": "movie-2g",
                "name": "movie.mkv",
                "size": two_gib,
                "eTag": "etag-movie",
                "parentReference": { "id": "root-1" },
                "file": {}
            }]
        })))
        .mount(&srv)
        .await;

    Mock::given(method("GET"))
        .and(path("/me/drive/items/movie-2g/content"))
        .and(header("range", "bytes=0-262143"))
        .respond_with(ResponseTemplate::new(206).set_body_bytes(chunk0))
        .expect(1)
        .mount(&srv)
        .await;

    let mut cfg = CacheConfig::for_dir(dir.path().to_path_buf());
    cfg.max_readahead_chunks = 0;
    let graph = GraphClient::new(None, srv.uri()).unwrap();
    let engine = CacheEngine::open(cfg, graph).unwrap();
    engine.initialize().await.unwrap();

    let snap = engine.lookup(ROOT_INO, "movie.mkv").await.unwrap();
    let t0 = Instant::now();
    let _ = engine.open_file(snap.ino, false).unwrap();
    let data = engine.read_file(snap.ino, 0, 0, 4096).await.unwrap();
    let elapsed = t0.elapsed();

    assert_eq!(data.len(), 4096);
    assert!(data.iter().all(|&b| b == 0x42));
    assert!(
        elapsed < Duration::from_millis(150),
        "cold-open + 4KiB read took {elapsed:?} (limit 150ms)"
    );
}

/// Gate 2: Thumbnail burst (`P2`) + `429 Retry-After` does not starve interactive `P0` stream.
#[tokio::test]
async fn gate2_thumbnail_storm_and_429_retry_after_do_not_starve_p0() {
    let dir = tempdir().unwrap();
    let srv_bulk = MockServer::start().await;
    let srv_cdn = MockServer::start().await;

    // Bulk host injects a 429 Retry-After: 1 once, plus 40ms per thumbnail read.
    Mock::given(method("GET"))
        .and(path("/me/drive/items/img-0/content"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "1")
                .set_body_json(serde_json::json!({
                    "error": { "code": "activityLimitReached", "message": "slow down" }
                })),
        )
        .up_to_n_times(1)
        .mount(&srv_bulk)
        .await;

    let chunk = vec![0x99u8; 256 * 1024];
    for i in 0..40 {
        Mock::given(method("GET"))
            .and(path(format!("/me/drive/items/img-{i}/content")))
            .respond_with(
                ResponseTemplate::new(206)
                    .set_body_bytes(chunk.clone())
                    .set_delay(Duration::from_millis(30)),
            )
            .mount(&srv_bulk)
            .await;
    }

    Mock::given(method("GET"))
        .and(path("/cdn/fg-video"))
        .respond_with(ResponseTemplate::new(206).set_body_bytes(vec![0xAAu8; 256 * 1024]))
        .mount(&srv_cdn)
        .await;

    let mut cfg = CacheConfig::for_dir(dir.path().to_path_buf());
    cfg.max_readahead_chunks = 0;
    cfg.max_concurrent_downloads = 8;
    cfg.max_p2_downloads = 2;

    let graph_bulk = GraphClient::new(None, srv_bulk.uri()).unwrap();
    let cdn_url = format!(
        "http://localhost:{}/cdn/fg-video",
        srv_cdn.address().port()
    );
    graph_bulk
        .http()
        .cache_download_url("fg-video", &cdn_url)
        .await;
    let engine_bulk = CacheEngine::open(cfg.clone(), graph_bulk).unwrap();

    // Launch 40 bulk thumbnail reads (directory burst classifier demotes after 6 files).
    let mut bulk_handles = Vec::new();
    for i in 0..40 {
        let eng = Arc::clone(&engine_bulk);
        let id = format!("img-{i}");
        let rec = InodeRecord {
            id: id.clone(),
            parent_id: "photos".into(),
            name: format!("img-{i}.jpg"),
            size: 10 * 1024 * 1024,
            mtime: 10,
            ctime: 10,
            is_dir: false,
            mode: 0o644,
            e_tag: "e1".into(),
            c_tag: "c1".into(),
            quick_xor_hash: String::new(),
            dirty: false,
            pinned: false,
            children_hydrated: false,
        };
        let entry = eng.memory.upsert_record(&rec, false);
        bulk_handles.push(tokio::spawn(async move {
            eng.read_file(entry.ino, 0, 0, 4096).await
        }));
    }

    // Interactive P0 read sharing the SAME CacheEngine + DownloadScheduler must preempt P2 backlog.
    let fg_rec = InodeRecord {
        id: "fg-video".into(),
        parent_id: "videos".into(),
        name: "fg.mp4".into(),
        size: 1024 * 1024 * 1024,
        mtime: 10,
        ctime: 10,
        is_dir: false,
        mode: 0o644,
        e_tag: "e1".into(),
        c_tag: "c1".into(),
        quick_xor_hash: String::new(),
        dirty: false,
        pinned: false,
        children_hydrated: false,
    };
    let fg_entry = engine_bulk.memory.upsert_record(&fg_rec, false);
    let t_fg = Instant::now();
    let fg_bytes = engine_bulk
        .sparse
        .read_range(
            "fg-video",
            1024 * 1024 * 1024,
            "e1",
            "",
            false,
            0,
            4096,
            DownloadPriority::P0Interactive,
        )
        .await
        .unwrap();
    let fg_elapsed = t_fg.elapsed();
    assert_eq!(fg_bytes.len(), 4096);
    assert!(
        fg_elapsed < Duration::from_millis(100),
        "P0 foreground read took {fg_elapsed:?} under P2 thumbnail storm"
    );
    assert_eq!(fg_entry.snapshot().name, "fg.mp4");

    for h in bulk_handles {
        let res = h.await.unwrap().unwrap();
        assert_eq!(res.len(), 4096);
    }
}

/// Gate 3: Warm traversal (`readdir` + `getattr` across 10,000 cached items) completes in < 100 ms
/// with 0 network requests and 0 `redb` writes.
#[tokio::test]
async fn gate3_warm_10000_stat_traversal_under_100ms_zero_network() {
    let dir = tempdir().unwrap();
    // Unreachable URL guarantees zero network requests can succeed.
    let graph = GraphClient::new(None, "http://127.0.0.1:9").unwrap();
    let engine = CacheEngine::open(CacheConfig::for_dir(dir.path().to_path_buf()), graph).unwrap();

    let root = InodeRecord {
        id: "root-1".into(),
        parent_id: String::new(),
        name: String::new(),
        size: 0,
        mtime: 100,
        ctime: 100,
        is_dir: true,
        mode: 0o755,
        e_tag: String::new(),
        c_tag: String::new(),
        quick_xor_hash: String::new(),
        dirty: false,
        pinned: false,
        children_hydrated: true,
    };
    engine.memory.upsert_record(&root, true);

    let mut links = Vec::with_capacity(10_000);
    for i in 0..10_000 {
        let id = format!("item-{i}");
        let name = format!("file-{i:05}.txt");
        let rec = InodeRecord {
            id: id.clone(),
            parent_id: "root-1".into(),
            name: name.clone(),
            size: 1234,
            mtime: 100,
            ctime: 100,
            is_dir: false,
            mode: 0o644,
            e_tag: "e1".into(),
            c_tag: "c1".into(),
            quick_xor_hash: String::new(),
            dirty: false,
            pinned: false,
            children_hydrated: false,
        };
        engine.memory.upsert_record(&rec, false);
        links.push((name, id));
    }
    engine.memory.set_children("root-1", &links);

    let t0 = Instant::now();
    let entries = engine.readdir(ROOT_INO).await.unwrap();
    assert_eq!(entries.len(), 10_000);
    for snap in &entries {
        let attr = engine.getattr(snap.ino).unwrap();
        assert_eq!(attr.size, 1234);
    }
    let elapsed = t0.elapsed();
    assert!(
        elapsed < Duration::from_millis(100),
        "10,000 warm stat traversal took {elapsed:?} (limit 100ms)"
    );
}

/// Gate 4: Crash-safe resumable upload restarts from `nextExpectedRanges` without
/// re-uploading prior chunks and verifies `QuickXorHash`.
#[tokio::test]
async fn gate4_crash_safe_resumable_upload_restart() {
    let dir = tempdir().unwrap();
    let srv = MockServer::start().await;

    let total_size = 4 * 1024 * 1024 + 1024;
    let payload = vec![0x61u8; total_size];
    let qxh = quick_xor_hash_bytes(&payload);
    let resume_offset = 320 * 1024 * 8;
    let upload_url = format!("{}/upload/crash-1", srv.uri());

    Mock::given(method("GET"))
        .and(path("/me/drive/root"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "root-1",
            "name": "root",
            "folder": { "childCount": 0 }
        })))
        .mount(&srv)
        .await;

    Mock::given(method("GET"))
        .and(path("/me/drive/items/root-1/children"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "value": [] })))
        .mount(&srv)
        .await;

    Mock::given(method("GET"))
        .and(path("/upload/crash-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "uploadUrl": upload_url,
            "expirationDateTime": "2026-12-31T23:59:59Z",
            "nextExpectedRanges": [format!("{resume_offset}-")]
        })))
        .mount(&srv)
        .await;

    let range_hdr = format!("bytes {resume_offset}-{}/{}", total_size - 1, total_size);
    Mock::given(method("PUT"))
        .and(path("/upload/crash-1"))
        .and(header("content-range", range_hdr.as_str()))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "id": "remote-crash-1",
            "name": "backup.tar",
            "size": total_size,
            "parentReference": { "id": "root-1" },
            "file": { "hashes": { "quickXorHash": qxh } }
        })))
        .expect(1)
        .mount(&srv)
        .await;

    // Session 1: persist pre-crash state and drop engine.
    {
        let graph = GraphClient::new(None, srv.uri()).unwrap();
        let eng1 = CacheEngine::open(CacheConfig::for_dir(dir.path().to_path_buf()), graph).unwrap();
        eng1.initialize().await.unwrap();
        let rec = InodeRecord {
            id: "local-crash-1".into(),
            parent_id: "root-1".into(),
            name: "backup.tar".into(),
            size: total_size as u64,
            mtime: 1_700_000_000,
            ctime: 1_700_000_000,
            is_dir: false,
            mode: 0o644,
            e_tag: String::new(),
            c_tag: String::new(),
            quick_xor_hash: String::new(),
            dirty: true,
            pinned: false,
            children_hydrated: false,
        };
        eng1.store.upsert_inode(&rec).unwrap();
        std::fs::write(eng1.sparse.content_path("local-crash-1"), &payload).unwrap();
        eng1.store
            .put_upload_session(&UploadSessionRecord {
                item_id: "local-crash-1".into(),
                local_gen: 1,
                parent_id: "root-1".into(),
                name: "backup.tar".into(),
                upload_url: Some(upload_url),
                expiration_ts: 0,
                next_offset: 0,
                total_size: total_size as u64,
                expected_qxh: qxh,
                mtime: 1_700_000_000,
                pending_remote_rename: None,
            })
            .unwrap();
    }
    // Let spawned UploadWorkerCore observe closed mpsc channel and release redb lock.
    tokio::task::yield_now().await;
    tokio::time::sleep(Duration::from_millis(20)).await;

    // Session 2: reopen engine from redb and execute resumed upload.
    let rss_before = current_rss_bytes();
    let graph2 = GraphClient::new(None, srv.uri()).unwrap();
    let eng2 = CacheEngine::open(CacheConfig::for_dir(dir.path().to_path_buf()), graph2).unwrap();
    eng2.delta.initialize_mount().await.unwrap();
    eng2.uploader.execute_single_upload("local-crash-1", 1).await.unwrap();
    let rss_after = current_rss_bytes();

    let rss_growth = rss_after.saturating_sub(rss_before);
    assert!(
        rss_growth < 16 * 1024 * 1024,
        "RSS growth {rss_growth} bytes exceeded 16 MiB gate"
    );
    assert!(eng2.memory.get_by_id("remote-crash-1").is_some());
    assert!(eng2.store.get_upload_session("local-crash-1").unwrap().is_none());
}

fn current_rss_bytes() -> u64 {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: u64 = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            return kb * 1024;
        }
    }
    0
}

/// Live FUSE3 mount end-to-end test against `/dev/fuse` + `fusermount3`.
#[tokio::test]
async fn live_fuse3_mount_read_write_readdir_unmount() {
    let cache_dir = tempdir().unwrap();
    let mount_dir = tempdir().unwrap();
    let srv = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/me/drive/root"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "root-1",
            "name": "root",
            "folder": { "childCount": 1 }
        })))
        .mount(&srv)
        .await;

    Mock::given(method("GET"))
        .and(path("/me/drive/items/root-1/children"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "value": [{
                "id": "hello-1",
                "name": "hello.txt",
                "size": 13,
                "eTag": "etag-h1",
                "parentReference": { "id": "root-1" },
                "file": {}
            }]
        })))
        .mount(&srv)
        .await;

    Mock::given(method("GET"))
        .and(path("/me/drive/items/hello-1/content"))
        .respond_with(ResponseTemplate::new(206).set_body_bytes(b"Hello, FUSE3!"))
        .mount(&srv)
        .await;

    Mock::given(method("PUT"))
        .and(path("/me/drive/items/root-1:/created.txt:/content"))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "id": "remote-created-1",
            "name": "created.txt",
            "size": 11,
            "parentReference": { "id": "root-1" },
            "file": {}
        })))
        .mount(&srv)
        .await;

    let mut cfg = CacheConfig::for_dir(cache_dir.path().to_path_buf());
    cfg.max_readahead_chunks = 0;
    let graph = GraphClient::new(None, srv.uri()).unwrap();
    let engine = CacheEngine::open(cfg, graph).unwrap();
    engine.initialize().await.unwrap();

    let cancel = CancellationToken::new();
    let handle = onerust_fuse::mount_unprivileged(
        Arc::clone(&engine),
        mount_dir.path(),
        false,
        cancel.clone(),
    )
    .await
    .expect("live FUSE3 mount via fusermount3 must succeed");

    let mnt = mount_dir.path().to_path_buf();
    let io_res = tokio::task::spawn_blocking(move || {
        let entries: Vec<String> = std::fs::read_dir(&mnt)?
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(entries.contains(&"hello.txt".to_string()));

        let content = std::fs::read_to_string(mnt.join("hello.txt"))?;
        assert_eq!(content, "Hello, FUSE3!");

        std::fs::write(mnt.join("created.txt"), b"from-rustfs")?;
        let created = std::fs::read_to_string(mnt.join("created.txt"))?;
        assert_eq!(created, "from-rustfs");
        Ok::<(), std::io::Error>(())
    })
    .await
    .unwrap();

    cancel.cancel();
    let _ = handle.unmount().await;
    io_res.unwrap();
}

/// Regression test: `spawn_status_reporter` running on Tokio alongside a live FUSE3 mount
/// must read `.xdg-volume-info` purely from local cache and never deadlock `/dev/fuse`
/// across multiple reporter ticks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_fuse3_status_reporter_never_deadlocks_mount() {
    let cache_dir = tempdir().unwrap();
    let mount_dir = tempdir().unwrap();
    let srv = MockServer::start().await;

    let xdg_body = b"[Volume Info]\nName=Work Drive\n";

    Mock::given(method("GET"))
        .and(path("/me/drive/root"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "root-1",
            "name": "root",
            "folder": { "childCount": 2 }
        })))
        .mount(&srv)
        .await;

    Mock::given(method("GET"))
        .and(path("/me/drive/items/root-1/children"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "value": [
                {
                    "id": "xdg-1",
                    "name": ".xdg-volume-info",
                    "size": xdg_body.len(),
                    "eTag": "etag-xdg",
                    "parentReference": { "id": "root-1" },
                    "file": {}
                },
                {
                    "id": "hello-1",
                    "name": "hello.txt",
                    "size": 13,
                    "eTag": "etag-h1",
                    "parentReference": { "id": "root-1" },
                    "file": {}
                }
            ]
        })))
        .mount(&srv)
        .await;

    Mock::given(method("GET"))
        .and(path("/me/drive/items/xdg-1/content"))
        .respond_with(ResponseTemplate::new(206).set_body_bytes(xdg_body.as_slice()))
        .mount(&srv)
        .await;

    Mock::given(method("GET"))
        .and(path("/me/drive/items/hello-1/content"))
        .respond_with(ResponseTemplate::new(206).set_body_bytes(b"Hello, FUSE3!"))
        .mount(&srv)
        .await;

    let mut cfg = CacheConfig::for_dir(cache_dir.path().to_path_buf());
    cfg.max_readahead_chunks = 0;
    let graph = GraphClient::new(None, srv.uri()).unwrap();
    let engine = CacheEngine::open(cfg, graph).unwrap();
    engine.initialize().await.unwrap();

    let cancel = CancellationToken::new();
    let status_task = onerust_daemon::spawn_status_reporter(
        Arc::clone(&engine),
        cache_dir.path().to_path_buf(),
        mount_dir.path().to_path_buf(),
        "test-mount".to_string(),
        cancel.clone(),
    );

    let handle = onerust_fuse::mount_unprivileged(
        Arc::clone(&engine),
        mount_dir.path(),
        false,
        cancel.clone(),
    )
    .await
    .expect("live FUSE3 mount via fusermount3 must succeed");

    let run = tokio::time::timeout(Duration::from_secs(12), async {
        // Hydrate `.xdg-volume-info` via FUSE (just like Dolphin does on open).
        let mnt = mount_dir.path().to_path_buf();
        tokio::task::spawn_blocking(move || {
            let xdg = std::fs::read_to_string(mnt.join(".xdg-volume-info"))?;
            assert!(xdg.contains("Name=Work Drive"));
            Ok::<(), std::io::Error>(())
        })
        .await
        .unwrap()
        .unwrap();

        // Wait past the 2500ms reporter idle tick and keep exercising FUSE reads/readdir.
        tokio::time::sleep(Duration::from_millis(3100)).await;

        let mnt2 = mount_dir.path().to_path_buf();
        tokio::task::spawn_blocking(move || {
            let entries: Vec<String> = std::fs::read_dir(&mnt2)?
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            assert!(entries.contains(&"hello.txt".to_string()));
            let txt = std::fs::read_to_string(mnt2.join("hello.txt"))?;
            assert_eq!(txt, "Hello, FUSE3!");
            Ok::<(), std::io::Error>(())
        })
        .await
        .unwrap()
        .unwrap();

        let status = onerust_daemon::read_mount_status(cache_dir.path())
            .expect("sync_status.json must be written");
        assert!(status.mounted);
        assert_eq!(status.drive_name.as_deref(), Some("Work Drive"));
    })
    .await;

    cancel.cancel();
    let _ = handle.unmount().await;
    let _ = status_task.await;
    run.expect("FUSE mount and status reporter must never deadlock");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_fuse3_on_demand_blocks_xattr_and_pin_dehydrate() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    fn get_xattr_str(p: &std::path::Path, key: &str) -> std::io::Result<String> {
        let cp = CString::new(p.as_os_str().as_bytes()).unwrap();
        let ck = CString::new(key).unwrap();
        let mut buf = [0u8; 64];
        let n = unsafe {
            libc::lgetxattr(cp.as_ptr(), ck.as_ptr(), buf.as_mut_ptr().cast(), buf.len())
        };
        if n < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(String::from_utf8_lossy(&buf[..n as usize]).into_owned())
    }

    fn set_xattr_str(p: &std::path::Path, key: &str, val: &str) -> std::io::Result<()> {
        let cp = CString::new(p.as_os_str().as_bytes()).unwrap();
        let ck = CString::new(key).unwrap();
        let rc = unsafe {
            libc::lsetxattr(cp.as_ptr(), ck.as_ptr(), val.as_ptr().cast(), val.len(), 0)
        };
        if rc < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    let cache_dir = tempdir().unwrap();
    let mount_dir = tempdir().unwrap();
    let srv = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/me/drive/root"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "root-1",
            "name": "root",
            "folder": { "childCount": 1 }
        })))
        .mount(&srv)
        .await;

    Mock::given(method("GET"))
        .and(path("/me/drive/items/root-1/children"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "value": [{
                "id": "doc-ondemand",
                "name": "dokumen.pdf",
                "size": 1024,
                "eTag": "etag-pdf-1",
                "parentReference": { "id": "root-1" },
                "file": {}
            }]
        })))
        .mount(&srv)
        .await;

    let pdf_bytes = vec![0x25u8; 1024];
    Mock::given(method("GET"))
        .and(path("/me/drive/items/doc-ondemand/content"))
        .respond_with(ResponseTemplate::new(206).set_body_bytes(pdf_bytes.clone()))
        .mount(&srv)
        .await;

    let mut cfg = CacheConfig::for_dir(cache_dir.path().to_path_buf());
    cfg.max_readahead_chunks = 0;
    let graph = GraphClient::new(None, srv.uri()).unwrap();
    let engine = CacheEngine::open(cfg, graph).unwrap();
    engine.initialize().await.unwrap();

    let cancel = CancellationToken::new();
    let handle = onerust_fuse::mount_unprivileged(
        Arc::clone(&engine),
        mount_dir.path(),
        false,
        cancel.clone(),
    )
    .await
    .expect("live FUSE3 mount via fusermount3 must succeed");

    let target = mount_dir.path().join("dokumen.pdf");
    let res = tokio::task::spawn_blocking(move || {
        // Before reading: cloud-only (`blocks == 0`, xattr == "cloud").
        let m1 = std::fs::metadata(&target)?;
        assert_eq!(m1.blocks(), 0, "cloud-only file must expose 0 disk blocks");
        assert_eq!(get_xattr_str(&target, "user.onerust.state")?, "cloud");

        // User click/read hydrates the file.
        let body = std::fs::read(&target)?;
        assert_eq!(body.len(), 1024);
        assert_eq!(get_xattr_str(&target, "user.onerust.state")?, "cached");
        let m2 = std::fs::metadata(&target)?;
        assert!(m2.blocks() > 0, "cached file must expose real blocks");

        // Dehydrate back to cloud-only.
        set_xattr_str(&target, "user.onerust.dehydrate", "1")?;
        assert_eq!(get_xattr_str(&target, "user.onerust.state")?, "cloud");

        // Pin offline re-hydrates immediately.
        set_xattr_str(&target, "user.onerust.pinned", "1")?;
        assert_eq!(get_xattr_str(&target, "user.onerust.state")?, "cached");
        assert_eq!(get_xattr_str(&target, "user.onerust.pinned")?, "1");
        Ok::<(), std::io::Error>(())
    })
    .await
    .unwrap();

    cancel.cancel();
    let _ = handle.unmount().await;
    res.unwrap();
}

#[tokio::test]
async fn scanner_opener_policy_blocks_kernel_zero_pid_readahead_on_cloud_only_files() {
    let dir = tempdir().unwrap();
    let srv = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/me/drive/root"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "root-1",
            "name": "root",
            "folder": { "childCount": 1 }
        })))
        .mount(&srv)
        .await;

    Mock::given(method("GET"))
        .and(path("/me/drive/items/root-1/children"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "value": [{
                "id": "photo-1",
                "name": "foto-liburan.jpg",
                "size": 4096,
                "eTag": "etag-p1",
                "parentReference": { "id": "root-1" },
                "file": {}
            }]
        })))
        .mount(&srv)
        .await;

    // Must receive ZERO network calls when opener_skip_uncached = true even with pid == 0.
    Mock::given(method("GET"))
        .and(path("/me/drive/items/photo-1/content"))
        .respond_with(ResponseTemplate::new(206).set_body_bytes(vec![0xFFu8; 4096]))
        .expect(0)
        .mount(&srv)
        .await;

    let graph = GraphClient::new(None, srv.uri()).unwrap();
    let engine = CacheEngine::open(CacheConfig::for_dir(dir.path().to_path_buf()), graph).unwrap();
    engine.initialize().await.unwrap();

    let snap = engine.lookup(ROOT_INO, "foto-liburan.jpg").await.unwrap();
    let err = engine
        .read_file_with_opener(snap.ino, 0, true, 0, 4096)
        .await
        .unwrap_err();
    assert_eq!(err.to_libc_errno(), libc::ENODATA);
    assert_eq!(engine.item_visual_state(snap.ino).unwrap(), "cloud");
}
