#!/usr/bin/env bash
set -euo pipefail

BIN_DIR="${HOME}/.local/bin"
DATA_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}"
CONFIG_DIR="${XDG_CONFIG_HOME:-${HOME}/.config}"
CACHE_DIR="${XDG_CACHE_HOME:-${HOME}/.cache}"

PURGE_CACHE=0
for arg in "$@"; do
    case "$arg" in
        --purge-cache) PURGE_CACHE=1 ;;
        -h|--help)
            echo "Usage: $0 [--purge-cache]"
            exit 0
            ;;
        *)
            echo "Unknown option: $arg" >&2
            exit 1
            ;;
    esac
done

pkill -x onerust-ui >/dev/null 2>&1 || true

if command -v systemctl >/dev/null 2>&1; then
    while IFS= read -r unit; do
        [[ -n "$unit" ]] || continue
        systemctl --user stop "$unit" >/dev/null 2>&1 || true
        systemctl --user disable "$unit" >/dev/null 2>&1 || true
    done < <(systemctl --user list-units --all --type=service --no-legend 'onerust@*.service' 2>/dev/null | awk '{print $1}')
fi

rm -f \
    "${BIN_DIR}/onerust" \
    "${BIN_DIR}/onerust-auth" \
    "${BIN_DIR}/onerust-ui" \
    "${DATA_DIR}/applications/onerust.desktop" \
    "${CONFIG_DIR}/autostart/onerust-tray.desktop" \
    "${CONFIG_DIR}/systemd/user/onerust@.service" \
    "${DATA_DIR}/icons/hicolor/scalable/apps/onerust.svg" \
    "${DATA_DIR}/icons/hicolor/128x128/apps/onerust.png" \
    "${HOME}/.local/lib/qt5/plugins/dolphin/vcs/fileviewonerustplugin.so" \
    "${DATA_DIR}/kservices5/ServiceMenus/onerust.desktop" \
    "${DATA_DIR}/kio/servicemenus/onerust.desktop" \
    "${DATA_DIR}/nautilus-python/extensions/onerust_nautilus.py" \
    "${DATA_DIR}/nemo-python/extensions/onerust_nemo.py" \
    "${DATA_DIR}/caja-python/extensions/onerust_caja.py" \
    "${CONFIG_DIR}/environment.d/onerust.conf" \
    "${CONFIG_DIR}/plasma-workspace/env/onerust.sh"

rm -rf "${DATA_DIR}/icons/onerust"

if command -v systemctl >/dev/null 2>&1; then
    systemctl --user daemon-reload || true
fi

if [[ "${PURGE_CACHE}" -eq 1 ]]; then
    rm -rf "${CACHE_DIR}/onerust" "${CONFIG_DIR}/onerust"
    echo "Removed OneRust cache and config."
fi

echo "OneRust uninstall complete."
