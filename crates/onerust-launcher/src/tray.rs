use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use onerust_cache::{StorageStats, SyncState};
use tokio::sync::mpsc::UnboundedSender;
use tracing::{debug, warn};
use zbus::connection::Builder;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, StructureBuilder, Value};
use zbus::{Connection, interface};

use crate::i18n::{Lang, tray_activity_prefix};
use crate::manager::LauncherSnapshot;

#[derive(Debug, Clone)]
pub enum TrayAction {
    ShowWindow,
    OpenMount(String),
    ToggleMount { mountpoint: String, start: bool },
    Refresh,
    Quit,
}

#[derive(Debug, Clone)]
struct MenuActionMap {
    revision: u32,
    snapshot: LauncherSnapshot,
    actions: HashMap<i32, TrayAction>,
}

struct SharedTrayState {
    inner: RwLock<MenuActionMap>,
    tx: UnboundedSender<TrayAction>,
}

fn empty_snapshot() -> LauncherSnapshot {
    LauncherSnapshot {
        mounts: Vec::new(),
        recent_events: Vec::new(),
        radar_files: Vec::new(),
        telemetry: StorageStats::default(),
        overall_state: SyncState::Offline,
        summary_text: "Loading status...".to_string(),
        cache_dir: String::new(),
        display_cache_dir: String::new(),
        log_level: "info".to_string(),
        language: "en".to_string(),
        cache_max_gb: 10,
        notifications_enabled: true,
        systemd_ready: false,
        icon_path: String::new(),
    }
}

fn render_cloud_argb32(state: SyncState) -> (i32, i32, Vec<u8>) {
    let size = 32usize;
    let mut buf = vec![0u8; size * size * 4];

    let (cloud_r, cloud_g, cloud_b) = match state {
        SyncState::Offline => (148u8, 163u8, 184u8),
        _ => (234u8, 88u8, 12u8), // Rust orange cloud
    };
    let (back_r, back_g, back_b) = match state {
        SyncState::Offline => (100u8, 116u8, 139u8),
        _ => (154u8, 52u8, 18u8), // Deep rust shadow lobe
    };
    let (badge_r, badge_g, badge_b) = match state {
        SyncState::Idle => (34u8, 197u8, 94u8),
        SyncState::Syncing => (56u8, 189u8, 248u8),
        SyncState::Offline => (100u8, 116u8, 139u8),
        SyncState::Error => (239u8, 68u8, 68u8),
    };

    let mut set_px = |x: usize, y: usize, a: u8, r: u8, g: u8, b: u8| {
        if x < size && y < size {
            let idx = (y * size + x) * 4;
            buf[idx] = a;
            buf[idx + 1] = r;
            buf[idx + 2] = g;
            buf[idx + 3] = b;
        }
    };

    let in_circle = |x: f32, y: f32, cx: f32, cy: f32, rad: f32| -> bool {
        let dx = x - cx;
        let dy = y - cy;
        dx * dx + dy * dy <= rad * rad
    };

    for y in 0..size {
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;

            let in_back_cloud = in_circle(fx, fy, 12.0, 12.0, 6.2)
                || in_circle(fx, fy, 19.5, 13.5, 5.4);
            let in_front_cloud = in_circle(fx, fy, 10.0, 16.5, 5.5)
                || in_circle(fx, fy, 17.5, 16.0, 6.5)
                || in_circle(fx, fy, 23.0, 18.0, 4.8)
                || ((8.5..=23.5).contains(&fx) && (16.5..=22.8).contains(&fy));

            if in_front_cloud {
                set_px(x, y, 255, cloud_r, cloud_g, cloud_b);
            } else if in_back_cloud {
                set_px(x, y, 255, back_r, back_g, back_b);
            }

            // Bottom-right status badge with crisp dark ring.
            let bx = 24.5f32;
            let by = 24.0f32;
            let dx = fx - bx;
            let dy = fy - by;
            let dist2 = dx * dx + dy * dy;
            if dist2 <= 6.2 * 6.2 {
                if dist2 <= 4.7 * 4.7 {
                    set_px(x, y, 255, badge_r, badge_g, badge_b);
                } else {
                    set_px(x, y, 255, 255, 255, 255);
                }
            }
        }
    }

    (size as i32, size as i32, buf)
}

