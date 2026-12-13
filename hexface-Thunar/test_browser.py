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
        return {w["name"]: w for w in state["dialogs"][0]["widgets"]}[f"thunar-{index}" if isinstance(index, int) else index]

    def click(index, wanted):
        state = wait_for(window, path, lambda s: wanted in widget(s, 7)["access"]["accessible_name"])
        x, y, w, h = widget(state, index)["bounds"]
        assert min(w, h) > 0
        sp.check_call(["xdotool", "mousemove", "--window", str(state["dialogs"][0]["id"]),
                       str(x + w // 2), str(y + h // 2), "sleep", "0.1", "click", "1"], env=env)

    def label(state, index):
        return widget(state, index)["access"]["accessible_name"]

    def control(index):
        state = wait_for(window, path, lambda s: widget(s, index))
        x, y, w, h = widget(state, index)["bounds"]
        xdo("mousemove", "--window", str(state["dialogs"][0]["id"]), str(x+w//2), str(y+h//2),
            "sleep", "0.10", "click", "1")
        time.sleep(.35)

    def xdo(*args):
        sp.check_call(["xdotool", *args], env=env)

    state = wait_for(window, path, lambda s: "Photos" in label(s, 7))
    xdo("windowfocus", str(state["dialogs"][0]["id"]))
    click(7, "Photos")
    click(0, "beach.jpg")
    click(4, "Photos")
    wait_for(window, path, lambda s: ".hidden" in widget(s, 8)["access"]["accessible_name"])
    click(6, "Photos")
    wait_for(window, path, lambda s: "item08" in widget(s, 7)["access"]["accessible_name"])

    control(5)
    control("tab-new")
    wait_for(window, path, lambda s: widget(s, "tab-1"))
    control("split")
    wait_for(window, path, lambda s: widget(s, "pane-1"))
    control(7)
    wait_for(window, path, lambda s: "beach.jpg" in label(s, 7) and "Photos" in label(s, "other-0"))
    control("split")
    wait_for(window, path, lambda s: "Photos" in label(s, 7))
    control("location")
    xdo("type", "--delay", "55", "Pho")
    wait_for(window, path, lambda s: "Pho" in label(s, "editor"))
    xdo("key", "Tab")
    wait_for(window, path, lambda s: "Photos/" in label(s, "editor"))
    xdo("key", "Escape")
    time.sleep(.35)
    control("search")
    xdo("type", "--delay", "55", "beach")
    xdo("key", "Return")
    wait_for(window, path, lambda s: "Photos/beach.jpg" in label(s, 7))
    control("search")
    control("Icons")
    wait_for(window, path, lambda s: "Photos" in label(s, 7) and widget(s, 7)["bounds"][3] > 50)
    control("Compact")
    wait_for(window, path, lambda s: "Photos" in label(s, 7) and widget(s, 7)["bounds"][3] < 50)
    control("Details")
    control("columns")
    control("column-Size")
    control("width-plus")
    control("reorder")
    control("done")
    wait_for(window, path, lambda s: widget(s, "sort-0-Kind")["bounds"][0] < widget(s, "sort-0-Size")["bounds"][0])
    control("bookmark")
    wait_for(window, path, lambda s: widget(s, "extra-2"))
    control("sidebar")
    wait_for(window, path, lambda s: any(w["name"].startswith("extra-") and w["access"]["accessible_name"] == "−" for w in s["dialogs"][0]["widgets"]))
    folder = path.parent / "Local #1"
    control("file")
    control("file-Edit(File)")
    xdo("type", "--delay", "55", "draft.txt")
    xdo("key", "Return")
    wait_for(window, path, lambda s: (folder / "draft.txt").is_file() and "draft.txt" in label(s, 9))
    control("file")
    control("file-Info")
    wait_for(window, path, lambda s: widget(s, "file-Apply"))
    control("file-Dismiss")
    xdo("key", "F2")
    wait_for(window, path, lambda s: widget(s, "editor"))
    xdo("type", "--delay", "55", "revised")
    xdo("key", "Return")
    wait_for(window, path, lambda s: (folder / "revised.txt").exists())
    xdo("key", "ctrl+z")
    wait_for(window, path, lambda s: (folder / "draft.txt").exists())
    xdo("key", "ctrl+y")
    wait_for(window, path, lambda s: (folder / "revised.txt").exists())
    control("detach")
    wait_for(window, path, lambda s: len(s["dialogs"]) == 2)


def check_wayland(window, path, root):
    def send(op, **args):
        tmp = root / "next"
        tmp.write_text(json.dumps(dict(op=op, sequence=time.monotonic_ns(), **args)))
        tmp.replace(root / "command.json")
        time.sleep(.12)

    def click(name):
        state = wait_for(window, path, lambda s: name in s["controls"])
        x, y, w, h = state["controls"][name]
        for op in ("move", "press", "release"):
            send(op, x=x+w//2+2, y=y+h//2+25)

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

    key(105)
    wait_for(window, path, lambda s: "Photos" in s["rows"][0])
    click("tab-new")
    wait_for(window, path, lambda s: s["tabs"] == 2)
    click("split")
    wait_for(window, path, lambda s: s["panes"] == 2)
    click("thunar-7")
    wait_for(window, path, lambda s: "beach.jpg" in s["rows"][0])
    click("split")
    wait_for(window, path, lambda s: "Photos" in s["rows"][0] and s["panes"] == 1)
    click("search")
    key(2)
    time.sleep(.15)
    key(28)
    wait_for(window, path, lambda s: "Results" in s["status"] and "item01" in s["rows"])
    click("search")
    key(108)
    wait_for(window, path, lambda s: s["selected"] == 0)
    click("Icons")
    wait_for(window, path, lambda s: s["mode"] == "Icons" and s["previews"] == 1)
    sp.check_call([os.environ["HEXTK_SWAYMSG"], "move container to output HEADLESS-2"])
    wait_for(window, path, lambda s: s["scale"] == 180 and s["mode"] == "Icons" and s["selected"] == 0)
    sp.check_call([os.environ["HEXTK_SWAYMSG"], "focus output HEADLESS-2"])
    sp.check_call([os.environ["HEXTK_SWAYMSG"], "move container to output HEADLESS-1"])
    wait_for(window, path, lambda s: s["scale"] == 120)
    sp.check_call([os.environ["HEXTK_SWAYMSG"], "focus output HEADLESS-1"])
    click("file")
    click("file-Edit(Folder)")
    key(2)
    time.sleep(.18)
    key(28)
    folder = path.parent / "Local #1"
    wait_for(window, path, lambda s: (folder / "1").is_dir() and s["rows"][0] == "1" and s["selected"] == 0)
    click("file")
    click("file-Undo")
    wait_for(window, path, lambda s: not (folder / "1").exists() and s["rows"][0] == "Photos")
    click("root")
    wait_for(window, path, lambda s: s["path"] == "/")
    click("detach")
    wait_for(window, path, lambda s: len(s["windows"]) == 2)


def run(home, children):
    binary = Path(sys.argv[1]).resolve() / "hexface-thunar"
    folder = home / "Local #1"
    (folder / "Photos").mkdir(parents=True)
    (folder / "Photos/beach.jpg").touch()
    (folder / ".hidden").touch()
    for i in range(12):
        (folder / f"item{i:02}").touch()
    # A real one-pixel RGBA PNG plus the malformed JPEG in Photos.
    import struct
    import zlib
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    (folder / "item00").rename(folder / "item00.png")
    (folder / "item00.png").write_bytes(
        b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">2I5B", 1, 1, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(b"\0\xff\x33\x22\xff")) + chunk(b"IEND", b""))
    status = home / "status"
    args = [binary, "--duration", "55", "--status-file", status, folder.as_uri()]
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
        sp.check_call([env["HEXTK_SWAYMSG"], "focus output HEADLESS-1"])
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
