#!/usr/bin/env python3
"""Check real X11 shortcut double clicks and scaled panel geometry on private displays."""
from pathlib import Path
import argparse
import os
import re
import signal
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
TITLES = ["/ — Hexface Thunar", "Documents — Hexface Thunar", "Trash — Hexface Thunar",
          "Desktop Settings — Hexface"]


def windows(title):
    tree = subprocess.check_output(["xwininfo", "-root", "-tree"], text=True)
    return [match.groups() for line in tree.splitlines() if f'"{title}"' in line
            and (match := re.search(r'(0x[0-9a-f]+) .*?\s(\d+)x(\d+)\+.*?\s\+(-?\d+)\+(-?\d+)$', line))]


def wait_for(title, children, *, expected_bounds=None):
    deadline = time.monotonic() + 10
    found = []
    while time.monotonic() < deadline:
        if any(c.poll() is not None for c in children):
            raise RuntimeError("A desktop role stopped unexpectedly")
        found = windows(title)
        if found and (expected_bounds is None or tuple(map(int, found[0][1:])) == expected_bounds):
            time.sleep(.55)
            found = windows(title)
            if expected_bounds is not None and not found:
                # A scale change can replace the initial unscaled surface.
                continue
            if len(found) != 1:
                raise RuntimeError(f"Expected one {title}, got {found}")
            if expected_bounds is None or tuple(map(int, found[0][1:])) == expected_bounds:
                return found[0]
        time.sleep(.1)
    raise RuntimeError(f"{title} did not settle at {expected_bounds}, got {found}")


def probe(directory, scale):
    host = directory / 'hextk-desktop-session'
    config = Path.home() / 'scales.json'
    desktop = Path.home() / 'Desktop'
    desktop.mkdir()
    (Path.home() / 'Documents').mkdir()
    subprocess.run([directory / "hextk-display-scaling", "--config", config, "--set",
                    "screen", str(scale)], check=True)
    children = []
    try:
        for role in ["window-manager", "session"]:
            children.append(subprocess.Popen([host, "--" + role, "--config", config,
                                              "--desktop-dir", desktop, "--duration", "70"], start_new_session=True))
        # X11 creates the panel at the origin before configuring the dock.
        # Wait for its final placement even on a busy builder.
        height = 56 * scale // 100
        panel_top = 1440 - height
        _, w, h, x, y = wait_for("Hexface Panel — screen", children,
                                 expected_bounds=(2560, height, 0, panel_top))
        print(scale, "panel", w, h, x, y, flush=True)
        for i, title in enumerate(TITLES):
            subprocess.run(["xdotool", "mousemove", str(55 * scale // 100),
                            str((65 + 88 * i) * scale // 100), "click", "--repeat", "2",
                            "--delay", "75", "1"], check=True)
            wid, w, h, x, y = wait_for(title, children)
            print(scale, title, w, h, x, y, flush=True)
            logical = (480, 480) if title == TITLES[-1] else (1060, 610)
            expected = tuple((v * scale + 50) // 100 for v in logical)
            if (int(w), int(h)) != expected:
                raise RuntimeError(f"Expected {title} at {scale}% to measure {expected}, got {w}x{h}")
            if not (0 <= int(x) <= 2560 - int(w) and 0 <= int(y) <= panel_top - int(h)):
                raise RuntimeError(f"{title} exceeds the work area at {scale}%")
            subprocess.run(["xdotool", "windowminimize", wid], check=True)
            time.sleep(.3)
        subprocess.run([host, "--wm-save-session"], check=True)
        if not list(Path.home().glob("scales.wm-session-*.json")):
            raise RuntimeError("Missing saved window layout")
    finally:
        for proc in reversed(children):
            try:
                os.killpg(proc.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            proc.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", type=Path, default=ROOT / "target/bundle/current")
    parser.add_argument("--worker", type=int, help=argparse.SUPPRESS)
    args = parser.parse_args()
    directory = args.bundle.resolve(strict=True)
    if args.worker:
        if os.environ.get("HEXFACE_PRIVATE_TEST") != str(Path.home()):
            raise SystemExit("Only run the worker inside its Xvfb fixture")
        return probe(directory, args.worker)
    for percent in [100, 125, 150, 175, 200]:
        with tempfile.TemporaryDirectory() as home:
            env = dict(HOME=home, PATH="/usr/bin:/bin", LANG="C.UTF-8", XDG_RUNTIME_DIR=home,
                       HEXFACE_PRIVATE_TEST=home, XDG_SESSION_TYPE="x11", HEXTK_GPU="cpu",
                       XDG_CONFIG_DIRS=home + "/empty", DBUS_SYSTEM_BUS_ADDRESS="unix:path=/nonexistent-test-bus")
            subprocess.run(["xvfb-run", "-a", "-s", "-noreset -screen 0 2560x1440x24", "dbus-run-session",
                            "--", "python3", __file__, "--bundle", directory, "--worker", str(percent)],
                           env=env, check=True, timeout=85)


if __name__ == "__main__":
    main()
