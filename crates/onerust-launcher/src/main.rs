mod i18n;
mod manager;
mod notify;
mod tray;

use std::ffi::{CStr, CString, c_char, c_int, c_ulonglong, c_void};
use std::path::PathBuf;
use std::sync::OnceLock;
use clap::Parser;
use onerust_cache::SyncEventKind;
use tokio::sync::mpsc::{self, UnboundedSender};
use tracing::{error, info};

use crate::i18n::Lang;
use crate::manager::{LauncherSnapshot, MountManager, format_size_human};
use crate::notify::DesktopNotifier;
use crate::tray::{TrayAction, TrayHandle};

type UiCallback = extern "C" fn(*const c_char, *const c_char, *const c_char);

unsafe extern "C" {
    fn onerust_ui_run(cb: UiCallback, start_hidden: c_int) -> c_int;
    fn onerust_ui_begin_update(
        summary_text: *const c_char,
        cache_dir: *const c_char,
        log_level: *const c_char,
        language: *const c_char,
        icon_path: *const c_char,
        saved_human: *const c_char,
        local_cloud_human: *const c_char,
        cache_max_gb: c_ulonglong,
        cloud_total_bytes: c_ulonglong,
        local_cached_bytes: c_ulonglong,
        saved_bytes: c_ulonglong,
        total_files: c_ulonglong,
        cached_files: c_ulonglong,
        pinned_files: c_ulonglong,
        cloud_only_files: c_ulonglong,
        systemd_ready: c_int,
        notifications_enabled: c_int,
        out_handle: *mut *mut c_void,
    );
    fn onerust_ui_push_row(
        handle: *mut c_void,
        mountpoint: *const c_char,
        display_mountpoint: *const c_char,
        drive_name: *const c_char,
        account: *const c_char,
        status_kind: *const c_char,
        status_label: *const c_char,
        detail_label: *const c_char,
        active: c_int,
        autostart: c_int,
    );
    fn onerust_ui_push_event(
        handle: *mut c_void,
        mountpoint: *const c_char,
        badge: *const c_char,
        title: *const c_char,
        subtitle: *const c_char,
    );
    fn onerust_ui_push_radar(
        handle: *mut c_void,
        full_path: *const c_char,
        name: *const c_char,
        relative_path: *const c_char,
        size_label: *const c_char,
        state: *const c_char,
        pinned: c_int,
    );
    fn onerust_ui_commit_update(handle: *mut c_void);
    fn onerust_ui_show_alert(title: *const c_char, body: *const c_char, is_error: c_int);
    fn onerust_ui_show_window();
    fn onerust_ui_quit();
}

#[derive(Debug, Parser)]
#[command(
    name = "onerust-ui",
    about = "OneRust — OneDrive Files On-Demand control console and system tray",
    version
)]
struct Args {
    /// Start minimized in System Tray (ideal for session autostart)
    #[arg(long)]
    tray: bool,

    /// Path to YAML configuration file
    #[arg(short = 'f', long = "config-file")]
    config_file: Option<PathBuf>,
}

#[derive(Debug)]
enum UiCmd {
    Action {
        action: String,
        arg1: String,
        arg2: String,
    },
    Tray(TrayAction),
}

static CMD_TX: OnceLock<UnboundedSender<UiCmd>> = OnceLock::new();

extern "C" fn on_ui_action(action: *const c_char, arg1: *const c_char, arg2: *const c_char) {
    let a = unsafe { CStr::from_ptr(action) }.to_string_lossy().into_owned();
    let s1 = unsafe { CStr::from_ptr(arg1) }.to_string_lossy().into_owned();
    let s2 = unsafe { CStr::from_ptr(arg2) }.to_string_lossy().into_owned();
    if let Some(tx) = CMD_TX.get() {
        let _ = tx.send(UiCmd::Action {
            action: a,
            arg1: s1,
            arg2: s2,
        });
    }
}

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', " ")).unwrap_or_else(|_| CString::new("").unwrap())
}