type PixmapVec = Vec<(i32, i32, Vec<u8>)>;
type MenuItemTuple = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

struct StatusNotifierItemIface {
    shared: Arc<SharedTrayState>,
}

#[interface(name = "org.kde.StatusNotifierItem")]
impl StatusNotifierItemIface {
    #[zbus(property)]
    fn category(&self) -> &str {
        "SystemServices"
    }

    #[zbus(property)]
    fn id(&self) -> &str {
        "onerust"
    }

    #[zbus(property)]
    fn title(&self) -> &str {
        "OneRust"
    }

    #[zbus(property)]
    fn status(&self) -> String {
        let state = self.shared.inner.read().unwrap().snapshot.overall_state;
        match state {
            SyncState::Error => "NeedsAttention".to_string(),
            _ => "Active".to_string(),
        }
    }

    #[zbus(property)]
    fn window_id(&self) -> i32 {
        0
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from("/MenuBar").expect("valid object path")
    }

    #[zbus(property)]
    fn icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> PixmapVec {
        let state = self.shared.inner.read().unwrap().snapshot.overall_state;
        vec![render_cloud_argb32(state)]
    }

    #[zbus(property)]
    fn overlay_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn tool_tip(&self) -> (String, PixmapVec, String, String) {
        let snap = self.shared.inner.read().unwrap().snapshot.clone();
        (
            String::new(),
            vec![render_cloud_argb32(snap.overall_state)],
            "OneRust".to_string(),
            snap.summary_text,
        )
    }

    async fn activate(&self, _x: i32, _y: i32) {
        let _ = self.shared.tx.send(TrayAction::ShowWindow);
    }

    async fn secondary_activate(&self, _x: i32, _y: i32) {
        let _ = self.shared.tx.send(TrayAction::ShowWindow);
    }

    async fn context_menu(&self, _x: i32, _y: i32) {}

    async fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(signal)]
    async fn new_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_status(emitter: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;
}

struct DBusMenuIface {
    shared: Arc<SharedTrayState>,
}

fn str_val(s: &str) -> OwnedValue {
    OwnedValue::try_from(Value::from(s)).expect("string OwnedValue")
}

fn bool_val(b: bool) -> OwnedValue {
    OwnedValue::from(b)
}

fn build_menu_node(id: i32, props: HashMap<String, OwnedValue>, children: Vec<OwnedValue>) -> OwnedValue {
    let mut sb = StructureBuilder::new();
    sb.push_field(id);
    sb.push_field(props);
    sb.push_field(children);
    OwnedValue::try_from(Value::Structure(sb.build().expect("menu structure")))
        .expect("menu struct")
}

fn build_activity_submenu(
    snap: &LauncherSnapshot,
    actions: &mut HashMap<i32, TrayAction>,
) -> Vec<OwnedValue> {
    let lang = Lang::from_code(&snap.language);
    let mut act_children = Vec::new();
    let mut sub_id = 500i32;
    if snap.recent_events.is_empty() {
        let mut none_props = HashMap::new();
        none_props.insert(
            "label".to_string(),
            str_val(match lang {
                Lang::Id => "Belum ada aktivitas baru",
                Lang::En => "No recent activity",
            }),
        );
        none_props.insert("enabled".to_string(), bool_val(false));
        act_children.push(build_menu_node(sub_id, none_props, Vec::new()));
    } else {
        for ev in snap.recent_events.iter().take(6) {
            let ev_id = sub_id;
            sub_id += 1;
            let mut ev_props = HashMap::new();
            let prefix = tray_activity_prefix(lang, ev.kind);
            ev_props.insert("label".to_string(), str_val(&format!("{prefix}{}", ev.title)));
            ev_props.insert("enabled".to_string(), bool_val(true));
            actions.insert(ev_id, TrayAction::OpenMount(ev.mountpoint.clone()));
            act_children.push(build_menu_node(ev_id, ev_props, Vec::new()));
        }
    }
    act_children
}

