#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RELEASE_DIR="${SCRIPT_DIR}/target/release"

BIN_DIR="${HOME}/.local/bin"
DATA_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}"
CONFIG_DIR="${XDG_CONFIG_HOME:-${HOME}/.config}"
CACHE_DIR="${XDG_CACHE_HOME:-${HOME}/.cache}"

APPS_DIR="${DATA_DIR}/applications"
ICON_BASE_DIR="${DATA_DIR}/icons/onerust"
HICOLOR_SCALABLE="${DATA_DIR}/icons/hicolor/scalable/apps"
HICOLOR_128="${DATA_DIR}/icons/hicolor/128x128/apps"
SYSTEMD_USER_DIR="${CONFIG_DIR}/systemd/user"
AUTOSTART_DIR="${CONFIG_DIR}/autostart"
QT_PLUGIN_DIR="${HOME}/.local/lib/qt5/plugins"
DOLPHIN_VCS_DIR="${QT_PLUGIN_DIR}/dolphin/vcs"
SERVICEMENU_KF5_DIR="${DATA_DIR}/kservices5/ServiceMenus"
SERVICEMENU_KF6_DIR="${DATA_DIR}/kio/servicemenus"
ENV_D_DIR="${CONFIG_DIR}/environment.d"
PLASMA_ENV_DIR="${CONFIG_DIR}/plasma-workspace/env"

INSTALL_AUTOSTART=1
for arg in "$@"; do
    case "$arg" in
        --no-autostart) INSTALL_AUTOSTART=0 ;;
        -h|--help)
            echo "Usage: $0 [--no-autostart]"
            exit 0
            ;;
        *)
            echo "Unknown option: $arg" >&2
            exit 1
            ;;
    esac
done

for bin in onerust onerust-auth onerust-ui; do
    if [[ ! -x "${RELEASE_DIR}/${bin}" ]]; then
        echo "Error: release binary not found at ${RELEASE_DIR}/${bin}" >&2
        echo "Run: cargo build --release --workspace" >&2
        exit 1
    fi
done

mkdir -p \
    "${BIN_DIR}" \
    "${APPS_DIR}" \
    "${ICON_BASE_DIR}" \
    "${HICOLOR_SCALABLE}" \
    "${HICOLOR_128}" \
    "${SYSTEMD_USER_DIR}" \
    "${AUTOSTART_DIR}" \
    "${DOLPHIN_VCS_DIR}" \
    "${SERVICEMENU_KF5_DIR}" \
    "${SERVICEMENU_KF6_DIR}" \
    "${ENV_D_DIR}" \
    "${PLASMA_ENV_DIR}"

for bin in onerust onerust-auth onerust-ui; do
    install -m 0755 "${RELEASE_DIR}/${bin}" "${BIN_DIR}/${bin}"
done

install -m 0644 "${SCRIPT_DIR}/packaging/icons/onerust.svg" "${ICON_BASE_DIR}/onerust.svg"
install -m 0644 "${SCRIPT_DIR}/packaging/icons/onerust.png" "${ICON_BASE_DIR}/onerust.png"
install -m 0644 "${SCRIPT_DIR}/packaging/icons/onerust-128.png" "${ICON_BASE_DIR}/onerust-128.png"
install -m 0644 "${SCRIPT_DIR}/packaging/icons/onerust.svg" "${HICOLOR_SCALABLE}/onerust.svg"
install -m 0644 "${SCRIPT_DIR}/packaging/icons/onerust-128.png" "${HICOLOR_128}/onerust.png"

sed "s|@BINDIR@|${BIN_DIR}|g" \
    "${SCRIPT_DIR}/packaging/onerust@.service.in" \
    > "${SYSTEMD_USER_DIR}/onerust@.service"

sed -e "s|@BINDIR@|${BIN_DIR}|g" -e "s|@ICON_EXEC@|${ICON_BASE_DIR}/onerust.svg|g" \
    "${SCRIPT_DIR}/packaging/onerust.desktop.in" \
    > "${APPS_DIR}/onerust.desktop"