fn event_badge(kind: SyncEventKind) -> &'static str {
    match kind {
        SyncEventKind::RemoteAdded => "☁",
        SyncEventKind::Downloaded => "✔",
        SyncEventKind::Uploaded => "⬆",
        SyncEventKind::RemoteUpdated => "↻",
        SyncEventKind::RemoteDeleted => "✕",
        SyncEventKind::ConflictSaved => "⚠",
        SyncEventKind::Error => "!",
    }
}

fn push_snapshot_to_gtk(snap: &LauncherSnapshot) {
    let summary = cstr(&snap.summary_text);
    let cache_dir = cstr(&snap.cache_dir);
    let log_lvl = cstr(&snap.log_level);
    let language = cstr(&snap.language);
    let icon = cstr(&snap.icon_path);
    let lang = Lang::from_code(&snap.language);
    let saved_human = cstr(&format_size_human(snap.telemetry.saved_bytes));
    let local_cloud_human = cstr(&match lang {
        Lang::Id => format!(
            "{} lokal • {} cloud",
            format_size_human(snap.telemetry.local_cached_bytes),
            format_size_human(snap.telemetry.total_cloud_bytes),
        ),
        Lang::En => format!(
            "{} local • {} cloud",
            format_size_human(snap.telemetry.local_cached_bytes),
            format_size_human(snap.telemetry.total_cloud_bytes),
        ),
    });
    let mut handle: *mut c_void = std::ptr::null_mut();

    unsafe {
        onerust_ui_begin_update(
            summary.as_ptr(),
            cache_dir.as_ptr(),
            log_lvl.as_ptr(),
            language.as_ptr(),
            icon.as_ptr(),
            saved_human.as_ptr(),
            local_cloud_human.as_ptr(),
            snap.cache_max_gb as c_ulonglong,
            snap.telemetry.total_cloud_bytes as c_ulonglong,
            snap.telemetry.local_cached_bytes as c_ulonglong,
            snap.telemetry.saved_bytes as c_ulonglong,
            snap.telemetry.total_files as c_ulonglong,
            snap.telemetry.cached_files as c_ulonglong,
            snap.telemetry.pinned_files as c_ulonglong,
            snap.telemetry.cloud_only_files as c_ulonglong,
            if snap.systemd_ready { 1 } else { 0 },
            if snap.notifications_enabled { 1 } else { 0 },
            &mut handle,
        );
        for m in &snap.mounts {
            let mnt = cstr(&m.mountpoint);
            let disp = cstr(&m.display_mountpoint);
            let dname = cstr(&m.drive_name);
            let acc = cstr(&m.account);
            let skind = cstr(&m.status_kind);
            let status = cstr(&m.status_label);
            let detail = cstr(&m.detail_label);
            onerust_ui_push_row(
                handle,
                mnt.as_ptr(),
                disp.as_ptr(),
                dname.as_ptr(),
                acc.as_ptr(),
                skind.as_ptr(),
                status.as_ptr(),
                detail.as_ptr(),
                if m.active { 1 } else { 0 },
                if m.autostart { 1 } else { 0 },
            );
        }
        for ev in &snap.recent_events {
            let mnt = cstr(&ev.mountpoint);
            let badge = cstr(event_badge(ev.kind));
            let title = cstr(&ev.title);
            let sub = cstr(&ev.subtitle);
            onerust_ui_push_event(
                handle,
                mnt.as_ptr(),
                badge.as_ptr(),
                title.as_ptr(),
                sub.as_ptr(),
            );
        }
        for rf in &snap.radar_files {
            let full = cstr(&rf.full_path);
            let name = cstr(&rf.name);
            let rel = cstr(&rf.relative_path);
            let sz = cstr(&rf.size_label);
            let st = cstr(&rf.state);
            onerust_ui_push_radar(
                handle,
                full.as_ptr(),
                name.as_ptr(),
                rel.as_ptr(),
                sz.as_ptr(),
                st.as_ptr(),
                if rf.pinned { 1 } else { 0 },
            );
        }
        onerust_ui_commit_update(handle);
    }
}

