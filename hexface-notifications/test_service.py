#!/usr/bin/python3
"""M01 end-to-end checks. Always start a private bus and disposable X server."""
from pathlib import Path
from contextlib import contextmanager
import os
import shlex
import shutil
import signal
import subprocess as sp
import sys
import tempfile
import time
import xml.etree.ElementTree as ET

PUBLIC = "org.freedesktop.Notifications"
PRIVATE = "org.xfce.Notifyd"
DBUS = "org.freedesktop.DBus"
PUBLIC_PATH = "/org/freedesktop/Notifications"
PRIVATE_PATH = "/org/xfce/Notifyd"
EXE = Path(sys.argv[1]).resolve(strict=True)
HOST = EXE.with_name("hextk-desktop-session")


@contextmanager
def child(*args, **kwargs):
    with sp.Popen(*args, **kwargs) as proc:
        try:
            yield proc
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(3)
                except sp.TimeoutExpired:
                    proc.kill()


def run_private():
    with tempfile.TemporaryDirectory(prefix="hexface-nt-") as tmp:
        root = Path(tmp)
        env = dict(HOME=tmp, PATH=os.environ["PATH"], LC_ALL="C.UTF-8",
                   XDG_RUNTIME_DIR=tmp, XDG_DATA_HOME=str(root/"profile/data"),
                   XDG_CONFIG_HOME=str(root/"profile/config"), XDG_CURRENT_DESKTOP="Hexface:XFCE")
        for name, args in [("profile", []), ("systemd", ["--systemd"])]:
            sp.run([EXE, "--install-activation", root/name, *args], env=env, check=True)
        assert sp.run([EXE, "--install-activation", root/"profile"], env=env, capture_output=True).returncode
        for name in [PUBLIC, PRIVATE]:
            f = Path("data/dbus-1/services")/(name+".service")
            assert "SystemdService=" not in (root/"profile"/f).read_text()
            assert "SystemdService=hexface-notifications.service" in (root/"systemd"/f).read_text()
        unit = root/"systemd/config/systemd/user/hexface-notifications.service"
        assert "Type=dbus\nBusName="+PUBLIC in unit.read_text()
        if shutil.which("systemd-analyze"):
            sp.run(["systemd-analyze", "--user", "verify", "--man=no", unit], env=env, check=True)
        assert "Hidden=true" in (root/"profile/config/autostart/xfce4-notifyd.desktop").read_text()
        sp.run(["xvfb-run", "-a", "-s", "-screen 0 1024x768x24 -nolisten tcp",
                "dbus-run-session", "--", sys.executable, __file__, EXE, "--private", tmp],
               env=env, timeout=80, check=True)


def wait_for(check):
    until = time.monotonic()+6
    while time.monotonic() < until:
        if check():
            return
        time.sleep(.03)
    raise AssertionError(check)


def call(method, args=None, *, dest=PUBLIC, path=PUBLIC_PATH, interface=PUBLIC, error=None):
    try:
        reply = bus.call_sync(dest, path, interface, method, args, None, Gio.DBusCallFlags.NONE, 5000)
    except GLib.Error as exc:
        if error and error in str(exc):
            return
        raise
    assert not error, (method, reply)
    return reply


def daemon(method, name, flags=None):
    args = (name,) if flags is None else (name, flags)
    return call(method, GLib.Variant("(s)" if flags is None else "(su)", args),
                dest=DBUS, path="/org/freedesktop/DBus", interface=DBUS).unpack()[0]


def owns(name):
    return daemon("NameHasOwner", name)


def both():
    return owns(PUBLIC) and owns(PRIVATE) and daemon("GetNameOwner", PUBLIC) == daemon("GetNameOwner", PRIVATE)


def visible():
    return "M01 bubble" in sp.check_output(["xwininfo", "-root", "-tree"], text=True)


def gone():
    wait_for(lambda: not owns(PUBLIC) and not owns(PRIVATE) and not visible())


def quit_service(legacy=False):
    reply = call("Quit", path=PUBLIC_PATH if legacy else PRIVATE_PATH,
                 dest=PUBLIC if legacy else PRIVATE, interface=PRIVATE)
    assert reply.get_type_string() == "()"
    gone()


