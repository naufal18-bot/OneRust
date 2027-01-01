"""OneRust GNOME Files (Nautilus 3 & 4) status emblem and context-menu extension."""

import os
import shutil
import subprocess
from urllib.parse import unquote
import gi

try:
    gi.require_version("Nautilus", "4.0")
    NAUTILUS_V4 = True
except ValueError:
    gi.require_version("Nautilus", "3.0")
    NAUTILUS_V4 = False

from gi.repository import GObject, Nautilus


def _resolve_onerust_bin():
    home_bin = os.path.expanduser("~/.local/bin/onerust")
    if os.path.isfile(home_bin) and os.access(home_bin, os.X_OK):
        return home_bin
    return shutil.which("onerust") or "onerust"


def _local_path(file_info):
    try:
        uri = file_info.get_uri()
        if not uri or not uri.startswith("file://"):
            return None
        return unquote(uri[7:])
    except Exception:
        return None


def _onerust_state(path):
    try:
        raw = os.getxattr(path, "user.onerust.state")
        return raw.decode("utf-8", errors="ignore").strip()
    except OSError:
        return None


def _state_emblem(state):
    if state in ("cached", "dirty"):
        return "emblem-default"
    if state == "cloud":
        return "emblem-downloads"
    if state == "downloading":
        return "emblem-synchronizing"
    return None


class OneRustNautilusExtension(
    GObject.GObject, Nautilus.InfoProvider, Nautilus.MenuProvider
):
    def update_file_info(self, file_info):
        path = _local_path(file_info)
        if not path:
            return
        emblem = _state_emblem(_onerust_state(path))
        if emblem:
            file_info.add_emblem(emblem)

    def _run_action(self, _menu, flag, paths):
        cmd = [_resolve_onerust_bin(), flag, *paths]
        subprocess.Popen(cmd, start_new_session=True)

    def _build_items(self, files):
        paths = []
        has_managed = False
        for f in files:
            p = _local_path(f)
            if p:
                paths.append(p)
                if _onerust_state(p) is not None:
                    has_managed = True
        if not paths or not has_managed:
            return []

        pin_item = Nautilus.MenuItem(
            name="OneRust::PinOffline",
            label="OneRust: Keep Offline",
            tip="Download selected files for offline access",
        )
        pin_item.connect("activate", self._run_action, "--pin", paths)

        dehydrate_item = Nautilus.MenuItem(
            name="OneRust::CloudOnly",
            label="OneRust: Free Up Space (Cloud-Only)",
            tip="Remove local cached data and keep cloud placeholders",
        )
        dehydrate_item.connect("activate", self._run_action, "--dehydrate", paths)
        return [pin_item, dehydrate_item]

    def get_file_items(self, *args):
        files = args[-1] if args else []
        return self._build_items(files)