fn show_alert(title: &str, body: &str, is_error: bool) {
    let t = cstr(title);
    let b = cstr(body);
    unsafe {
        onerust_ui_show_alert(t.as_ptr(), b.as_ptr(), if is_error { 1 } else { 0 });
    }
}

fn main() {
    let args = Args::parse();
    onerust_daemon::init_tracing("info");

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<UiCmd>();
    let _ = CMD_TX.set(cmd_tx.clone());

    let (tray_tx, mut tray_rx) = mpsc::unbounded_channel::<TrayAction>();
    let forward_tx = cmd_tx.clone();
    std::thread::spawn(move || {
        while let Some(ev) = tray_rx.blocking_recv() {
            let _ = forward_tx.send(UiCmd::Tray(ev));
        }
    });

    let cfg_path = args.config_file.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");

        rt.block_on(async move {
            let manager = std::sync::Arc::new(MountManager::new(cfg_path));
            let mut notifier = DesktopNotifier::new();
            let initial = match manager.snapshot().await {
                Ok(s) => s,
                Err(err) => {
                    error!(?err, "failed initial launcher snapshot");
                    crate::tray::unused_empty_snapshot_for_tests()
                }
            };
            notifier.process_snapshot(&initial).await;
            push_snapshot_to_gtk(&initial);

            let tray = TrayHandle::start(tray_tx, initial.clone()).await;
            if tray.is_some() {
                info!("OneRust StatusNotifierItem tray icon started");
            }

            let mut ticker = tokio::time::interval(std::time::Duration::from_millis(1200));
            let mut last_ui_digest = snapshot_digest(&initial);

            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        if let Ok(snap) = manager.snapshot().await {
                            notifier.process_snapshot(&snap).await;
                            let digest = snapshot_digest(&snap);
                            if digest != last_ui_digest {
                                last_ui_digest = digest;
                                push_snapshot_to_gtk(&snap);
                            }
                            if let Some(ref t) = tray {
                                t.update(snap).await;
                            }
                        }
                    }
                    maybe_cmd = cmd_rx.recv() => {
                        let Some(cmd) = maybe_cmd else { break; };
                        let should_quit =
                            handle_cmd(&manager, &tray, &mut notifier, cmd, &mut last_ui_digest).await;
                        if should_quit {
                            unsafe { onerust_ui_quit(); }
                            break;
                        }
                    }
                }
            }
        });
    });

    let exit_code = unsafe { onerust_ui_run(on_ui_action, if args.tray { 1 } else { 0 }) };
    if exit_code != 0 {
        std::process::exit(exit_code);
    }
}

fn snapshot_digest(s: &LauncherSnapshot) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

fn current_lang(manager: &MountManager) -> Lang {
    manager
        .load_config()
        .map(|c| Lang::from_code(&c.language))
        .unwrap_or(Lang::En)
}

