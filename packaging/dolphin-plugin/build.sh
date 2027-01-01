#!/usr/bin/env bash
set -euo pipefail

SRC_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
OUT_PATH="${1:-${SRC_DIR}/fileviewonerustplugin.so}"

MOC_BIN="$(command -v moc || true)"
if [[ -z "${MOC_BIN}" && -x /usr/lib/qt5/bin/moc ]]; then
    MOC_BIN="/usr/lib/qt5/bin/moc"
fi

if [[ -z "${MOC_BIN}" ]] || ! command -v g++ >/dev/null 2>&1; then
    echo "Peringatan: g++ atau Qt5 moc tidak ditemukan; melewati build plugin overlay Dolphin." >&2
    exit 1
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

"${MOC_BIN}" \
    -I "${SRC_DIR}" \
    -I /usr/include/x86_64-linux-gnu/qt5 \
    -I /usr/include/x86_64-linux-gnu/qt5/QtCore \
    "${SRC_DIR}/fileviewonerustplugin.hpp" \
    -o "${WORK_DIR}/moc_hpp.cpp"

"${MOC_BIN}" \
    -I "${SRC_DIR}" \
    -I /usr/include/x86_64-linux-gnu/qt5 \
    -I /usr/include/x86_64-linux-gnu/qt5/QtCore \
    -I /usr/include/KF5/KCoreAddons \
    "${SRC_DIR}/fileviewonerustplugin.cpp" \
    -o "${WORK_DIR}/fileviewonerustplugin.moc"

mkdir -p "$(dirname "${OUT_PATH}")"
g++ -shared -fPIC -O2 -std=c++17 \
    -I "${WORK_DIR}" -I "${SRC_DIR}" \
    -I /usr/include/x86_64-linux-gnu/qt5 \
    -I /usr/include/x86_64-linux-gnu/qt5/QtCore \
    -I /usr/include/x86_64-linux-gnu/qt5/QtWidgets \
    -I /usr/include/KF5/KCoreAddons \
    "${SRC_DIR}/fileviewonerustplugin.cpp" \
    "${WORK_DIR}/moc_hpp.cpp" \
    -Wl,--no-undefined \
    /usr/lib/x86_64-linux-gnu/libdolphinvcs.so.5 \
    /usr/lib/x86_64-linux-gnu/libKF5KIOCore.so.5 \
    -lKF5CoreAddons -lQt5Core -lQt5Widgets \
    -o "${OUT_PATH}"
