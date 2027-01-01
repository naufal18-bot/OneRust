# Changelog

## [0.1.0] - 2026-12-31

### Added
- **Initial Release of `OneRust` (`v0.1.0`)**: Clean-room FUSE3 Files On-Demand client (`onerust`, `onerust-ui`, `onerust-auth`), systemd user unit (`onerust@.service`), FUSE filesystem identity (`onerust`), extended attributes (`user.onerust.*`), and Rust-colored layered OneDrive cloud iconography (`onerust.svg`, `onerust.png`).
- **True On-Demand Sparse Hydration & Preload Shield**: `256 KiB` chunk bitmap, `redb` ACID persistence, background `P1Prefetch` completion for interactive opens (`<= 32 MiB`), child-thumbnailer `PPid` shield (`gs`, `pdftoppm`, `mutool`, `tumblerd`, `kio_thumbnail`), and viewer sibling-preload blocker (`nomacs`, `gwenview`, `eog`, `loupe`, `ristretto`) so opening 1 image only downloads that image.
- **Frosted Glass Desktop Console (`onerust-ui`)**: KWin translucent blur, Cairo **Telemetry Ring** (`Ruang Dihemat / Disk Saved`), searchable/filterable **On-Demand Radar** with `CLOUD` / `CACHED` / `PINNED` state chips, 1-click **Pin Offline**, **Unpin**, **Cloud-Only**, and **Free Unpinned Cache** controls, plus safe cross-disk cache relocation.
- **Multi-File Explorer Support**: KDE Dolphin (`fileviewonerustplugin.so` with Qt main-thread `QFileSystemWatcher` + ServiceMenu), GNOME Files / Nautilus (`nautilus-python`), Cinnamon Nemo (`nemo-python`), MATE Caja (`caja-python`), and Xfce Thunar (`uca.xml`).
- **Bilingual Support (Indonesian & English)**: Live language selector (`id` / `en`) persisted in `~/.config/onerust/config.yml`, applied across the desktop UI, D-Bus System Tray (`StatusNotifierItem`), and desktop notifications.
- **Debian Package Builder & Security Hardening**: Added `packaging/build-deb.sh` building `dist/onerust_0.1.0_amd64.deb`, OAuth2 PKCE + CSRF `state` validation, symlink-safe cache relocation, and `SECURITY.md`.