async fn handle_cmd(
    manager: &std::sync::Arc<MountManager>,
    tray: &Option<TrayHandle>,
    notifier: &mut DesktopNotifier,
    cmd: UiCmd,
    last_ui_digest: &mut String,
) -> bool {
    let lang = current_lang(manager);
    match cmd {
        UiCmd::Tray(TrayAction::ShowWindow) => {
            unsafe { onerust_ui_show_window(); }
            refresh_all(manager, tray, notifier, last_ui_digest).await;
            false
        }
        UiCmd::Tray(TrayAction::OpenMount(mnt)) => {
            manager.open_in_file_manager(&mnt);
            false
        }
        UiCmd::Tray(TrayAction::ToggleMount { mountpoint, start }) => {
            let res = if start {
                manager.start_mount(&mountpoint).await
            } else {
                manager.stop_mount(&mountpoint).await
            };
            if let Err(err) = res {
                let title = match lang {
                    Lang::Id => "Gagal Mengubah Status Drive",
                    Lang::En => "Failed to Toggle Drive",
                };
                show_alert(title, &err.to_string(), true);
            }
            refresh_all(manager, tray, notifier, last_ui_digest).await;
            false
        }
        UiCmd::Tray(TrayAction::Refresh) => {
            refresh_all(manager, tray, notifier, last_ui_digest).await;
            false
        }
        UiCmd::Tray(TrayAction::Quit) => true,
        UiCmd::Action { action, arg1, arg2 } => {
            match action.as_str() {
                "refresh" => {
                    refresh_all(manager, tray, notifier, last_ui_digest).await;
                }
                "add_account" => {
                    if let Err(err) = manager.add_and_mount_account(&arg1).await {
                        let title = match lang {
                            Lang::Id => "Gagal Menambahkan Akun",
                            Lang::En => "Failed to Add Account",
                        };
                        show_alert(title, &err.to_string(), true);
                    }
                    refresh_all(manager, tray, notifier, last_ui_digest).await;
                }
                "start_mount" => {
                    if let Err(err) = manager.start_mount(&arg1).await {
                        let title = match lang {
                            Lang::Id => "Gagal Menjalankan Drive",
                            Lang::En => "Failed to Start Drive",
                        };
                        show_alert(title, &err.to_string(), true);
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(450)).await;
                    refresh_all(manager, tray, notifier, last_ui_digest).await;
                }
                "stop_mount" => {
                    if let Err(err) = manager.stop_mount(&arg1).await {
                        let title = match lang {
                            Lang::Id => "Gagal Menghentikan Drive",
                            Lang::En => "Failed to Stop Drive",
                        };
                        show_alert(title, &err.to_string(), true);
                    }
                    refresh_all(manager, tray, notifier, last_ui_digest).await;
                }
                "open_mount" => {
                    manager.open_in_file_manager(&arg1);
                }
                "set_autostart" => {
                    let enabled = arg2 == "1";
                    if let Err(err) = manager.set_autostart(&arg1, enabled).await {
                        let title = match lang {
                            Lang::Id => "Autostart Belum Tersedia",
                            Lang::En => "Autostart Unavailable",
                        };
                        show_alert(title, &err.to_string(), true);
                    }
                    refresh_all(manager, tray, notifier, last_ui_digest).await;
                }
                "rename_drive" => {
                    if let Err(err) = manager.rename_drive(&arg1, &arg2).await {
                        let title = match lang {
                            Lang::Id => "Gagal Mengubah Nama Drive",
                            Lang::En => "Failed to Rename Drive",
                        };
                        show_alert(title, &err.to_string(), true);
                    } else {
                        let (title, body) = match lang {
                            Lang::Id => (
                                "Nama Label Drive Diperbarui",
                                "Label baru akan tampil di Pengelola File saat folder dibuka ulang.",
                            ),
                            Lang::En => (
                                "Drive Label Updated",
                                "The updated label will appear in your file manager upon reopen.",
                            ),
                        };
                        show_alert(title, body, false);
                    }
                    refresh_all(manager, tray, notifier, last_ui_digest).await;
                }
                "reauth" => {
                    if let Err(err) = manager.authenticate_mount(&arg1).await {
                        let title = match lang {
                            Lang::Id => "Login Ulang Gagal",
                            Lang::En => "Re-authentication Failed",
                        };
                        show_alert(title, &err.to_string(), true);
                    } else {
                        let (title, body) = match lang {
                            Lang::Id => ("Login Berhasil", "Token akun berhasil diperbarui."),
                            Lang::En => ("Sign-In Succeeded", "Account credentials have been refreshed."),
                        };
                        show_alert(title, body, false);
                    }
                    refresh_all(manager, tray, notifier, last_ui_digest).await;
                }
                "remove_drive" => {
                    if let Err(err) = manager.remove_drive(&arg1).await {
                        let title = match lang {
                            Lang::Id => "Gagal Menghapus Drive",
                            Lang::En => "Failed to Disconnect Drive",
                        };
                        show_alert(title, &err.to_string(), true);
                    }
                    refresh_all(manager, tray, notifier, last_ui_digest).await;
                }
                "pin_file" => {
                    if let Err(err) = manager.pin_file_path(&arg1).await {
                        let title = match lang {
                            Lang::Id => "Gagal Menyematkan File",
                            Lang::En => "Failed to Pin File",
                        };
                        show_alert(title, &err.to_string(), true);
                    }
                    refresh_all(manager, tray, notifier, last_ui_digest).await;
                }
                "unpin_file" => {
                    if let Err(err) = manager.unpin_file_path(&arg1).await {
                        let title = match lang {
                            Lang::Id => "Gagal Melepas Sematan File",
                            Lang::En => "Failed to Unpin File",
                        };
                        show_alert(title, &err.to_string(), true);
                    }
                    refresh_all(manager, tray, notifier, last_ui_digest).await;
                }
                "dehydrate_file" => {
                    if let Err(err) = manager.dehydrate_file_path(&arg1).await {
                        let title = match lang {
                            Lang::Id => "Gagal Mengubah Jadi Cloud-Only",
                            Lang::En => "Failed to Dehydrate File",
                        };
                        show_alert(title, &err.to_string(), true);
                    }
                    refresh_all(manager, tray, notifier, last_ui_digest).await;
                }
                "free_cache" => {
                    match manager.free_unpinned_cache().await {
                        Ok(cnt) => {
                            let (title, body) = match lang {
                                Lang::Id => (
                                    "Pembersihan Cache Selesai",
                                    format!("{cnt} file tak disematkan dikembalikan ke mode Cloud-Only."),
                                ),
                                Lang::En => (
                                    "Cache Cleanup Complete",
                                    format!("{cnt} unpinned file(s) reverted to Cloud-Only placeholders."),
                                ),
                            };
                            show_alert(title, &body, false);
                        }
                        Err(err) => {
                            let title = match lang {
                                Lang::Id => "Gagal Membersihkan Cache",
                                Lang::En => "Cache Cleanup Error",
                            };
                            show_alert(title, &err.to_string(), true);
                        }
                    }
                    refresh_all(manager, tray, notifier, last_ui_digest).await;
                }
                "set_language" => {
                    let _ = manager.set_language(&arg1).await;
                    refresh_all(manager, tray, notifier, last_ui_digest).await;
                }
                "save_settings" => {
                    let mut parts = arg1.split('|');
                    let lvl = parts.next().unwrap_or("info");
                    let gb: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(10);
                    let notif = parts.next().map(|s| s != "0").unwrap_or(true);
                    let next_lang = parts.next().unwrap_or("id");
                    let new_cache = if arg2.trim().is_empty() {
                        None
                    } else {
                        Some(arg2.as_str())
                    };
                    if let Err(err) = manager
                        .update_global_settings(lvl, gb, notif, next_lang, new_cache)
                        .await
                    {
                        let title = match lang {
                            Lang::Id => "Gagal Menyimpan Pengaturan",
                            Lang::En => "Failed to Save Settings",
                        };
                        show_alert(title, &err.to_string(), true);
                    }
                    refresh_all(manager, tray, notifier, last_ui_digest).await;
                }
                _ => {}
            }
            false
        }
    }
}

async fn refresh_all(
    manager: &std::sync::Arc<MountManager>,
    tray: &Option<TrayHandle>,
    notifier: &mut DesktopNotifier,
    last_ui_digest: &mut String,
) {
    if let Ok(snap) = manager.snapshot().await {
        notifier.process_snapshot(&snap).await;
        *last_ui_digest = snapshot_digest(&snap);
        push_snapshot_to_gtk(&snap);
        if let Some(t) = tray {
            t.update(snap).await;
        }
    }
}
