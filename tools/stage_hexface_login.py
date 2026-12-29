#!/usr/bin/env python3
"""Stage only Hexface-owned files for a distribution package in a new directory."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from build_bundle import HOST, LINKS, SEPARATE, digest, verify
from build_hexface import ROOT

LAUNCHER = """#!/bin/sh
set -eu
case "${1:-}" in
    x11) export XDG_SESSION_TYPE=x11; set -- --start-session --session-backend native ;;
    wayland|"") export XDG_SESSION_TYPE=wayland; set -- --start-wayland-session ;;
    *) exit 2 ;;
esac
# The same names as LOGIN_DESKTOPS in hexface-session/runtime.rs.
export XDG_CURRENT_DESKTOP=Hexface:ubuntu
export XDG_SESSION_DESKTOP=Hexface
umask 077
base=$(dirname "$0")
prefix=${XDG_DATA_HOME:-"$HOME/.local/share"}/hexface/login/native
export HEXTK_DESKTOP_SCALE_CONFIG=${XDG_CONFIG_HOME:-"$HOME/.config"}/hexface/display-scales.json
export XDG_CONFIG_DIRS="$prefix/config:${XDG_CONFIG_DIRS:-/etc/xdg}"
export XDG_DATA_DIRS="$prefix/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
host="$prefix/bin/hextk-desktop-session"
if [ ! -f "$prefix/share/hextk/session-install.json" ] || ! cmp -s "$base/hextk-desktop-session" "$host"; then
    "$base/hextk-desktop-session" --install-login --prefix "$prefix"
fi
exec "$host" "$@" --prefix "$prefix"
"""


def validate_entry(path):
    # Display managers use DesktopNames for sessions, and applications that belong to this
    # desktop name it in OnlyShowIn. The validator knows neither, so check that line here.
    session = path.parent.name in ("xsessions", "wayland-sessions")
    key = "DesktopNames=" if session else "OnlyShowIn="
    lines = path.read_text().splitlines(keepends=True)
    identity = [line for line in lines if line.startswith(key)]
    if identity or session:
        if identity != [f"{key}Hexface;\n"]:
            raise ValueError(f"Invalid desktop identity in {path}")
        lines.remove(identity[0])
        with tempfile.TemporaryDirectory() as temp:
            entry = Path(temp) / path.name
            entry.write_text("".join(lines))
            subprocess.run(["desktop-file-validate", entry], check=True)
    else:
        subprocess.run(["desktop-file-validate", path], check=True)


def stage(bundle, destination):
    directory = bundle.resolve(strict=True)
    manifest = directory / "hexface-build.json"
    if digest(manifest) != directory.name:
        raise RuntimeError("Unrecognized bundle generation")
    receipt = json.loads(manifest.read_bytes())
    verify(directory, receipt)
    if destination.exists() or destination.is_symlink():
        raise FileExistsError(f"Choose a new staging directory: {destination}")
    with tempfile.TemporaryDirectory(dir=destination.parent) as tmp:
        tree = Path(tmp) / "root"
        programs = tree / "usr/lib/hexface"
        programs.mkdir(parents=True)
        for name in (HOST, *SEPARATE):
            shutil.copy2(directory / name, programs / name)
        for name in LINKS:
            os.link(programs / HOST, programs / name)
        verify(programs, receipt)
        shutil.copy2(manifest, programs / manifest.name)
        launcher = programs / "hexface-login"
        launcher.write_text(LAUNCHER)
        launcher.chmod(0o755)
        pam = tree / "etc/pam.d/hexface-screensaver"
        pam.parent.mkdir(parents=True)
        shutil.copyfile(ROOT / "hex-power_management/pam/hexface-screensaver", pam)
        pam.chmod(0o644)
        for source, target in [
            ("hexface-portal/data/hexface.portal", "xdg-desktop-portal/portals"),
            ("hexface-portal/data/hexface-portals.conf", "xdg-desktop-portal"),
            ("hexface-portal/data/org.freedesktop.impl.portal.desktop.hexface.service", "dbus-1/services"),
            ("hexface-snappy/data/org.hexface.Snappy.desktop", "applications"),
            ("hexface-snappy/data/org.hexface.Snappy.png", "icons/hicolor/512x512/apps"),
        ]:
            folder = tree / "usr/share" / target
            folder.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / source, folder / Path(source).name)
        # Distinct IDs prevent greeters combining X11 and Wayland by basename.
        for kind, label, folder, session_id, executable in [
            ("x11", "X11", "xsessions", "hexface-x11", "/usr/lib/hexface/hexface-login"),
            ("wayland", "Wayland", "wayland-sessions", "hexface", "/usr/bin/sway"),
        ]:
            if kind == "wayland" and "wayland" not in receipt:
                continue
            entry = tree / "usr/share" / folder / f"{session_id}.desktop"
            entry.parent.mkdir(parents=True)
            entry.write_text(
                f"[Desktop Entry]\nName=Hexface ({label})\nType=Application\n"
                f"Comment=Start the Hexface desktop on {label}\nDesktopNames=Hexface;\n"
                f"Exec=/usr/lib/hexface/hexface-login {kind}\nTryExec={executable}\n"
            )
        tree.rename(destination)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--bundle", type=Path, default=ROOT / "target/bundle/current")
    args = parser.parse_args()
    stage(args.bundle, args.destination)
