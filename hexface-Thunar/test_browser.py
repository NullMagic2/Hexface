#!/usr/bin/python3
"""Exercise the browser only inside a disposable display and a temporary home."""
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import time


def wait_for(window, path, condition):
    end = time.monotonic() + 6
    state = {}
    while time.monotonic() < end and window.poll() is None:
        try:
            state = json.loads(path.read_text())
            if condition(state):
                return state
        except (OSError, ValueError, IndexError, KeyError):
            pass
        time.sleep(.05)
    raise AssertionError((window.poll(), str(state)[:1200]))


def check_x11(window, path, env):
    def widget(state, index):
        return {w["name"]: w for w in state["dialogs"][0]["widgets"]}[f"thunar-{index}"]

    def click(index, wanted):
        state = wait_for(window, path, lambda s: wanted in widget(s, 7)["access"]["accessible_name"])
        x, y, w, h = widget(state, index)["bounds"]
        assert min(w, h) > 0
        sp.check_call(["xdotool", "mousemove", "--window", str(state["dialogs"][0]["id"]),
                       str(x + w // 2), str(y + h // 2), "sleep", "0.1", "click", "1"], env=env)

    click(7, "Photos")
    click(0, "beach.jpg")
    click(4, "Photos")
    wait_for(window, path, lambda s: ".hidden" in widget(s, 8)["access"]["accessible_name"])
    click(6, "Photos")
    wait_for(window, path, lambda s: "item08" in widget(s, 7)["access"]["accessible_name"])


def check_wayland(window, path, root):
    def key(code):
        tmp = root / "next"
        tmp.write_text(json.dumps(dict(op="key", key=code, sequence=time.monotonic_ns())))
        tmp.replace(root / "command.json")

    wait_for(window, path, lambda s: "Photos" in s["rows"][0])
    key(108)
    wait_for(window, path, lambda s: s["selected"] == 0)
    key(28)
    wait_for(window, path, lambda s: "beach.jpg" in s["rows"][0])
    key(105)
    wait_for(window, path, lambda s: "Photos" in s["rows"][0] and s["selected"] == 0)
    key(106)
    wait_for(window, path, lambda s: "beach.jpg" in s["rows"][0])


def run(home, children):
    binary = Path(sys.argv[1]).resolve() / "hexface-thunar"
    folder = home / "Local #1"
    (folder / "Photos").mkdir(parents=True)
    (folder / "Photos/beach.jpg").touch()
    (folder / ".hidden").touch()
    for i in range(12):
        (folder / f"item{i:02}").touch()
    status = home / "status"
    args = [binary, "--duration", "25", "--status-file", status, folder.as_uri()]
    env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(home / "config"),
               XDG_CACHE_HOME=str(home / "cache"), XDG_DATA_HOME=str(home / "data"))
    data = json.loads(sp.check_output([binary, "--list", folder.as_uri()], env=env))
    assert len(data["items"]) == 13 and data["items"][0]["directory"]
    wayland = "--wayland" in sys.argv
    if wayland:
        assert env.get("HEXTK_WAYLAND_PRIVATE") == "1" and "DISPLAY" not in env
        root = Path(env["XDG_RUNTIME_DIR"]) / "peer"
        peer = sp.Popen(["/usr/bin/python3", "apps/hexface/tests/fixtures/wayland_input_peer.py", root],
                        env=os.environ, stdout=sp.PIPE, text=True)
        children.append(peer)
        assert peer.stdout.readline().strip() == "ready"
    else:
        env.pop("WAYLAND_DISPLAY", None)
        env.update(XDG_RUNTIME_DIR=str(home), XDG_SESSION_TYPE="x11",
                   DBUS_SYSTEM_BUS_ADDRESS="unix:path=/nonexistent-test-bus")
        display = sp.Popen(["Xvfb", "-displayfd", "1", "-screen", "0", "1280x900x24",
                            "-extension", "GLX", "-nolisten", "tcp"], stdout=sp.PIPE, text=True, env=env)
        children.append(display)
        number = display.stdout.readline().strip()
        assert number.isnumeric()
        env["DISPLAY"] = ":" + number
        bus = sp.Popen(["dbus-daemon", "--session", "--nofork", "--print-address=1"],
                       env=env, stdout=sp.PIPE, text=True)
        children.append(bus)
        env["DBUS_SESSION_BUS_ADDRESS"] = bus.stdout.readline().strip()
    window = sp.Popen(args, env=env)
    children.append(window)
    if wayland:
        check_wayland(window, status, root)
    else:
        check_x11(window, status, env)
    print("Thunar native navigation passed on", "Wayland" if wayland else "X11")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        processes = []
        try:
            run(Path(directory), processes)
        finally:
            for child in reversed(processes):
                child.terminate()
                try:
                    child.wait(timeout=3)
                except sp.TimeoutExpired:
                    child.kill()
                    child.wait()