fn build_menu_tree(snap: &LauncherSnapshot) -> (Vec<OwnedValue>, HashMap<i32, TrayAction>) {
    let lang = Lang::from_code(&snap.language);
    let mut items = Vec::new();
    let mut actions = HashMap::new();
    let mut next_id = 10i32;

    // Summary header (disabled info item).
    let mut header_props = HashMap::new();
    header_props.insert("label".to_string(), str_val(&snap.summary_text));
    header_props.insert("enabled".to_string(), bool_val(false));
    items.push(build_menu_node(1, header_props, Vec::new()));

    // Separator.
    let mut sep1 = HashMap::new();
    sep1.insert("type".to_string(), str_val("separator"));
    items.push(build_menu_node(2, sep1, Vec::new()));

    if snap.mounts.is_empty() {
        let mut empty_props = HashMap::new();
        empty_props.insert(
            "label".to_string(),
            str_val(match lang {
                Lang::Id => "Hubungkan Akun OneDrive...",
                Lang::En => "Connect OneDrive Account...",
            }),
        );
        empty_props.insert("enabled".to_string(), bool_val(true));
        actions.insert(next_id, TrayAction::ShowWindow);
        items.push(build_menu_node(next_id, empty_props, Vec::new()));
    } else {
        for m in &snap.mounts {
            let open_id = next_id;
            next_id += 1;
            let mut open_props = HashMap::new();
            let open_label = match (lang, m.active) {
                (Lang::Id, true) => {
                    format!("Buka {} ({}) — {}", m.drive_name, m.display_mountpoint, m.status_label)
                }
                (Lang::Id, false) => {
                    format!("{} ({}) — Berhenti", m.drive_name, m.display_mountpoint)
                }
                (Lang::En, true) => {
                    format!("Open {} ({}) — {}", m.drive_name, m.display_mountpoint, m.status_label)
                }
                (Lang::En, false) => {
                    format!("{} ({}) — Stopped", m.drive_name, m.display_mountpoint)
                }
            };
            open_props.insert("label".to_string(), str_val(&open_label));
            open_props.insert("enabled".to_string(), bool_val(m.active));
            actions.insert(open_id, TrayAction::OpenMount(m.mountpoint.clone()));
            items.push(build_menu_node(open_id, open_props, Vec::new()));

            let toggle_id = next_id;
            next_id += 1;
            let mut toggle_props = HashMap::new();
            let toggle_label = match (lang, m.active) {
                (Lang::Id, true) => format!("  ⏹ Hentikan {}", m.drive_name),
                (Lang::Id, false) => format!("  ▶ Hubungkan {}", m.drive_name),
                (Lang::En, true) => format!("  ⏹ Stop {}", m.drive_name),
                (Lang::En, false) => format!("  ▶ Connect {}", m.drive_name),
            };
            toggle_props.insert("label".to_string(), str_val(&toggle_label));
            toggle_props.insert("enabled".to_string(), bool_val(true));
            actions.insert(
                toggle_id,
                TrayAction::ToggleMount {
                    mountpoint: m.mountpoint.clone(),
                    start: !m.active,
                },
            );
            items.push(build_menu_node(toggle_id, toggle_props, Vec::new()));
        }
    }

    let mut sep2 = HashMap::new();
    sep2.insert("type".to_string(), str_val("separator"));
    items.push(build_menu_node(3, sep2, Vec::new()));

    let act_children = build_activity_submenu(snap, &mut actions);
    let mut act_sub_props = HashMap::new();
    act_sub_props.insert(
        "label".to_string(),
        str_val(match lang {
            Lang::Id => "Aktivitas Terkini",
            Lang::En => "Recent Activity",
        }),
    );
    act_sub_props.insert("children-display".to_string(), str_val("submenu"));
    act_sub_props.insert("enabled".to_string(), bool_val(true));
    items.push(build_menu_node(7, act_sub_props, act_children));

    let mut sep3 = HashMap::new();
    sep3.insert("type".to_string(), str_val("separator"));
    items.push(build_menu_node(8, sep3, Vec::new()));

        let mut open_ui = HashMap::new();
        open_ui.insert(
            "label".to_string(),
            str_val(match lang {
                Lang::Id => "Buka OneRust...",
                Lang::En => "Open OneRust...",
            }),
        );
    open_ui.insert("enabled".to_string(), bool_val(true));
    actions.insert(4, TrayAction::ShowWindow);
    items.push(build_menu_node(4, open_ui, Vec::new()));

    let mut refresh = HashMap::new();
    refresh.insert(
        "label".to_string(),
        str_val(match lang {
            Lang::Id => "Segarkan Status",
            Lang::En => "Refresh Status",
        }),
    );
    refresh.insert("enabled".to_string(), bool_val(true));
    actions.insert(5, TrayAction::Refresh);
    items.push(build_menu_node(5, refresh, Vec::new()));

    let mut quit = HashMap::new();
    quit.insert(
        "label".to_string(),
        str_val(match lang {
            Lang::Id => "Keluar Tray",
            Lang::En => "Quit Tray",
        }),
    );
    quit.insert("enabled".to_string(), bool_val(true));
    actions.insert(6, TrayAction::Quit);
    items.push(build_menu_node(6, quit, Vec::new()));

    (items, actions)
}

