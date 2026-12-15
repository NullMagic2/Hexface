#!/usr/bin/env python3
"""Exercise Start category changes with real pointer events in a private X11 session."""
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
        active = [i for i, m in enumerate(state.get("submenus", [])) if m["open"]]
        raise RuntimeError(f"{description} timed out at {scale}%: open={state.get('open')}, "
                           f"selected={state.get('selected')}, submenus={active}")

    def pointer(x, y, click=False):
        args = ["xdotool", "mousemove", str(x * scale // 100), str(1000 - y * scale // 100)]
        subprocess.run(args + (["click", "1"] if click else []), check=True)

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
        pointer(40, 28, click=True)
        wait_for("opening Start", lambda s: s["open"], 10)
        # Cross boundaries after the old submenu has opened. A quick sweep
        # alone can miss the bug because submenus have an opening delay.
        for row, name in [(0, "System"), (1, "Settings"), (2, "Office"),
                          (3, "Development"), (2, "Office"), (1, "Settings"), (0, "System")]:
            pointer(50, 64 + 22 + row * 36)
            wait_for(name, lambda s: s["open"] and s["selected"] == name and
                     [i for i, m in enumerate(s["submenus"]) if m["open"]] == [3 - row])
        pointer(50, 64 + 22 + 4 * 36)
        wait_for("leaving categories", lambda s: s["open"] and s["selected"] == "Log out…"
                 and not any(m["open"] for m in s["submenus"]))
        subprocess.run(["xdotool", "key", "Escape"], check=True)
        wait_for("Escape", lambda s: not s["open"])
        pointer(40, 28, click=True)
        wait_for("reopening Start", lambda s: s["open"])
        pointer(50, 64 + 22 + 4 * 36)
        wait_for("pointer over reopened Start", lambda s: s["open"] and s["selected"] == "Log out…")
        # Wait out the 500 ms guard against releasing the opening click.
        time.sleep(.6)
        pointer(700, 300, click=True)
        wait_for("outside click", lambda s: not s["open"])
        print(f"{scale}% Start menu hover, Escape and outside click passed", flush=True)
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
    for scale in [100, 125, 150]:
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