if [[ "${INSTALL_AUTOSTART}" -eq 1 ]]; then
    sed -e "s|@BINDIR@|${BIN_DIR}|g" -e "s|@ICON_EXEC@|${ICON_BASE_DIR}/onerust.svg|g" \
        "${SCRIPT_DIR}/packaging/onerust-tray.desktop.in" \
        > "${AUTOSTART_DIR}/onerust-tray.desktop"
fi

sed "s|@BINDIR@|${BIN_DIR}|g" \
    "${SCRIPT_DIR}/packaging/onerust-servicemenu.desktop.in" \
    > "${SERVICEMENU_KF5_DIR}/onerust.desktop"
cp "${SERVICEMENU_KF5_DIR}/onerust.desktop" "${SERVICEMENU_KF6_DIR}/onerust.desktop"
chmod 0755 "${SERVICEMENU_KF5_DIR}/onerust.desktop" "${SERVICEMENU_KF6_DIR}/onerust.desktop"

# Multi-DE File Explorer Extensions (GNOME Files/Nautilus, Cinnamon Nemo, MATE Caja, Xfce Thunar)
NAUTILUS_EXT_DIR="${DATA_DIR}/nautilus-python/extensions"
NEMO_EXT_DIR="${DATA_DIR}/nemo-python/extensions"
CAJA_EXT_DIR="${DATA_DIR}/caja-python/extensions"
mkdir -p "${NAUTILUS_EXT_DIR}" "${NEMO_EXT_DIR}" "${CAJA_EXT_DIR}"
install -m 0644 "${SCRIPT_DIR}/packaging/file-explorers/onerust_nautilus.py" "${NAUTILUS_EXT_DIR}/onerust_nautilus.py"
install -m 0644 "${SCRIPT_DIR}/packaging/file-explorers/onerust_nemo.py" "${NEMO_EXT_DIR}/onerust_nemo.py"
install -m 0644 "${SCRIPT_DIR}/packaging/file-explorers/onerust_caja.py" "${CAJA_EXT_DIR}/onerust_caja.py"

if command -v python3 >/dev/null 2>&1; then
    THUNAR_UCA="${CONFIG_DIR}/Thunar/uca.xml"
    THUNAR_FRAG="${SCRIPT_DIR}/packaging/file-explorers/onerust-thunar-uca.xml"
    if [[ -f "${THUNAR_FRAG}" ]] && { command -v thunar >/dev/null 2>&1 || [[ -d "${CONFIG_DIR}/Thunar" ]]; }; then
        python3 - "${THUNAR_UCA}" "${THUNAR_FRAG}" "${BIN_DIR}" << 'PY'
import os, sys, xml.etree.ElementTree as ET
uca_path, frag_path, bindir = sys.argv[1], sys.argv[2], sys.argv[3]
os.makedirs(os.path.dirname(uca_path), exist_ok=True)
frag_root = ET.parse(frag_path).getroot()
if os.path.exists(uca_path):
    tree = ET.parse(uca_path)
    root = tree.getroot()
else:
    root = ET.Element("actions")
    tree = ET.ElementTree(root)
existing_ids = {el.findtext("unique-id") for el in root.findall("action")}
for act in frag_root.findall("action"):
    uid = act.findtext("unique-id")
    if uid in existing_ids:
        continue
    cmd = act.find("command")
    if cmd is not None and cmd.text:
        cmd.text = cmd.text.replace("@BINDIR@", bindir)
    root.append(act)
tree.write(uca_path, encoding="UTF-8", xml_declaration=True)
PY
    fi
fi

if [[ -x "${SCRIPT_DIR}/packaging/dolphin-plugin/build.sh" ]]; then
    if "${SCRIPT_DIR}/packaging/dolphin-plugin/build.sh" "${DOLPHIN_VCS_DIR}/fileviewonerustplugin.so"; then
        cat > "${ENV_D_DIR}/onerust.conf" << EOF
