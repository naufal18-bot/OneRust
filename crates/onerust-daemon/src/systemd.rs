use std::path::Path;
use anyhow::Result;
use zbus::Connection;
use zbus::zvariant::OwnedObjectPath;

/// Pure-Rust implementation of `systemd-escape -p` for mountpoint unit instance names.
pub fn systemd_escape_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim_matches('/');
    if trimmed.is_empty() {
        return "-".to_string();
    }

    let bytes = trimmed.as_bytes();
    let mut out = String::with_capacity(bytes.len() * 2);
    let mut prev_slash = false;

    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'/' {
            if !prev_slash {
                out.push('-');
                prev_slash = true;
            }
            continue;
        }
        prev_slash = false;

        if b == b'.' {
            if idx == 0 {
                out.push_str("\\x2e");
            } else {
                out.push('.');
            }
            continue;
        }

        let is_unquoted = b.is_ascii_alphanumeric() || b == b'_' || b == b':';
        if is_unquoted {
            out.push(b as char);
        } else {
            out.push_str(&format!("\\x{b:02x}"));
        }
    }
    out
}

/// Pure-Rust implementation of `systemd-escape -u -p` to recover the absolute path.
pub fn systemd_unescape_path(escaped: &str) -> String {
    if escaped == "-" || escaped.is_empty() {
        return "/".to_string();
    }
    let bytes = escaped.as_bytes();
    let mut raw: Vec<u8> = Vec::with_capacity(bytes.len() + 1);
    raw.push(b'/');

    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'-' {
            raw.push(b'/');
            i += 1;
        } else if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1] == b'x'
            && let Ok(val) = u8::from_str_radix(&escaped[i + 2..i + 4], 16)
        {
            raw.push(val);
            i += 4;
        } else {
            raw.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&raw).into_owned()
}

pub fn unit_name_for_escaped(escaped_mount: &str) -> String {
    format!("onerust@{escaped_mount}.service")
}

/// Async D-Bus client for `org.freedesktop.systemd1` user units (`onerust@<escaped>.service`).
pub struct SystemdClient {
    conn: Connection,
}

impl SystemdClient {
    pub async fn connect_session() -> Result<Self> {
        let conn = Connection::session().await?;
        Ok(Self { conn })
    }

    pub async fn unit_is_active(&self, unit: &str) -> Result<bool> {
        let reply = self
            .conn
            .call_method(
                Some("org.freedesktop.systemd1"),
                "/org/freedesktop/systemd1",
                Some("org.freedesktop.systemd1.Manager"),
                "GetUnit",
                &(unit,),
            )
            .await;

        let Ok(msg) = reply else {
            return Ok(false);
        };
        let unit_path: OwnedObjectPath = msg.body().deserialize()?;
        let prop_msg = self
            .conn
            .call_method(
                Some("org.freedesktop.systemd1"),
                unit_path.as_str(),
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &("org.freedesktop.systemd1.Unit", "ActiveState"),
            )
            .await?;
        let state: zbus::zvariant::OwnedValue = prop_msg.body().deserialize()?;
        let state_str = state.downcast_ref::<&str>().unwrap_or_default();
        Ok(state_str == "active")
    }

    pub async fn unit_set_active(&self, unit: &str, active: bool) -> Result<()> {
        let method = if active { "StartUnit" } else { "StopUnit" };
        let _ = self
            .conn
            .call_method(
                Some("org.freedesktop.systemd1"),
                "/org/freedesktop/systemd1",
                Some("org.freedesktop.systemd1.Manager"),
                method,
                &(unit, "replace"),
            )
            .await?;
        Ok(())
    }

    pub async fn unit_is_enabled(&self, unit: &str) -> Result<bool> {
        let msg = self
            .conn
            .call_method(
                Some("org.freedesktop.systemd1"),
                "/org/freedesktop/systemd1",
                Some("org.freedesktop.systemd1.Manager"),
                "GetUnitFileState",
                &(unit,),
            )
            .await?;
        let state: String = msg.body().deserialize()?;
        Ok(state == "enabled")
    }

    pub async fn unit_set_enabled(&self, unit: &str, enabled: bool) -> Result<()> {
        if enabled {
            let _ = self
                .conn
                .call_method(
                    Some("org.freedesktop.systemd1"),
                    "/org/freedesktop/systemd1",
                    Some("org.freedesktop.systemd1.Manager"),
                    "EnableUnitFiles",
                    &(vec![unit], false, true),
                )
                .await?;
        } else {
            let _ = self
                .conn
                .call_method(
                    Some("org.freedesktop.systemd1"),
                    "/org/freedesktop/systemd1",
                    Some("org.freedesktop.systemd1.Manager"),
                    "DisableUnitFiles",
                    &(vec![unit], false),
                )
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_systemd_escape_path_vectors() {
        assert_eq!(
            systemd_escape_path(Path::new("/home/user/OneDrive")),
            "home-user-OneDrive"
        );
        assert_eq!(
            systemd_escape_path(Path::new("/home/user/My Drive/work-1.dir/.hidden")),
            r"home-user-My\x20Drive-work\x2d1.dir-.hidden"
        );
        assert_eq!(systemd_escape_path(Path::new("/")), "-");
        assert_eq!(systemd_escape_path(Path::new("/.leading")), r"\x2eleading");
    }

    #[test]
    fn unescapes_systemd_path_roundtrip() {
        let samples = [
            "/home/user/OneDrive",
            "/home/user/OneDrive-Sync",
            "/home/user/My Drive/work-1.dir/.hidden",
            "/.leading",
        ];
        for p in samples {
            let esc = systemd_escape_path(Path::new(p));
            assert_eq!(systemd_unescape_path(&esc), p);
        }
        assert_eq!(systemd_unescape_path("-"), "/");
    }
}