def notify(app="M01", actions=(), hints=None, timeout=0, error=None):
    payload = GLib.Variant("(susssasa{sv}i)", (app, 0, "", "M01 bubble", "hello", actions, hints or {}, timeout))
    reply = call("Notify", payload, error=error)
    if not error:
        assert reply.get_type_string() == "(u)" and reply.unpack()[0] > 0
        return reply.unpack()[0]


def check_startup():
    headless = dict(os.environ)
    display = headless.pop("DISPLAY")
    for flag in ["-V", "--version"]:
        assert b"hexface-notifications " in sp.check_output([EXE, flag], env=headless)
    for args, env in [([], headless), ([], dict(headless, WAYLAND_DISPLAY="missing")),
                      (["--display", ":65000"], os.environ), (["--bad-option"], os.environ),
                      (["--activate"], dict(os.environ, XDG_CURRENT_DESKTOP="XFCE"))]:
        p = sp.run([EXE, *args], env=env, capture_output=True, timeout=6)
        assert p.returncode > 0 and b"panicked" not in p.stderr, p
        gone()
    with child([EXE, "--display", display], env=headless) as proc:
        wait_for(both)
        assert daemon("GetConnectionUnixProcessID", PUBLIC) == proc.pid
        check_protocol()
        quit_service()
        assert proc.wait(5) == 0
    with child([HOST, "--notifications"]) as proc:
        wait_for(both)
        notify()
        wait_for(visible)
        quit_service(legacy=True)
        assert proc.wait(5) == 0
    print("NT01/NT05 passed standalone display, shared host and acknowledged Quit", flush=True)


def check_protocol():
    caps = call("GetCapabilities")
    assert caps.get_type_string() == "(as)" and set(caps.unpack()[0]) == {"actions", "body", "icon-static"}
    info = call("GetServerInformation")
    assert info.get_type_string() == "(ssss)"
    name, vendor, version, spec = info.unpack()
    assert (name, vendor, spec) == ("Hexface", "HexTk", "1.2") and version
    for path, dest in [(PUBLIC_PATH, PUBLIC), (PRIVATE_PATH, PRIVATE)]:
        tree = ET.fromstring(call("Introspect", path=path, dest=dest,
                                 interface=DBUS+".Introspectable").unpack()[0])
        assert tree.get("name") == path
        assert tree.find(f"./interface[@name='{PRIVATE}']/method[@name='Quit']") is not None
        if path == PUBLIC_PATH:
            args = tree.findall(f"./interface[@name='{PUBLIC}']/method[@name='Notify']/arg")
            assert "".join(a.get("type") for a in args if a.get("direction")=="in") == "susssasa{sv}i"
    call("GetCapabilities", path="/wrong", error="UnknownObject")
    call("GetCapabilities", path=PRIVATE_PATH, error="UnknownInterface")
    call("Quit", error="UnknownMethod")
    call("Quit", GLib.Variant("(s)", ("bad",)), interface=PRIVATE, error="InvalidArgs")
    call("Notify", GLib.Variant("(u)", (0,)), error="InvalidArgs")
    for invalid in [dict(app="x"*8193), dict(actions=["odd"]), dict(actions=["a","b"]*17),
                    dict(timeout=-2), dict(hints={"x": GLib.Variant("s","wrong")}),
                    dict(hints={"resident": GLib.Variant("u",1)}),
                    dict(hints={str(i):GLib.Variant("i",i) for i in range(65)}),
                    dict(hints={"image-data": GLib.Variant("(iiibiiay)", (3,3,1,True,8,4,b"x"))})]:
        notify(**invalid, error="InvalidArgs")
    request = Gio.DBusMessage.new_method_call(PUBLIC, PUBLIC_PATH, PUBLIC, "GetCapabilities")
    request.set_flags(Gio.DBusMessageFlags.NO_REPLY_EXPECTED)
    bus.send_message(request, Gio.DBusSendMessageFlags.NONE)
    assert notify(actions=["ok","OK"], hints={"x-extra": GLib.Variant("s","ignored")}) == 1
    wait_for(visible)
    # HexTk deliberately drops the socket on frames above its 4 MiB ceiling.
    pid = daemon("GetConnectionUnixProcessID", PUBLIC)
    notify(app="x"*(4*1024*1024), error="NoReply")
    wait_for(both)
    assert daemon("GetConnectionUnixProcessID", PRIVATE) == pid
    assert notify() == 2
    print("NT04/NT06 passed signatures, capabilities, routing, limits and recovery", flush=True)


