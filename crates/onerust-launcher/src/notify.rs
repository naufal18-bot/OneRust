use std::collections::HashMap;
use onerust_cache::SyncEventKind;
use tracing::debug;
use zbus::Connection;
use zbus::zvariant::Value;

use crate::i18n::Lang;
use crate::manager::{LauncherSnapshot, format_size_human};

/// Sends grouped desktop notifications (`org.freedesktop.Notifications`) ONLY for
/// newly arrived remote files (`SyncEventKind::RemoteAdded` with `notify_worthy = true`).
pub struct DesktopNotifier {
    initialized: bool,
    last_seen_by_mount: HashMap<String, u64>,
    conn: Option<Connection>,
}

impl Default for DesktopNotifier {
    fn default() -> Self {
        Self {
            initialized: false,
            last_seen_by_mount: HashMap::new(),
            conn: None,
        }
    }
}

impl DesktopNotifier {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn process_snapshot(&mut self, snap: &LauncherSnapshot) {
        if !self.initialized {
            for ev in &snap.recent_events {
                let entry = self
                    .last_seen_by_mount
                    .entry(ev.escaped_mount.clone())
                    .or_insert(0);
                if ev.event_id > *entry {
                    *entry = ev.event_id;
                }
            }
            self.initialized = true;
            return;
        }

        let mut new_files_by_mount: HashMap<String, (String, Vec<(String, Option<u64>)>)> =
            HashMap::new();

        for ev in &snap.recent_events {
            let prev_max = self
                .last_seen_by_mount
                .get(&ev.escaped_mount)
                .copied()
                .unwrap_or(0);
            if ev.event_id <= prev_max {
                continue;
            }
            if snap.notifications_enabled
                && ev.notify_worthy
                && ev.kind == SyncEventKind::RemoteAdded
            {
                new_files_by_mount
                    .entry(ev.escaped_mount.clone())
                    .or_insert_with(|| (ev.drive_name.clone(), Vec::new()))
                    .1
                    .push((ev.item_name.clone(), ev.size_bytes));
            }
        }

        for ev in &snap.recent_events {
            let entry = self
                .last_seen_by_mount
                .entry(ev.escaped_mount.clone())
                .or_insert(0);
            if ev.event_id > *entry {
                *entry = ev.event_id;
            }
        }

        if !snap.notifications_enabled || new_files_by_mount.is_empty() {
            return;
        }

        if self.conn.is_none() {
            self.conn = Connection::session().await.ok();
        }
        let Some(ref conn) = self.conn else {
            return;
        };

        let icon = if snap.icon_path.is_empty() {
            "onerust"
        } else {
            snap.icon_path.as_str()
        };
        let lang = Lang::from_code(&snap.language);

        for (_escaped, (drive_name, files)) in new_files_by_mount {
            let (summary, body) = format_batch_notification(lang, &drive_name, &files);
            let hints: HashMap<&str, Value<'_>> = HashMap::new();
            let actions: Vec<&str> = Vec::new();
            let res = conn
                .call_method(
                    Some("org.freedesktop.Notifications"),
                    "/org/freedesktop/Notifications",
                    Some("org.freedesktop.Notifications"),
                    "Notify",
                    &(
                        "OneRust",
                        0u32,
                        icon,
                        summary.as_str(),
                        body.as_str(),
                        actions,
                        hints,
                        5000i32,
                    ),
                )
                .await;
            if let Err(err) = res {
                debug!(?err, "failed to emit desktop notification");
            }
        }
    }
}

pub fn format_batch_notification(
    lang: Lang,
    drive_name: &str,
    files: &[(String, Option<u64>)],
) -> (String, String) {
    match lang {
        Lang::Id => {
            if files.len() == 1 {
                let (name, sz) = &files[0];
                let size_part = sz
                    .map(|b| format!(" ({})", format_size_human(b)))
                    .unwrap_or_default();
                return (
                    format!("File baru masuk — {drive_name}"),
                    format!("{name}{size_part} siap on-demand di folder OneRust Anda."),
                );
            }
            let preview: Vec<&str> = files.iter().take(3).map(|(n, _)| n.as_str()).collect();
            let suffix = if files.len() > 3 {
                format!(", +{} lainnya", files.len() - 3)
            } else {
                String::new()
            };
            (
                format!("{} file baru masuk — {drive_name}", files.len()),
                format!("{}{}", preview.join(", "), suffix),
            )
        }
        Lang::En => {
            if files.len() == 1 {
                let (name, sz) = &files[0];
                let size_part = sz
                    .map(|b| format!(" ({})", format_size_human(b)))
                    .unwrap_or_default();
                return (
                    format!("New cloud file — {drive_name}"),
                    format!("{name}{size_part} is ready on-demand in your OneRust folder."),
                );
            }
            let preview: Vec<&str> = files.iter().take(3).map(|(n, _)| n.as_str()).collect();
            let suffix = if files.len() > 3 {
                format!(", +{} more", files.len() - 3)
            } else {
                String::new()
            };
            (
                format!("{} new cloud files — {drive_name}", files.len()),
                format!("{}{}", preview.join(", "), suffix),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_single_and_batch_notifications() {
        let (s1, b1) =
            format_batch_notification(Lang::Id, "Personal", &[("Laporan.pdf".into(), Some(2048))]);
        assert!(s1.contains("File baru masuk"));
        assert!(b1.contains("Laporan.pdf"));

        let (sm, bm) = format_batch_notification(
            Lang::En,
            "Work",
            &[
                ("a.txt".into(), None),
                ("b.txt".into(), None),
                ("c.txt".into(), None),
                ("d.txt".into(), None),
            ],
        );
        assert!(sm.contains("4 new cloud files"));
        assert!(bm.contains("+1 more"));
    }
}
