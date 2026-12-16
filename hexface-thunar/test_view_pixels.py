#!/usr/bin/python3
"""Check actual file artwork, captions and toolbar spacing in private X11 sessions."""
import argparse
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import time

from PIL import Image, ImageGrab


def fixture(folder):
    folder.mkdir()
    (folder / "Photos").mkdir()
    for name, size in [("Beach", (100, 50)), ("Coast", (50, 100))]:
        Image.new("RGB", size, (80, 120, 205)).save(folder / (name + ".png"))
    (folder / "Link").symlink_to("missing")
    for name in ["Hexface_Desktop_0.6.1-1+22.04_amd64.deb", "SHA256SUMS",
                 "example.patch", "example.zip", "invalid.jpg", "other.txt",
                 "notes.pdf", "Wallpapers"]:
        (folder / name).touch()


def check_view(image, controls, mode, factor):
    def box(name, top=0, bottom=None):
        x, y, w, h = controls[name]
        return image.crop(tuple(round(n * factor) for n in
                                (x, y + top, x + w, y + (bottom or h))))

    x, y, width, height = controls["menu-divider"]
    assert (x, y, height) == (0, 30, 1)
    assert controls["thunar-0"][:2] == [12, y + height]
    right, _, size, _ = controls["search"]
    assert right + size == width - 12
    # Fractional scaling can round a one-unit separator to either adjacent scanline.
    top = int(y * factor)
    lines = image.convert("L").crop((1, top, image.width - 1, round((y + height) * factor) + 1))
    # Antialiasing blends the rule with the toolbar (luminance 246).
    # Require contrast across the entire row, including under the window buttons.
    rows = (lines.crop((0, i, lines.width, i + 1)).tobytes() for i in range(lines.height))
    assert any(max(row) < 244 and sum(row) < 236 * len(row) for row in rows), (
        "missing full-width menu divider", factor
    )

    for name in ["thunar-0", "thunar-1", "thunar-2", "home", "search"]:
        tile = box(name)
        bounds = tile.convert("L").point(lambda v: 255 if v < 219 else 0).getbbox()
        assert bounds, name
        l, t, r, b = bounds
        assert min(l, t, tile.width - r, tile.height - b) >= 7 * factor, (name, bounds)

    for name in ("window-minimize", "window-maximize", "window-close"):
        tile = box(name)
        bounds = tile.convert("L").point(lambda v: 255 if v < 200 else 0).getbbox()
        assert bounds, name
        l, t, r, b = bounds
        assert min(l, t, tile.width - r, tile.height - b) >= 2 * factor, (name, bounds)
        assert r - l >= 8 * factor, (name, bounds)

    for i in range(7, 19):
        name = f"thunar-{i}"
        if mode == "icons":
            # The first 64 logical pixels contain only the file artwork.
            assert box(name, 64).convert("L").getextrema()[0] < 180, ("caption", i)
            art = box(name, 0, 64)
            # Light document themes can use pale grey outlines. Require real
            # coverage instead of one dark pixel, which varies with hinting.
            ink = sum(art.convert("L").histogram()[:242])
            assert ink > 50 * factor ** 2, ("icon", i, ink)
            if i in (8, 9):
                # The fixture's red channel identifies the blue test images.
                bounds = art.getchannel("R").point(lambda v: 255 if v < 100 else 0).getbbox()
                assert bounds, ("preview missing", i)
                l, t, r, b = bounds
                ratio = (r - l) / (b - t)
                expected = 2 if i == 8 else 0.5
                assert abs(ratio / expected - 1) < 0.07, (name, ratio)
                assert abs(max(r - l, b - t) / factor - 56) < 2
        else:
            assert box(name).convert("L").getextrema()[0] < 180, (mode, i)


def check_display(bins, captures, scale, home):
    env = dict(os.environ, HOME=str(home), XDG_RUNTIME_DIR=str(home),
               XDG_SESSION_TYPE="x11", XDG_CONFIG_HOME=str(home / ".config"),
               XDG_DATA_HOME=str(home / ".local/share"), XDG_CACHE_HOME=str(home / ".cache"),
               XDG_STATE_HOME=str(home / ".local/state"), HEXTK_GPU="cpu",
               DBUS_SYSTEM_BUS_ADDRESS="unix:path=/nonexistent-test-bus")
    env.pop("WAYLAND_DISPLAY", None)
    cfg = home / "scales.json"
    folder = home / "Documents"
    fixture(folder)
    status = home / "status.json"
    sp.run([bins / "hextk-display-scaling", "--config", cfg, "--set", "screen", str(scale)],
           env=env, check=True)
    proc = sp.Popen([bins / "hextk-desktop-session", "--config", cfg, "--files",
                     folder.as_uri(), "--status-file", status, "--duration", "40"], env=env)
    try:
        for mode, key in [("icons", None), ("details", "ctrl+2"), ("compact", "ctrl+3")]:
            if key:
                sp.run(["xdotool", "key", key], check=True)
            deadline = time.monotonic() + 10
            while True:
                try:
                    state = json.loads(status.read_text())["dialogs"][0]
                    cells = {c["name"]: c["bounds"] for c in state["controls"]}
                    if "thunar-18" not in cells:
                        raise KeyError("waiting for folder")
                    if (mode == "details") != ("sort-0-Name" in cells):
                        raise KeyError("waiting for headings")
                    if (mode == "icons") != (cells["thunar-7"][3] > 50):
                        raise KeyError("waiting for grid")
                    wid = str(state["id"])
                    geometry = sp.check_output(["xdotool", "getwindowgeometry", "--shell", wid],
                                               text=True)
                    dims = dict(row.split("=") for row in geometry.splitlines() if "=" in row)
                    x, y, w, h = (int(dims[n]) for n in ("X", "Y", "WIDTH", "HEIGHT"))
                    assert abs(w - 1060 * scale / 100) <= 1, (scale, w)
                    image = ImageGrab.grab(bbox=(x, y, x+w, y+h), xdisplay=os.environ["DISPLAY"])
                    check_view(image, cells, mode, scale / 100)
                    break
                except (ValueError, IndexError, KeyError, FileNotFoundError, AssertionError):
                    if proc.poll() is not None or time.monotonic() >= deadline:
                        raise
                    time.sleep(0.15)
            if captures:
                image.save(captures / f"{mode}{scale}.png")
            print(f"{mode} at {scale}% passed", flush=True)
            sp.run(["xdotool", "windowfocus", wid], check=True)
    finally:
        proc.terminate()
        proc.wait(timeout=6)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("--captures", type=Path)
    args = parser.parse_args()
    if args.captures:
        args.captures.mkdir(parents=True, exist_ok=True)
    # Only the fixture child talks to an X server.
    if os.environ.get("HEXFACE_VIEW_FIXTURE") == "private":
        with tempfile.TemporaryDirectory() as tmp:
            check_display(args.bins.resolve(), args.captures, int(os.environ["VIEW_SCALE"]), Path(tmp))
    else:
        for scale in [100, 125, 150, 175, 200]:
            sp.run(["xvfb-run", "-a", "-s", "-noreset -screen 0 2400x1440x24 -nolisten tcp",
                    "dbus-run-session", "--", sys.executable, "-B", *sys.argv],
                   env=dict(os.environ, HEXFACE_VIEW_FIXTURE="private", VIEW_SCALE=str(scale)),
                   check=True)
