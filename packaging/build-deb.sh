#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
RELEASE_DIR="${ROOT_DIR}/target/release"

VERSION="$(grep -m1 '^version = ' "${ROOT_DIR}/Cargo.toml" | sed -E 's/version = "(.*)"/\1/')"
ARCH="$(dpkg --print-architecture 2>/dev/null || echo amd64)"
STAGE_DIR="${ROOT_DIR}/target/deb-pkg"
DIST_DIR="${ROOT_DIR}/dist"
DEB_PATH="${DIST_DIR}/onerust_${VERSION}_${ARCH}.deb"

for bin in onerust onerust-auth onerust-ui; do
    if [[ ! -x "${RELEASE_DIR}/${bin}" ]]; then
        echo "Error: missing release binary ${RELEASE_DIR}/${bin}. Run cargo build --release --workspace first." >&2
        exit 1
    fi
done

if ! command -v dpkg-deb >/dev/null 2>&1; then
    echo "Error: dpkg-deb not installed." >&2
    exit 1
fi

rm -rf "${STAGE_DIR}"
mkdir -p \
    "${DIST_DIR}" \
    "${STAGE_DIR}/DEBIAN" \
    "${STAGE_DIR}/usr/bin" \
    "${STAGE_DIR}/usr/lib/systemd/user" \
    "${STAGE_DIR}/usr/share/applications" \
    "${STAGE_DIR}/etc/xdg/autostart" \
    "${STAGE_DIR}/usr/share/icons/onerust" \
    "${STAGE_DIR}/usr/share/icons/hicolor/scalable/apps" \
    "${STAGE_DIR}/usr/share/icons/hicolor/128x128/apps" \
    "${STAGE_DIR}/usr/share/kservices5/ServiceMenus" \
    "${STAGE_DIR}/usr/share/kio/servicemenus" \
    "${STAGE_DIR}/usr/share/nautilus-python/extensions" \
    "${STAGE_DIR}/usr/share/nemo-python/extensions" \
    "${STAGE_DIR}/usr/share/caja-python/extensions" \
    "${STAGE_DIR}/usr/share/onerust"

for bin in onerust onerust-auth onerust-ui; do
    install -m 0755 "${RELEASE_DIR}/${bin}" "${STAGE_DIR}/usr/bin/${bin}"
done

install -m 0644 "${SCRIPT_DIR}/icons/onerust.svg" "${STAGE_DIR}/usr/share/icons/onerust/onerust.svg"
install -m 0644 "${SCRIPT_DIR}/icons/onerust.png" "${STAGE_DIR}/usr/share/icons/onerust/onerust.png"
install -m 0644 "${SCRIPT_DIR}/icons/onerust-128.png" "${STAGE_DIR}/usr/share/icons/onerust/onerust-128.png"
install -m 0644 "${SCRIPT_DIR}/icons/onerust.svg" "${STAGE_DIR}/usr/share/icons/hicolor/scalable/apps/onerust.svg"
install -m 0644 "${SCRIPT_DIR}/icons/onerust-128.png" "${STAGE_DIR}/usr/share/icons/hicolor/128x128/apps/onerust.png"

sed "s|@BINDIR@|/usr/bin|g" \
    "${SCRIPT_DIR}/onerust@.service.in" \
    > "${STAGE_DIR}/usr/lib/systemd/user/onerust@.service"

sed -e "s|@BINDIR@|/usr/bin|g" -e "s|@ICON_EXEC@|onerust|g" \
    "${SCRIPT_DIR}/onerust.desktop.in" \
    > "${STAGE_DIR}/usr/share/applications/onerust.desktop"

sed -e "s|@BINDIR@|/usr/bin|g" -e "s|@ICON_EXEC@|onerust|g" \
    "${SCRIPT_DIR}/onerust-tray.desktop.in" \
    > "${STAGE_DIR}/etc/xdg/autostart/onerust-tray.desktop"

sed "s|@BINDIR@|/usr/bin|g" \
    "${SCRIPT_DIR}/onerust-servicemenu.desktop.in" \
    > "${STAGE_DIR}/usr/share/kservices5/ServiceMenus/onerust.desktop"
