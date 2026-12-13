#!/usr/bin/env python3
"""Check the dedicated login's switching keys with native windows in run_wayland_fixture.py."""
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import time


def focused(node):
    if node["focused"]:
        return node.get("pid")
    for child in node["nodes"] + node["floating_nodes"]:
        pid = focused(child)
        if pid is not None:
            return pid


def expect_focus(window):
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        pid = focused(json.loads(sp.check_output([swaymsg, "-r", "-t", "get_tree"])))
        if pid == window.pid:
            return
        if window.poll() is not None:
            raise RuntimeError(f"Window exited with {window.returncode}")
        time.sleep(0.03)
    raise AssertionError(f"Expected PID {window.pid}, focused PID {pid}")


def tab(shift, expected):
    tmp = root / "tmp.json"
    tmp.write_text(json.dumps(dict(op="key", key=15, mods=9 if shift else 8, sequence=time.monotonic_ns())))
    tmp.replace(root / "command.json")
    expect_focus(expected)


if os.environ.get("HEXTK_WAYLAND_PRIVATE") != "1" or "DISPLAY" in os.environ:
    sys.exit("Run under tools/run_wayland_fixture.py")
root = Path(os.environ["XDG_RUNTIME_DIR"]) / "peer"
swaymsg = os.environ["HEXTK_SWAYMSG"]
binary = Path(sys.argv[1]).resolve() / "hexface-thunar"
children = []
try:
    peer = sp.Popen([sys.executable, "apps/hexface/tests/fixtures/wayland_input_peer.py", root],
                    stdout=sp.PIPE, text=True)
    children.append(peer)
    assert peer.stdout.readline().strip() == "ready"
    sp.check_call([swaymsg, "focus output HEADLESS-1"])
    for line in Path("hex-desktop/wayland_session.rs").read_text().splitlines():
        if line.startswith("bindsym Mod1+") and "+Tab " in line:
            sp.check_call([swaymsg, line])
    for index in range(3):
        folder = Path.home() / str(index)
        folder.mkdir()
        window = sp.Popen([binary, "--standalone", "--duration", "45", folder])
        children.append(window)
        expect_focus(window)
    _, a, b, c = children
    tab(False, a)
    tab(False, b)
    tab(True, a)
    tab(True, c)
    sp.check_call([swaymsg, "floating enable"])
    tab(False, a)
    tab(True, c)
    sp.check_call([swaymsg, "move container to workspace private"])
    sp.check_call([swaymsg, f"[pid={b.pid}] focus"])
    expect_focus(b)
    tab(False, a)
    tab(True, b)
    print("Wayland Alt+Tab and Alt+Shift+Tab switch and wrap between three native windows")
finally:
    for child in reversed(children):
        child.terminate()
        try:
            child.wait(timeout=3)
        except sp.TimeoutExpired:
            child.kill()
            child.wait()
