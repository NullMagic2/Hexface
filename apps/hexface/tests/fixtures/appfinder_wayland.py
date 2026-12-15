#!/usr/bin/env python3
"""Run only in the private native Sway fixture. The second client supplies virtual input."""
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import time

root = Path(os.environ["HOME"])
assert root.name.startswith("hextk-private-wayland-") and "DISPLAY" not in os.environ
assert os.environ["HEXTK_WAYLAND_PRIVATE"] == "1"
finder = Path(sys.argv[1]).resolve()
sway = os.environ["HEXTK_SWAYMSG"]
peer_root = root / "runtime/peer"
status = root / "status"


def check_xwayland():
    # A separate nested X server. Keep the native compositor and bus private.
    import secrets
    import select
    auth = root / "xauthority"
    auth.touch(mode=0o600)
    secret = secrets.token_hex(16)
    def authorize(display):
        sp.run(["xauth", "-f", auth, "add", display, ".", secret], check=True)
    authorize(":0")
    with sp.Popen(["Xwayland", "-displayfd", "1", "-auth", auth, "-nolisten", "tcp",
                   "-geometry", "800x600"], stdout=sp.PIPE, text=True) as server:
        try:
            assert select.select([server.stdout], [], [], 10)[0]
            display = ":" + str(int(server.stdout.readline()))
            authorize(display)
            env = dict(os.environ, XAUTHORITY=str(auth), DISPLAY=display,
                       XDG_DATA_DIRS=str(root / "empty"), XDG_CONFIG_DIRS=str(root / "empty"))
            with sp.Popen([finder, "--display", display, "--disable-server", "--collapsed",
                           "--duration", "25", "--status-file", status], env=env) as child:
                try:
                    for _ in range(200):
                        if status.exists() and json.loads(status.read_text()).get("dialogs"):
                            break
                        assert child.poll() is None
                        time.sleep(.05)
                    dialog = json.loads(status.read_text())["dialogs"][0]
                    info = sp.check_output(["xwininfo", "-id", str(dialog["id"])], env=env, text=True)
                    assert "Run Program" in info and "IsViewable" in info
                    sp.run(["xdotool", "windowfocus", "--sync", str(dialog["id"]), "key", "Escape"],
                           env=env, check=True, timeout=5)
                    assert child.wait(timeout=8) == 0
                finally:
                    if child.poll() is None:
                        child.terminate()
        finally:
            server.terminate()
    print("Explicit X11 selection on nested XWayland passed")


if "--xwayland" in sys.argv:
    check_xwayland()
    sys.exit(0)

record = root / "record"
executable = root / "cx"
executable.write_text("""#!/usr/bin/python3
from pathlib import Path
import os, json
Path.home().joinpath('record').write_text(json.dumps([os.getenv('DISPLAY'),os.getenv('WAYLAND_DISPLAY'),os.getenv('XDG_ACTIVATION_TOKEN')]))
""")
executable.chmod(0o700)
apps = root / "data/applications"
apps.mkdir(parents=True)
(apps / "cx.desktop").write_text("[Desktop Entry]\nType=Application\nName=Cx\nExec=cx\n")
os.environ.update(PATH=str(root), XDG_CURRENT_DESKTOP="XFCE")
peer = sp.Popen([sys.executable, Path(__file__).with_name("wayland_input_peer.py"), peer_root],
                stdout=sp.PIPE, text=True)
children = [peer]
sequence = 0


def limited_display():
    """Relay this fixture's private socket, withholding optional registry events."""
    import socket
    import struct
    import threading

    path = root / "runtime/limited"
    listener = socket.socket(socket.AF_UNIX)
    listener.bind(str(path))
    listener.listen(1)
    host = socket.socket(socket.AF_UNIX)
    host.connect(os.environ["WAYLAND_DISPLAY"])

    def relay(src, dst, filter_globals):
        pending = b""
        try:
            while True:
                data, fds, flags, _ = socket.recv_fds(src, 65536, 64)
                if not data:
                    return
                try:
                    assert not flags & socket.MSG_CTRUNC
                    if filter_globals:
                        pending += data
                        data = b""
                        while len(pending) >= 8:
                            _, header = struct.unpack_from("=II", pending)
                            length = header >> 16
                            assert length >= 8
                            if len(pending) < length:
                                break
                            event, pending = pending[:length], pending[length:]
                            if header & 65535 == 0 and event[16:].split(b"\0")[0] in (
                                    b"xdg_activation_v1", b"wl_data_device_manager", b"wp_color_manager_v1"):
                                continue
                            data += event
                    if data:
                        n = socket.send_fds(dst, [data], fds) if fds else 0
                        dst.sendall(data[n:])
                    else:
                        assert not fds
                finally:
                    for fd in fds:
                        os.close(fd)
        except (BrokenPipeError, ConnectionResetError):
            pass
        finally:
            dst.shutdown(socket.SHUT_WR)

    def serve():
        client, _ = listener.accept()
        with client, host, listener:
            events = threading.Thread(target=relay, args=(host, client, True), daemon=True)
            events.start()
            relay(client, host, False)
            events.join(2)

    threading.Thread(target=serve, daemon=True).start()
    return str(path)


