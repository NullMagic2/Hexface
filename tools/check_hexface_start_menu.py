#!/usr/bin/env python3
"""Exercise Start input, glass animation and live RandR resizing on a private X11 display."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from check_hexface_shortcuts import wait_for as wait_for_window

ROOT = Path(__file__).resolve().parents[1]


def probe(bundle, scale):
    home = Path.home()
    if os.environ.get("HEXFACE_PRIVATE_TEST") != str(home):
        raise SystemExit("Run this check without --worker")
    applications = home / ".local/share/applications"
    applications.mkdir(parents=True)
    for category in ["Development", "Office", "Settings", "System"]:
        (applications / f"{category}.desktop").write_text(
            f"[Desktop Entry]\nType=Application\nName=Test {category}\n"
            f"Exec=/usr/bin/true\nCategories={category};\n"
        )
    host = bundle / "hextk-desktop-session"
    config = home / "scales.json"
    report = home / "panel.json"
    subprocess.run([bundle / "hextk-display-scaling", "--config", config,
                    "--set", "screen", str(scale)], check=True)
    processes = []

    def wait_for(description, matches, timeout=5):
        deadline = time.monotonic() + timeout
        state = {}
        while time.monotonic() < deadline:
            if any(proc.poll() is not None for proc in processes):
                raise RuntimeError("A desktop process exited during " + description)
            if report.exists():
                parts = json.loads(report.read_bytes())["components"]
                if parts:
                    state = parts[0]["applications"]
                    if matches(state):
                        return
            time.sleep(.05)
        raise RuntimeError(f"{description} timed out at {scale}%: {state.get('start')}")

    def click_start():
        # The first status report can still describe the unscaled layout.
        # This isolated fixture has no launchers, so Show Desktop ends the group.
        deadline = time.monotonic() + 5
        settled = None
        while True:
            sections = json.loads(report.read_bytes())["components"][0]["sections"]
            section = sections[0]
            center = (section[0] + sections[3][0] + sections[3][2]) * scale / 200
            # Let the initial layout and any centering animation finish.
            if abs(center - 800) < 16:
                if settled == section:
                    break
                settled = section
                time.sleep(.32)
            else:
                settled = None
            if time.monotonic() >= deadline:
                raise RuntimeError(f"Uncentered group at {scale}%: {sections}")
            time.sleep(.05)
        x = round((section[0] + section[2] / 2) * scale / 100)
        subprocess.run(["xdotool", "mousemove", str(x), str(1000 - height // 2),
                        "click", "1"], check=True)
        return x

    try:
        for role in ["--window-manager", "--panel"]:
            extra = ["--status-file", report] if role == "--panel" else []
            processes.append(subprocess.Popen([host, role, "--config", config, "--duration", "90", *extra]))
        wait_for("panel startup", lambda s: len(s["menu"]) == 4, 30)
        # The menu model can be ready while the native dock is still at the
        # origin. Click only once it has settled at the scaled bottom edge.
        height = 64 * scale // 100
        wait_for_window("Hexface Panel — screen", processes,
                        expected_bounds=(1600, height, 0, 1000 - height))
        button = click_start()
        wait_for("opening Start", lambda s: s["open"], 10)
        popup, w, h, left, top = map(lambda n: int(n, 0), wait_for_window("Hexface Start", processes))
        shape = subprocess.check_output(["xwininfo", "-id", str(popup), "-shape"], text=True)
        assert "Window shape extents" in shape, shape
        assert abs(2 * (left - button) + w) <= 4
        assert abs(top + h + height + round(14 * scale / 100) - 1000) <= 2

        def move(index):
            x = left + round((91 + 112 * index) * scale / 100)
            y = top + round(126 * scale / 100)
            return ["mousemove", str(x), str(y)]

        subprocess.run(["xdotool", *move(0)], check=True)
        wait_for("hover", lambda s: (s.get("start") or {}).get("reflection") == 0)
        for dx, target in [(18, .16), (90, .80)]:
            x = left + round((35 + dx) * scale / 100)
            subprocess.run(["xdotool", "mousemove", str(x), move(0)[2]], check=True)
            wait_for("pointer glow", lambda s: abs((s.get("start") or {}).get("light_x", -1) - target) < .06)
        subprocess.run(["xdotool", *move(1)], check=True)
        wait_for("leave", lambda s: (s.get("start") or {}).get("reflection") == 1)
        from PIL import ImageGrab
        if scale > 100:
            # The glass may be soft, but the inactive Internet label must
            # retain high contrast across individual device pixels. Allow
            # different glyph shapes and antialiasing without a golden image.
            cx, cy = map(int, move(2)[1:])
            dx, dy = round(45 * scale / 100), round(11 * scale / 100)
            label = ImageGrab.grab(bbox=(cx-dx, cy-dy, cx+dx, cy+dy),
                                   xdisplay=os.environ["DISPLAY"])
            red = label.getchannel("R").load()
            edges = sum(abs(red[x, y] - red[x+1, y]) > 130
                        for y in range(label.height) for x in range(label.width - 1))
            assert edges >= 10, f"Soft category text at {scale}% ({edges} sharp edges)"
        # Sample the visible glass above the text, independently of the
        # selected category. A timer can run without presenting a single frame.
        def slide(command, start, end, turn=None):
            # Watch while xdotool is sending the burst, including the frames
            # before the reversal. Waiting for it to exit can miss the slide.
            with subprocess.Popen(["xdotool", *command]) as sender:
                observe_slide(sender, start, end, turn)
                assert sender.wait(timeout=1) == 0

        def observe_slide(sender, start, end, turn):
            y = top + round(114 * scale / 100)
            positions = set()
            low, high = sorted((start, turn if turn is not None else end))
            settled = 0
            deadline = time.monotonic() + 3
            while time.monotonic() < deadline:
                row = ImageGrab.grab(bbox=(left, y, left+w, y+1), xdisplay=os.environ["DISPLAY"])
                pixels = row.load()
                xs = [x for x in range(w) if pixels[x, 0][0] > 140 and pixels[x, 0][1] < 135
                      and pixels[x, 0][2] < 170]
                if xs:
                    center = (xs[0] + xs[-1]) * 50 / scale
                    if abs(center - end) < 3 and sender.poll() is not None:
                        settled += 1
                        if settled >= 2:
                            break
                    else:
                        settled = 0
                    if low + 5 < center < high - 5 and abs(center - end) >= 3:
                        positions.add(round(center))
                time.sleep(.006)
            else:
                raise AssertionError(f"{sender.args} did not reach {end} at {scale}%: {positions}")
            assert len(positions) >= 2, (sender.args, scale, positions)

        # No preceding click or drag. Reverse while the first wheel burst
        # is in flight and check both the rendered pill and the selected tab.
        slide([*move(0), "click", "--repeat", "4", "--delay", "5", "5",
               *move(5), "click", "--repeat", "2", "--delay", "5", "4"], 91, 315, turn=539)
        wait_for("wheel reversal", lambda s: (s.get("start") or {}).get("category") == "Internet")
        slide(["key", "End"], 315, 651)
        slide(["key", "Home"], 651, 91)
        subprocess.run(["xdotool", *move(0), "mousedown", "1", *move(2), "sleep", ".1",
                        *move(4), "mouseup", "1"], check=True)
        wait_for("drag", lambda s: (s.get("start") or {}).get("category") == "Games")
        subprocess.run(["xdotool", "click", "5"], check=True)
        wait_for("wheel", lambda s: (s.get("start") or {}).get("category") == "System")
        subprocess.run(["xdotool", *move(1), "click", "--repeat", "3", "--delay", "45", "4"], check=True)
        wait_for("reverse wheel", lambda s: (s.get("start") or {}).get("category") == "Internet")
        subprocess.run(["xdotool", "key", "Home", "Right"], check=True)
        wait_for("keyboard", lambda s: (s.get("start") or {}).get("category") == "Office")
        def check_corners(x, y, mw, mh):
            frame = ImageGrab.grab(xdisplay=os.environ["DISPLAY"])
            # A white row/column outside the radius contrasts sharply with
            # the sampled wallpaper a couple of pixels inside the corner.
            for sx, sy in [(1, 1), (-1, 1), (1, -1), (-1, -1)]:
                a = x if sx > 0 else x + mw - 1
                b = y if sy > 0 else y + mh - 1
                corner = frame.getpixel((a, b))
                near = frame.getpixel((a + 2 * sx, b + 2 * sy))
                assert max(abs(u-v) for u, v in zip(corner, near)) < 36, (corner, near)

        # Resize while a category is active. The native menu, keyboard grab
        # and selection must survive, including when fewer tiles fit.
        # Keep the reduced output large enough for the popup at 2x.
        if scale == 200:
            small, modeline = (960, 720), "57.00 960 1000 1120 1280 720 721 725 750"
        else:
            small, modeline = (800, 600), "40.00 800 840 968 1056 600 601 605 628"
        mode = f"{small[0]}x{small[1]}"
        subprocess.run(["xrandr", "--newmode", mode, *modeline.split()], check=True)
        subprocess.run(["xrandr", "--addmode", "screen", mode], check=True)
        for width, screen_h, ratio in [(*small, .75), (1600, 1000, 1.)]:
            subprocess.run(["xrandr", "--output", "screen", "--mode",
                            f"{width}x{screen_h}"], check=True)
            panel_h = round(height * ratio)
            wait_for_window("Hexface Panel — screen", processes,
                            expected_bounds=(width, panel_h, 0, screen_h - panel_h))
            window, mw, mh, x, y = map(lambda n: int(n, 0), wait_for_window("Hexface Start", processes))
            assert window == popup and abs(2 * x + mw - width) <= 2
            assert x >= 0 and y >= 0
            check_corners(x, y, mw, mh)
            assert abs(y + mh + panel_h + round(14 * scale * ratio / 100) - screen_h) <= 2
            if ratio == 1.:
                assert (mw, mh, x, y) == (w, h, left, top)
            else:
                assert mw < w and mh < h
            wait_for("preserved category", lambda s: (s.get("start") or {}).get("category") == "Office")
            subprocess.run(["xdotool", "key", "Right"], check=True)
            wait_for("keyboard after resize", lambda s: (s.get("start") or {}).get("category") == "Internet")
            subprocess.run(["xdotool", "key", "Left"], check=True)
            wait_for("restored category", lambda s: (s.get("start") or {}).get("category") == "Office")
        subprocess.run(["xdotool", "key", "Escape"], check=True)
        wait_for("Escape", lambda s: not s["open"])
        # The popup shares the panel inventory. Reopening after a rescan
        # must pick up newly installed applications, including cached pages.
        (applications / "Writer.desktop").write_text(
            "[Desktop Entry]\nType=Application\nName=Test Writer\n"
            "Exec=/usr/bin/true\nCategories=Office;\nIcon=folder\n"
        )
        wait_for("panel rescan", lambda s: any(
            entry.get("desktop_id") == "Writer.desktop"
            for category in s["menu"] for entry in category.get("children", [])
        ))
        click_start()
        wait_for("reopening Start", lambda s: s["open"])
        subprocess.run(["xdotool", "key", "Right"], check=True)
        wait_for("updated Office page", lambda s: (s.get("start") or {}).get("category") == "Office"
                 and s["start"]["count"] == 2)
        subprocess.run(["xdotool", "mousemove", "4", "20", "click", "1"], check=True)
        wait_for("outside click", lambda s: not s["open"])
        # Only open the chooser. No session action is requested.
        click_start()
        wait_for("Start footer", lambda s: s["open"])
        wait_for_window("Hexface Start", processes)
        subprocess.run(["xdotool", "mousemove", str(left + w - round(49 * scale / 100)),
                        str(top + h - round(38 * scale / 100)), "click", "1"], check=True)
        _, sw, sh, sx, sy = map(lambda n: int(n, 0), wait_for_window("Session — Hexface", processes))
        wait_for("Start dismissed", lambda s: not s["open"])
        factor = scale / 100
        assert abs(sw - 660 * factor) <= 1 and abs(sh - 338 * factor) <= 1
        # An oversized label used to stretch the close circle vertically.
        cx, cy = sx + sw - round(44 * factor), sy + round(28 * factor)
        subprocess.run(["xdotool", "mousemove", str(cx), str(cy)], check=True)
        time.sleep(.5)
        r = round(24 * factor)
        close = ImageGrab.grab(bbox=(cx-r, cy-r, cx+r, cy+r), xdisplay=os.environ["DISPLAY"])
        berry = [(x, y) for y in range(2*r) for x in range(2*r)
                 if max(abs(a-b) for a,b in zip(close.getpixel((x,y)), (153,47,99))) < 15]
        assert berry, f"Missing close hover at {scale}%"
        xs, ys = zip(*berry)
        assert abs((max(xs)-min(xs)) - (max(ys)-min(ys))) <= 2, "Stretched close button"
        assert any(min(close.getpixel((x, y))[:3]) > 240
                   for y in range(r-5, r+5) for x in range(r-5, r+5)), "Missing white ×"
        subprocess.run(["xdotool", "key", "Escape"], check=True)
        print(f"{scale}% Start resize, placement, glass, drag, wheel, keyboard and dismissal passed", flush=True)
    finally:
        for proc in reversed(processes):
            proc.terminate()
            proc.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", type=Path, default=ROOT / "target/bundle/current")
    parser.add_argument("--worker", type=int, help=argparse.SUPPRESS)
    args = parser.parse_args()
    bundle = args.bundle.resolve(strict=True)
    if args.worker:
        return probe(bundle, args.worker)
    for scale in [100, 125, 150, 200]:
        with tempfile.TemporaryDirectory() as home:
            env = dict(HOME=home, PATH="/usr/bin:/bin", LANG="C.UTF-8", XDG_RUNTIME_DIR=home,
                       HEXFACE_PRIVATE_TEST=home, XDG_SESSION_TYPE="x11", HEXTK_GPU="cpu",
                       XDG_CONFIG_DIRS=home + "/empty", XDG_DATA_DIRS=home + "/empty",
                       DBUS_SYSTEM_BUS_ADDRESS="unix:path=/nonexistent-test-bus")
            subprocess.run(["xvfb-run", "-a", "-s", "-noreset -screen 0 1600x1000x24",
                            "dbus-run-session", "--", "python3", "-B", __file__,
                            "--bundle", bundle, "--worker", str(scale)],
                           env=env, check=True, timeout=100)


if __name__ == "__main__":
    main()