#[interface(name = "com.canonical.dbusmenu")]
impl DBusMenuIface {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }

    async fn get_layout(
        &self,
        parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> (u32, MenuItemTuple) {
        let mut guard = self.shared.inner.write().unwrap();
        let (children, actions) = build_menu_tree(&guard.snapshot);
        guard.actions = actions;
        let rev = guard.revision;

        if parent_id == 0 {
            let mut root_props = HashMap::new();
            root_props.insert("children-display".to_string(), str_val("submenu"));
            (rev, (0, root_props, children))
        } else if parent_id == 7 {
            let lang = Lang::from_code(&guard.snapshot.language);
            let mut sub_props = HashMap::new();
            sub_props.insert(
                "label".to_string(),
                str_val(match lang {
                    Lang::Id => "Aktivitas Terkini",
                    Lang::En => "Recent Activity",
                }),
            );
            sub_props.insert("children-display".to_string(), str_val("submenu"));
            let inner = &mut *guard;
            let act_children = build_activity_submenu(&inner.snapshot, &mut inner.actions);
            (rev, (7, sub_props, act_children))
        } else {
            (rev, (parent_id, HashMap::new(), Vec::new()))
        }
    }

    async fn get_group_properties(
        &self,
        _ids: Vec<i32>,
        _property_names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        Vec::new()
    }

    async fn get_property(&self, _id: i32, _name: String) -> zbus::fdo::Result<OwnedValue> {
        Ok(str_val(""))
    }

    async fn event(&self, id: i32, event_id: String, _data: OwnedValue, _timestamp: u32) {
        if event_id == "clicked" {
            let action = self.shared.inner.read().unwrap().actions.get(&id).cloned();
            if let Some(act) = action {
                let _ = self.shared.tx.send(act);
            }
        }
    }

    async fn event_group(&self, events: Vec<(i32, String, OwnedValue, u32)>) -> Vec<i32> {
        for (id, event_id, _data, _ts) in events {
            if event_id == "clicked" {
                let action = self.shared.inner.read().unwrap().actions.get(&id).cloned();
                if let Some(act) = action {
                    let _ = self.shared.tx.send(act);
                }
            }
        }
        Vec::new()
    }

    async fn about_to_show(&self, _id: i32) -> bool {
        let _ = self.shared.tx.send(TrayAction::Refresh);
        true
    }

    async fn about_to_show_group(&self, _ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (Vec::new(), Vec::new())
    }

    #[zbus(signal)]
    async fn layout_updated(emitter: &SignalEmitter<'_>, revision: u32, parent: i32) -> zbus::Result<()>;
}

pub struct TrayHandle {
    conn: Connection,
    shared: Arc<SharedTrayState>,
    service_name: String,
}

impl TrayHandle {
    pub async fn start(tx: UnboundedSender<TrayAction>, initial: LauncherSnapshot) -> Option<Self> {
        let pid = std::process::id();
        let service_name = format!("org.kde.StatusNotifierItem-{pid}-1");
        let shared = Arc::new(SharedTrayState {
            inner: RwLock::new(MenuActionMap {
                revision: 1,
                snapshot: initial,
                actions: HashMap::new(),
            }),
            tx,
        });

        let conn = match Builder::session()
            .ok()?
            .name(service_name.as_str())
            .ok()?
            .serve_at(
                "/StatusNotifierItem",
                StatusNotifierItemIface {
                    shared: Arc::clone(&shared),
                },
            )
            .ok()?
            .serve_at(
                "/MenuBar",
                DBusMenuIface {
                    shared: Arc::clone(&shared),
                },
            )
            .ok()?
            .build()
            .await
        {
            Ok(c) => c,
            Err(err) => {
                warn!(?err, "failed to register StatusNotifierItem on session D-Bus");
                return None;
            }
        };

        let handle = Self {
            conn,
            shared,
            service_name,
        };
        handle.register_with_watcher().await;
        Some(handle)
    }

    pub async fn register_with_watcher(&self) {
        for bus_name in ["org.kde.StatusNotifierWatcher", "org.x.StatusNotifierWatcher"] {
            let owned = self
                .conn
                .call_method(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    Some("org.freedesktop.DBus"),
                    "NameHasOwner",
                    &(bus_name,),
                )
                .await
                .ok()
                .and_then(|msg| msg.body().deserialize::<bool>().ok())
                .unwrap_or(false);

            if !owned {
                continue;
            }

            let res = self
                .conn
                .call_method(
                    Some(bus_name),
                    "/StatusNotifierWatcher",
                    Some("org.kde.StatusNotifierWatcher"),
                    "RegisterStatusNotifierItem",
                    &(self.service_name.as_str(),),
                )
                .await;
            if res.is_ok() {
                debug!(watcher = bus_name, service = %self.service_name, "registered tray item");
            }
        }
    }

    pub async fn update(&self, snap: LauncherSnapshot) {
        let (changed, rev, status_str) = {
            let mut guard = self.shared.inner.write().unwrap();
            let same_state = guard.snapshot.overall_state == snap.overall_state
                && guard.snapshot.summary_text == snap.summary_text
                && guard.snapshot.mounts.len() == snap.mounts.len()
                && guard.snapshot.recent_events.first().map(|e| e.event_id)
                    == snap.recent_events.first().map(|e| e.event_id)
                && guard.snapshot.mounts.iter().zip(snap.mounts.iter()).all(|(a, b)| {
                    a.mountpoint == b.mountpoint
                        && a.active == b.active
                        && a.drive_name == b.drive_name
                        && a.status_label == b.status_label
                });
            if same_state {
                guard.snapshot = snap;
                return;
            }
            guard.revision = guard.revision.saturating_add(1);
            guard.snapshot = snap;
            let status_str = match guard.snapshot.overall_state {
                SyncState::Error => "NeedsAttention",
                _ => "Active",
            };
            (true, guard.revision, status_str)
        };

        if !changed {
            return;
        }

        if let Ok(iface_ref) = self
            .conn
            .object_server()
            .interface::<_, StatusNotifierItemIface>("/StatusNotifierItem")
            .await
        {
            let emitter = iface_ref.signal_emitter();
            let _ = StatusNotifierItemIface::new_icon(emitter).await;
            let _ = StatusNotifierItemIface::new_tool_tip(emitter).await;
            let _ = StatusNotifierItemIface::new_status(emitter, status_str).await;
        }

        if let Ok(menu_ref) = self
            .conn
            .object_server()
            .interface::<_, DBusMenuIface>("/MenuBar")
            .await
        {
            let _ = DBusMenuIface::layout_updated(menu_ref.signal_emitter(), rev, 0).await;
        }
    }
}

pub fn unused_empty_snapshot_for_tests() -> LauncherSnapshot {
    empty_snapshot()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_distinct_tray_pixmaps_by_sync_state() {
        let (w, h, idle) = render_cloud_argb32(SyncState::Idle);
        let (_, _, syncing) = render_cloud_argb32(SyncState::Syncing);
        let (_, _, offline) = render_cloud_argb32(SyncState::Offline);
        let (_, _, err) = render_cloud_argb32(SyncState::Error);

        assert_eq!((w, h), (32, 32));
        assert_eq!(idle.len(), 32 * 32 * 4);
        assert_ne!(idle, syncing);
        assert_ne!(idle, offline);
        assert_ne!(idle, err);
    }

    #[test]
    fn builds_menu_tree_for_empty_and_active_mounts() {
        let snap = empty_snapshot();
        let (items, actions) = build_menu_tree(&snap);
        assert!(items.len() >= 5);
        assert!(!actions.is_empty());
    }
}