def check_ownership():
    for name in (PUBLIC, PRIVATE):
        assert daemon("RequestName", name, 4) == 1
        result = sp.run([EXE], timeout=6, capture_output=True)
        assert result.returncode > 0 and name.encode() in result.stderr, result
        assert daemon("GetNameOwner", name) == bus.get_unique_name()
        assert not owns(PRIVATE if name==PUBLIC else PUBLIC)
        assert daemon("ReleaseName", name) == 1
    for name in (PUBLIC, PRIVATE):
        assert daemon("RequestName", name, 5) == 1
    with child([EXE]) as proc:
        wait_for(lambda: both() and daemon("GetConnectionUnixProcessID", PUBLIC) == proc.pid)
        for name in (PUBLIC, PRIVATE):
            assert daemon("ReleaseName", name) in (1, 3)
        notify()
        wait_for(visible)
        proc.send_signal(signal.SIGQUIT)
        assert proc.wait(5) == 0
        gone()
    print("NT03/NT05 passed refusal, replacement, SIGQUIT and window teardown", flush=True)


def check_activation():
    entry = Path(os.environ["XDG_CONFIG_HOME"])/"autostart/hexface-notifications.desktop"
    assert "OnlyShowIn=Hexface;" in entry.read_text()
    for file, key in [(entry,"Exec"), (Path.home()/"systemd/config/systemd/user/hexface-notifications.service","ExecStart")]:
        argv = shlex.split(next(s for s in file.read_text().splitlines() if s.startswith(key+"=")).split("=",1)[1])
        with child(argv) as proc:
            notify()
            wait_for(both)
            wait_for(visible)
            owner = daemon("GetConnectionUnixProcessID", PUBLIC)
            assert daemon("GetConnectionUnixProcessID", PRIVATE) == owner
            if owner != proc.pid:
                assert proc.wait(6) == 0
            quit_service()
            assert proc.wait(6) == 0
    notify()
    wait_for(visible)
    quit_service()
    assert call("Introspect", path=PRIVATE_PATH, dest=PRIVATE, interface=DBUS+".Introspectable")
    wait_for(both)
    quit_service()
    print("NT02 passed both demand activations and login/unit races", flush=True)


def check_embedded():
    desktop = "org.hextk.DesktopComponents"
    with child([HOST, "--session", "--duration", "5"]) as proc:
        wait_for(both)
        assert daemon("GetConnectionUnixProcessID", PUBLIC) == proc.pid
        notify()
        wait_for(visible)
        quit_service()
        assert owns(desktop) and proc.poll() is None
        notify()
        wait_for(both)
        assert daemon("GetConnectionUnixProcessID", PUBLIC) != proc.pid
        quit_service()
        assert proc.wait(10) == 0
    print("NT02/NT05 passed embedded Quit and standalone reactivation", flush=True)


def disconnect():
    with child(["dbus-daemon", "--session", "--nofork", "--print-address=1"],
                  stdout=sp.PIPE, text=True) as daemon_proc:
        address = daemon_proc.stdout.readline().strip()
        with child([EXE], env=dict(os.environ, DBUS_SESSION_BUS_ADDRESS=address)) as proc:
            try:
                flags = Gio.DBusConnectionFlags
                private = Gio.DBusConnection.new_for_address_sync(
                    address, flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION, None)
                private.set_exit_on_close(False)
                wait_for(lambda: private.call_sync(DBUS,"/org/freedesktop/DBus",DBUS,"NameHasOwner",
                         GLib.Variant("(s)",(PUBLIC,)),None,Gio.DBusCallFlags.NONE,2000).unpack()[0])
            finally:
                daemon_proc.terminate()
            assert proc.wait(5) == 0
    print("NT03 passed session bus disconnect", flush=True)


if __name__ == "__main__":
    if len(sys.argv) == 2:
        run_private()
    else:
        from gi.repository import Gio, GLib
        assert sys.argv[2] == "--private" and sys.argv[3] == os.environ["HOME"] == os.environ["XDG_RUNTIME_DIR"]
        bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        check_startup()
        check_ownership()
        check_activation()
        check_embedded()
        disconnect()
