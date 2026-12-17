#!/usr/bin/env python3
"""Check X11 desktop pixels, shortcuts, frame cursors and panel resizing (Pillow, XFixes)."""
from pathlib import Path
import argparse
import ctypes
import itertools
import json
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
    tree = subprocess.check_output(["xwininfo", "-root", "-tree"], text=True, errors="replace")
    return [match.groups() for line in tree.splitlines() if f'"{title}"' in line
            and (match := re.search(r'(0x[0-9a-f]+) .*?\s(\d+)x(\d+)\+.*?\s\+(-?\d+)\+(-?\d+)$', line))]


def wait_for(title, children, *, expected_bounds=None):
    deadline = time.monotonic() + (25 if expected_bounds else 15)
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


def check_wallpaper(theme, scale):
    from PIL import Image, ImageGrab, ImageOps

    # Compare unobstructed desktop pixels with the center-cropped Verano asset.
    # Ignore shortcuts, pointer, panel and fractional-scale edge rounding.
    path = ROOT / "apps/hexface/assets/verano" / (theme + ".png")
    with Image.open(path) as asset:
        expected = ImageOps.fit(asset.convert("RGB"), (2560, 1440))
    points = [(x, y) for x in (400, 850, 1550, 2000, 2300) for y in (140, 530, 950, 1250)]
    deadline = time.monotonic() + 8
    while True:
        screen = ImageGrab.grab(xdisplay=os.environ["DISPLAY"])
        matches = sum(max(abs(a - b) for a, b in zip(screen.getpixel(p), expected.getpixel(p))) < 18
                      for p in points)
        # Sample the left inset of Computer as well as the open desktop.
        inset = (28 * scale // 100, 60 * scale // 100)
        transparent = max(abs(a - b) for a, b in zip(screen.getpixel(inset),
                                                     expected.getpixel(inset))) < 18
        if matches >= 16 and transparent:
            print(theme, "wallpaper matched", matches, "of", len(points), flush=True)
            return
        if time.monotonic() >= deadline:
            raise RuntimeError(f"{theme} wallpaper matched {matches} of {len(points)} samples, transparent shortcut={transparent}")
        time.sleep(.25)


def check_frame_cursor(x, y, width):
    # XFixes includes the cursor hotspot, unlike a conventional screenshot.
    # An arrow has its tip near the top left. The X server's X is centered.
    class CursorImage(ctypes.Structure):
        _fields_ = [("x", ctypes.c_short), ("y", ctypes.c_short),
                    ("width", ctypes.c_ushort), ("height", ctypes.c_ushort),
                    ("xhot", ctypes.c_ushort), ("yhot", ctypes.c_ushort)]

    x11 = ctypes.CDLL("libX11.so.6")
    fixes = ctypes.CDLL("libXfixes.so.3")
    x11.XOpenDisplay.restype = ctypes.c_void_p
    fixes.XFixesGetCursorImage.restype = ctypes.POINTER(CursorImage)
    display = ctypes.c_void_p(x11.XOpenDisplay(None))
    if not display:
        raise RuntimeError("Cannot inspect titlebar pointer")
    try:
        subprocess.run(["xdotool", "mousemove", str(x + width // 2), str(y - 10)], check=True)
        image = fixes.XFixesGetCursorImage(display)
        if not image:
            raise RuntimeError("No XFixes cursor image")
        try:
            c = image.contents
            if 3 * c.xhot >= c.width or 3 * c.yhot >= c.height:
                raise RuntimeError(f"Unexpected titlebar cursor {c.width}x{c.height} at {c.xhot},{c.yhot}")
        finally:
            x11.XFree(image)
    finally:
        x11.XCloseDisplay(display)


def check_panel_resize(config, children):
    from PIL import ImageGrab

    # Keep Thunar open while changing row height in the same session.
    # Ocaso's saturated hexagon and three wide landscape previews are
    # distinguishable from the pastel panel even if the dock still exists.
    def saturated(pixel):
        return max(pixel) - min(pixel) > 60

    for height in (42, 76, 56, 64):
        settings = dict(version=1, panel_height=height, desktop_color="#253b53",
                        desktop_directory=None)
        tmp = config.with_suffix(".tmp")
        tmp.write_text(json.dumps(settings))
        tmp.replace(config.with_suffix(".desktop.json"))
        top = 1440 - height
        wait_for("Hexface Panel — screen", children, expected_bounds=(2560, height, 0, top))
        deadline = time.monotonic() + 6
        while True:
            bar = ImageGrab.grab(bbox=(0, top, 2560, 1440), xdisplay=os.environ["DISPLAY"])
            columns = [x for x in range(bar.width)
                       if sum(saturated(bar.getpixel((x, y))) for y in range(height)) > height * .22]
            spans = [(xs[0], len(xs)) for _, group in itertools.groupby(
                enumerate(columns), key=lambda pair: pair[0] - pair[1])
                     if (xs := [x for _, x in group])]
            # The app group is centered and grows left when Thunar opens.
            start = next((x for x, width in spans if width >= height * .38), 0)
            logo = bar.width // 4 < start < bar.width // 2
            previews = [x + width for x, width in spans if start + height * .65 <= x < bar.width // 2 + height and width > height * .75]
            # After the third miniature, check the actual launcher artwork.
            # Allow for a settling frame at the previous height during resize.
            last = previews[2] if len(previews) >= 3 else 0
            colors = [lambda r, g, b: b > r + 37 and r > g + 18,
                      lambda r, g, b: b > 180 and g > r + 45,
                      lambda r, g, b: r < 50 and g < 60 and 55 <= b < 105]
            # The Show Desktop outline is followed by the three launchers.
            widths = []
            for matches in colors:
                mask = (any(matches(*bar.getpixel((x, y)))
                            for y in range(height // 4, 3 * height // 4))
                        for x in range(last, min(last + height * 6, bar.width)))
                widths.append(max((sum(group) for hit, group in itertools.groupby(mask) if hit), default=0))
            if logo and last and all(.63 * height <= n <= .76 * height for n in widths):
                # The unobstructed left fifth should retain the Ocaso gradient
                # when the dock's native viewport changes size.
                left = bar.getpixel((8, height // 2))
                inside = bar.getpixel((bar.width // 5, height // 2))
                assert 2 <= inside[0] - left[0] <= 5 and inside[2] < left[2], (left, inside)
                break
            if time.monotonic() >= deadline:
                raise RuntimeError(f"Panel at {height}px has spans {spans} and launcher widths {widths}")
            time.sleep(.25)
        print("Live panel resize passed at", height, flush=True)


def probe(directory, scale):
    theme = {125: "brisa", 150: "mango"}.get(scale, "ocaso")
    os.environ["HEXFACE_VERANO"] = theme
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
                                              "--desktop-dir", desktop, "--duration", "110"], start_new_session=True))
        # X11 creates the panel at the origin before configuring the dock.
        # Wait for its final placement even on a busy builder.
        height = 64 * scale // 100
        panel_top = 1440 - height
        _, w, h, x, y = wait_for("Hexface Panel — screen", children,
                                 expected_bounds=(2560, height, 0, panel_top))
        print(scale, "panel", w, h, x, y, flush=True)
        check_wallpaper(theme, scale)
        for i, title in enumerate(TITLES):
            subprocess.run(["xdotool", "mousemove", str(76 * scale // 100),
                            str((62 + 98 * i) * scale // 100), "click", "--repeat", "2",
                            "--delay", "75", "1"], check=True)
            wid, w, h, x, y = wait_for(title, children)
            print(scale, title, w, h, x, y, flush=True)
            logical = (480, 480) if title == TITLES[-1] else (1060, 610)
            expected = tuple((v * scale + 50) // 100 for v in logical)
            if (int(w), int(h)) != expected:
                raise RuntimeError(f"Expected {title} at {scale}% to measure {expected}, got {w}x{h}")
            if not (0 <= int(x) <= 2560 - int(w) and 0 <= int(y) <= panel_top - int(h)):
                raise RuntimeError(f"{title} exceeds the work area at {scale}%")
            check_frame_cursor(int(x), int(y), int(w))
            if scale == 100 and i == 0:
                check_panel_resize(config, children)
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
                           env=env, check=True, timeout=125)


if __name__ == "__main__":
    main()