cp "${STAGE_DIR}/usr/share/kservices5/ServiceMenus/onerust.desktop" \
   "${STAGE_DIR}/usr/share/kio/servicemenus/onerust.desktop"
chmod 0755 \
    "${STAGE_DIR}/usr/share/kservices5/ServiceMenus/onerust.desktop" \
    "${STAGE_DIR}/usr/share/kio/servicemenus/onerust.desktop"

install -m 0644 "${SCRIPT_DIR}/file-explorers/onerust_nautilus.py" \
    "${STAGE_DIR}/usr/share/nautilus-python/extensions/onerust_nautilus.py"
install -m 0644 "${SCRIPT_DIR}/file-explorers/onerust_nemo.py" \
    "${STAGE_DIR}/usr/share/nemo-python/extensions/onerust_nemo.py"
install -m 0644 "${SCRIPT_DIR}/file-explorers/onerust_caja.py" \
    "${STAGE_DIR}/usr/share/caja-python/extensions/onerust_caja.py"
sed "s|@BINDIR@|/usr/bin|g" \
    "${SCRIPT_DIR}/file-explorers/onerust-thunar-uca.xml" \
    > "${STAGE_DIR}/usr/share/onerust/thunar-uca.xml"
chmod 0644 "${STAGE_DIR}/usr/share/onerust/thunar-uca.xml"

# Include Dolphin Qt5 VCS plugin if Qt5 headers & Dolphin VCS libs exist on the build host.
if [[ -x "${SCRIPT_DIR}/dolphin-plugin/build.sh" ]] && [[ -f /usr/lib/x86_64-linux-gnu/libdolphinvcs.so.5 ]]; then
    mkdir -p "${STAGE_DIR}/usr/lib/x86_64-linux-gnu/qt5/plugins/dolphin/vcs"
    "${SCRIPT_DIR}/dolphin-plugin/build.sh" \
        "${STAGE_DIR}/usr/lib/x86_64-linux-gnu/qt5/plugins/dolphin/vcs/fileviewonerustplugin.so" || true
fi

INSTALLED_KB="$(du -sk "${STAGE_DIR}/usr" "${STAGE_DIR}/etc" | awk '{s+=$1} END {print s}')"

cat > "${STAGE_DIR}/DEBIAN/control" << EOF
Package: onerust
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${INSTALLED_KB}
Maintainer: OneRust Project <https://github.com/naufal18-bot/OneRust>
Depends: fuse3, libc6 (>= 2.34), libgtk-3-0t64 | libgtk-3-0, libgdk-pixbuf-2.0-0, libx11-6, libwebkit2gtk-4.1-0
Recommends: dolphin, libdolphinvcs5
Suggests: python3-nautilus, python3-nemo, python3-caja, thunar
Description: On-demand OneDrive FUSE3 client for Linux
 OneRust provides Files On-Demand access to Microsoft OneDrive on Linux
 with sparse 256 KiB chunk hydration, viewer/thumbnailer preload shield,
 bilingual (Indonesian/English) frosted glass desktop UI, System Tray monitor,
 and integrations for KDE Dolphin, GNOME Files (Nautilus), Nemo, Caja, and Thunar.
EOF

cat > "${STAGE_DIR}/DEBIAN/postinst" << 'EOF'
#!/usr/bin/env bash
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database /usr/share/applications >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t /usr/share/icons/hicolor >/dev/null 2>&1 || true
fi
EOF
chmod 0755 "${STAGE_DIR}/DEBIAN/postinst"

cat > "${STAGE_DIR}/DEBIAN/postrm" << 'EOF'
#!/usr/bin/env bash
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database /usr/share/applications >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t /usr/share/icons/hicolor >/dev/null 2>&1 || true
fi
EOF
chmod 0755 "${STAGE_DIR}/DEBIAN/postrm"

chmod -R go-w "${STAGE_DIR}/usr" "${STAGE_DIR}/etc"

dpkg-deb --build --root-owner-group "${STAGE_DIR}" "${DEB_PATH}"
echo "Built Debian package: ${DEB_PATH}"
