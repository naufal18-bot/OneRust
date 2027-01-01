# Security Policy & Audit Notes (`OneRust` v0.1.0)

## Supported Versions

| Version | Supported |
| ------- | --------- |
| 0.1.x   | Yes       |

## Security Controls Implemented

1. **OAuth2 PKCE (S256) + CSRF `state` Validation** (`crates/onerust-graph/src/auth/oauth2.rs`):
   - Every loopback and interactive OAuth2 flow generates 32 bytes of `OsRng` PKCE verifier (`S256`) and a 24-byte `OsRng` `state` token verified with length-safe bitwise comparison before exchanging authorization codes.
   - `auth_tokens.json` and `config.yml` are written with strict `0600` file permissions inside `0700` directories.
   - Standalone `onerust-auth` uses an **ephemeral** `WebKitWebContext` (`webkit_web_context_new_ephemeral`) so browser cookies and credentials are never persisted to disk after authentication finishes.

2. **Cross-Disk Cache Relocation Safety** (`crates/onerust-launcher/src/manager.rs`):
   - Destination paths for `--cache-dir` / GUI cache relocation must be absolute paths.
   - Recursive cross-filesystem migration skips/rejects symlinks (`ft.is_symlink()`) to prevent symlink traversal outside the staging directory.

3. **Background Thumbnailer & Gallery-Preloader Isolation** (`crates/onerust-cache/src/scheduler.rs`):
   - Inspects process names, commandlines, and up to 4 ancestor `PPid`s in `/proc/<pid>/stat` so spawned child thumbnailers (`gs`, `pdftoppm`, `mutool`, `ffmpegthumbnailer`, `tumblerd`, `kio_thumbnail`) and background viewer sibling preloaders (`nomacs`, `gwenview`, `eog`, `loupe`) never trigger silent full-file cloud downloads of unclicked items.

4. **Safe Config & FFI Input Handling**:
   - `language` (`"id" | "en"`) and `log` (`trace|debug|info|warn|error`) inputs are normalized against explicit allowlists on both load and GUI update.
   - All C FFI strings passed between Rust and GTK3/WebKit2GTK use `g_markup_printf_escaped` for Pango rendering and null-terminated `CString` validation before crossing FFI.

## Reporting a Vulnerability

Please open a private security advisory on GitHub or report details responsibly before public disclosure.