QT_PLUGIN_PATH=${QT_PLUGIN_DIR}:/usr/lib/x86_64-linux-gnu/qt5/plugins
EOF
        cat > "${PLASMA_ENV_DIR}/onerust.sh" << EOF
#!/usr/bin/env bash
export QT_PLUGIN_PATH="${QT_PLUGIN_DIR}:\${QT_PLUGIN_PATH:-/usr/lib/x86_64-linux-gnu/qt5/plugins}"
EOF
        chmod 0755 "${PLASMA_ENV_DIR}/onerust.sh"

        if command -v python3 >/dev/null 2>&1; then
            python3 - << 'PY'
import os
rc = os.path.expanduser("~/.config/dolphinrc")
lines = []
if os.path.exists(rc):
    with open(rc, "r", encoding="utf-8", errors="ignore") as f:
        lines = f.read().splitlines()
sec_idx = None
for i, l in enumerate(lines):
    if l.strip() == "[VersionControl]":
        sec_idx = i
        break
plugin_name = "OneRust"
if sec_idx is None:
    if lines and lines[-1] != "":
        lines.append("")
    lines.extend(["[VersionControl]", f"enabledPlugins={plugin_name}"])
else:
    end_idx = len(lines)
    key_idx = None
    for j in range(sec_idx + 1, len(lines)):
        s = lines[j].strip()
        if s.startswith("["):
            end_idx = j
            break
        if s.startswith("enabledPlugins="):
            key_idx = j
            break
    if key_idx is None:
        lines.insert(end_idx, f"enabledPlugins={plugin_name}")
    else:
        cur = lines[key_idx].split("=", 1)[1]
        items = [x.strip() for x in cur.split(",") if x.strip()]
        if plugin_name not in items:
            items.append(plugin_name)
        lines[key_idx] = "enabledPlugins=" + ",".join(items)
with open(rc, "w", encoding="utf-8") as f:
    f.write("\n".join(lines) + "\n")
PY
        fi

        QT_PLUGIN_PATH_VAL="${QT_PLUGIN_DIR}:${QT_PLUGIN_PATH:-/usr/lib/x86_64-linux-gnu/qt5/plugins}"
        if command -v dbus-update-activation-environment >/dev/null 2>&1; then
            QT_PLUGIN_PATH="${QT_PLUGIN_PATH_VAL}" \
                dbus-update-activation-environment --systemd QT_PLUGIN_PATH >/dev/null 2>&1 || true
        fi
        if command -v qdbus >/dev/null 2>&1; then
            qdbus org.kde.klauncher5 /KLauncher setLaunchEnv QT_PLUGIN_PATH "${QT_PLUGIN_PATH_VAL}" >/dev/null 2>&1 || true
        fi
        if command -v systemctl >/dev/null 2>&1; then
            systemctl --user set-environment QT_PLUGIN_PATH="${QT_PLUGIN_PATH_VAL}" >/dev/null 2>&1 || true
        fi
    fi
fi

if command -v systemctl >/dev/null 2>&1; then
    systemctl --user daemon-reload || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "${APPS_DIR}" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "${DATA_DIR}/icons/hicolor" >/dev/null 2>&1 || true
fi

echo "OneRust v0.1.0 installation complete!"
echo "  - Binaries       : ${BIN_DIR}/{onerust,onerust-auth,onerust-ui}"
echo "  - Launcher       : ${APPS_DIR}/onerust.desktop"
echo "  - Systemd Unit   : ${SYSTEMD_USER_DIR}/onerust@.service"
echo "  - File Explorers : Dolphin VCS/ServiceMenu, Nautilus, Nemo, Caja (+ Thunar when present)"
echo "  - Config/Cache   : ${CONFIG_DIR}/onerust & ${CACHE_DIR}/onerust"
if [[ "${INSTALL_AUTOSTART}" -eq 1 ]]; then
    echo "  - Tray Autostart : ${AUTOSTART_DIR}/onerust-tray.desktop"
fi