def wait(check):
    for _ in range(250):
        if check():
            return
        for child in children:
            assert child.poll() is None, (child.args, child.returncode)
        time.sleep(.03)
    raise AssertionError(status.read_text() if status.exists() else "no status")


def state():
    windows = json.loads(status.read_text())["windows"] if status.is_file() else []
    return windows[0] if windows else {}


def send(op, **fields):
    global sequence
    sequence += 1
    path = peer_root / "next"
    path.write_text(json.dumps(dict(fields, op=op, sequence=sequence)))
    path.replace(peer_root / "command.json")
    wait(lambda: json.loads((peer_root / "status.json").read_text()).get("command") == sequence)


def key(n):
    send("key", key=n)


def launch():
    key(28)
    wait(lambda: record.exists() and not state())
    display, wayland, token = json.loads(record.read_text())
    assert display is None and wayland == os.environ["WAYLAND_DISPLAY"]
    if json.loads(status.read_text())["activation"]:
        assert token
    record.unlink()


try:
    assert peer.stdout.readline().strip() == "ready"
    sp.run([sway, "focus output HEADLESS-1"], check=True)
    limited = "--limited" in sys.argv
    if limited:
        os.environ["WAYLAND_DISPLAY"] = limited_display()
    child = sp.Popen([finder, "--status-file", status, "--duration", "55"])
    children.append(child)
    wait(lambda: state().get("focus") and state()["rows"] == 1)
    key(45)  # x
    key(105)  # Left
    wait(lambda: state().get("query") == "x" and state()["caret"] == 0)
    for scale in (1, 1.25, 1.5, 1.75, 2, 1):
        sp.run([sway, "output HEADLESS-1 scale " + str(scale)], check=True)
        wait(lambda: state().get("scale_120") == int(scale * 120))
        if scale == 1.25:
            key(40)  # eacute
            wait(lambda: state()["query"] == "éx" and state()["caret"] == 1)
        if scale == 2:
            key(46)  # c
            wait(lambda: state()["query"] == "écx" and state()["caret"] == 2)
    print("AF45: native configure and repaint at five densities", flush=True)
    # The private 640x320 output includes Sway's titlebar.
    def click_header(x):
        send("press", x=x, y=48)
        send("release", x=x, y=48)

    click_header(531)
    wait(lambda: state().get("query") == "")
    click_header(593)
    wait(lambda: not state()["expanded"])
    click_header(593)
    wait(lambda: state()["expanded"])
    key(45)  # x
    key(105)  # Left
    key(46)  # c
    wait(lambda: state().get("query") == "cx")
    click_header(531)
    wait(lambda: state().get("query") == "")
    print("Native search, cursor insertion, clear and mode button passed", flush=True)
    send("move", x=100, y=96)
    send("press", x=100, y=96)
    send("move", x=135, y=107)
    if limited:
        caps = json.loads(status.read_text())
        assert not caps["drag"] and not caps["activation"] and not caps["unified_color"]
        wait(lambda: state().get("error") and state()["drags"] == 0)
    else:
        wait(lambda: state().get("drags") == 1)
    send("release", x=135, y=107)
    time.sleep(.3)
    key(46)
    wait(lambda: state().get("query") == "c")
    launch()
    sp.run([finder, "-c"], check=True)
    wait(lambda: state().get("focus") and not state()["expanded"])
    key(46)
    wait(lambda: state().get("query") == "c" and state()["rows"] > 0)
    key(108)
    wait(lambda: state().get("popup") is not None)
    key(1)
    wait(lambda: state().get("popup") is None and state().get("query") == "c")
    key(108)
    wait(lambda: state().get("popup") is not None)
    key(28)
    wait(lambda: state().get("query") == "cx" and state()["popup"] is None)
    launch()
    sp.run([finder, "-q"], check=True)
    assert child.wait(timeout=6) == 0
    if limited:
        print("AF48: missing drag, color and activation support, still completed and launched")
    else:
        print("AF48: native toplevel, focus, drag, launch token, service reopen and completion popup", flush=True)
finally:
    for process in children:
        if process.poll() is None:
            process.terminate()
            process.wait(timeout=4)
