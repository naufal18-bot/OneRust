<p align="center">
  <img src="packaging/icons/onerust-128.png" alt="OneRust" width="128" height="128" />
</p>

# OneRust (`v0.1.0`)

**OneRust** is a fast, lightweight Microsoft OneDrive **Files On-Demand** FUSE3 client for Linux, written in Rust for instant directory browsing, sparse chunk hydration, and clean multi-account desktop integration.

## Highlights

- **True Files On-Demand (`256 KiB` Sparse Chunks)**: Browse entire OneDrive trees immediately without waiting for folder downloads. Files remain `cloud` placeholders (`0` local content bytes) until you explicitly click/open or pin them offline.
- **Anti-Thumbnailer & Anti-Preload Shield**: Tracks `/proc/<pid>/stat` ancestor `PPid` trees (`kio_thumbnail`, `gs`, `pdftoppm`, `mutool`, `tumblerd`) and blocks background gallery sibling preloads (`nomacs`, `gwenview`, `eog`, `loupe`, `ristretto`) so opening 1 image downloads only that image.
- **Cloud Thumbnails Without Hydration**: Fetches lightweight Graph API thumbnails directly into Freedesktop `~/.cache/thumbnails/` so image previews appear while files stay cloud-only.
- **Frosted Glass Control Console (`onerust-ui`)**:
  - Multi-account mount management, start/stop toggles, login autostart, and safe cross-disk cache relocation.
  - **Telemetry Ring** (`Disk Saved`) comparing local cached vs total cloud footprint.
  - **On-Demand Radar** with live search, status filter pills (`All`, `Pinned`, `Cached`, `Cloud`), 1-click **Pin Offline**, **Unpin**, **Cloud-Only**, and **Free Unpinned Cache**.
  - **Bilingual Support** (`English` default / `Bahasa Indonesia` switchable in Settings) across the app, D-Bus System Tray (`StatusNotifierItem`), and desktop notifications.
- **Multi-File Explorer Support**:
  - **KDE Dolphin**: Native Qt5 C++ overlay badge plugin ([`fileviewonerustplugin.cpp`](packaging/dolphin-plugin/fileviewonerustplugin.cpp)) + ServiceMenu.
  - **GNOME Files (Nautilus)**, **Cinnamon Nemo**, **MATE Caja**: Python status emblem & context-menu extensions ([`packaging/file-explorers/`](packaging/file-explorers/)).
  - **Xfce Thunar**: Custom actions ([`onerust-thunar-uca.xml`](packaging/file-explorers/onerust-thunar-uca.xml)).

## Architecture

| Crate | Purpose |
| --- | --- |
| [`crates/onerust-graph`](crates/onerust-graph) | OAuth2 PKCE + CSRF `state` verification, HTTP/2 client, CDN `Range` redirect handling, per-host `429` rate limiter, `QuickXorHash`, Microsoft Graph v1.0 client |
| [`crates/onerust-cache`](crates/onerust-cache) | `redb` ACID metadata store, `Slab` inode arena, `256 KiB` sparse chunk bitmap + `fallocate(FALLOC_FL_PUNCH_HOLE)` LRU evictor, `P0`/`P1`/`P2` download scheduler, `DeltaSynchronizer`, resumable `UploadWorker` |
| [`crates/onerust-fuse`](crates/onerust-fuse) | Async `fuse3::raw::Filesystem` (`onerust`) with per-handle opener classification, `readdirplus`, and `user.onerust.*` extended attributes |
| [`crates/onerust-daemon`](crates/onerust-daemon) | YAML config (`~/.config/onerust/config.yml`), Freedesktop cloud thumbnail writer, systemd user D-Bus client (`onerust@.service`), live telemetry reporter |
| [`crates/onerust-cli`](crates/onerust-cli) | `onerust` CLI (`--auth-only`, `--pin`, `--dehydrate`, `--wipe-cache`, `--version`) |
| [`crates/onerust-auth-helper`](crates/onerust-auth-helper) | Ephemeral WebKit2GTK OAuth popup binary (`onerust-auth`) |
| [`crates/onerust-launcher`](crates/onerust-launcher) | GTK3 glassmorphism console & D-Bus System Tray (`onerust-ui`) |

## Installation

### Debian / Ubuntu / Kubuntu (`.deb`)

Download the pre-built package from [**GitHub Releases (`v0.1.0`)**](https://github.com/naufal18-bot/OneRust/releases/download/v0.1.0/onerust_0.1.0_amd64.deb) ([all releases](https://github.com/naufal18-bot/OneRust/releases)) and install:

```bash
sudo apt install ./onerust_0.1.0_amd64.deb
```

Or build the `.deb` package from source:

```bash
cargo build --release --workspace
./packaging/build-deb.sh
sudo apt install ./dist/onerust_0.1.0_amd64.deb
```

### Build & User-Space Install (No `sudo` Required)

```bash
cargo test --workspace
cargo build --release --workspace
./install.sh
```

Launch `onerust-ui` from your application menu or run:

```bash
onerust-ui
```

## Security

See [`SECURITY.md`](SECURITY.md) for OAuth2 PKCE + CSRF `state` validation, ephemeral WebView isolation, symlink-hardened cache relocation, and input sanitization details.

## License

Licensed under the [MIT License](LICENSE).
