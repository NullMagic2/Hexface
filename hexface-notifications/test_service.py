#!/usr/bin/python3
"""M01–M03 end-to-end checks. Always start a private bus and disposable X server."""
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


def windows():
    """The gauges. No other notice has a window."""
    tree = sp.check_output(["xwininfo", "-root", "-tree"], text=True)
    return [line.split()[0] for line in tree.splitlines() if '"Notification ' in line]


def listed(summary="M01 notice"):
    """Whether the newest notice in the list has this summary. It never starts a service."""
    reply = bus.call_sync(PRIVATE, PRIVATE_PATH, PRIVATE+".Log", "List", GLib.Variant("(sub)", ("", 1, False)),
                          None, Gio.DBusCallFlags.NO_AUTO_START, 5000)
    return [row[6] for row in reply.unpack()[0]] == [summary] and not windows()


def gone():
    wait_for(lambda: not owns(PUBLIC) and not owns(PRIVATE) and not windows())


def quit_service(legacy=False):
    reply = call("Quit", path=PUBLIC_PATH if legacy else PRIVATE_PATH,
                 dest=PUBLIC if legacy else PRIVATE, interface=PRIVATE)
    assert reply.get_type_string() == "()"
    gone()


def notify(app="M01", actions=(), hints=None, timeout=0, error=None, replace=0, icon="", summary="M01 notice", body="hello"):
    payload = GLib.Variant("(susssasa{sv}i)", (app, replace, icon, summary, body, actions, hints or {}, timeout))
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
        wait_for(listed)
        quit_service(legacy=True)
        assert proc.wait(5) == 0
    print("NT01/NT05 passed standalone display, shared host and acknowledged Quit", flush=True)


def check_protocol():
    caps = call("GetCapabilities")
    assert caps.get_type_string() == "(as)" and set(caps.unpack()[0]) == {"actions", "body", "icon-static", "body-markup", "persistence"} | ({"sound"} if shutil.which("pw-play") else set())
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
                    dict(hints={"image-data": GLib.Variant("s", "bad")})]:
        notify(**invalid, error="InvalidArgs")
    request = Gio.DBusMessage.new_method_call(PUBLIC, PUBLIC_PATH, PUBLIC, "GetCapabilities")
    request.set_flags(Gio.DBusMessageFlags.NO_REPLY_EXPECTED)
    bus.send_message(request, Gio.DBusSendMessageFlags.NONE)
    assert notify(actions=["ok","OK"], hints={"x-extra": GLib.Variant("s","ignored")}) == 1
    wait_for(listed)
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
        wait_for(listed)
        proc.send_signal(signal.SIGQUIT)
        assert proc.wait(5) == 0
        gone()
    print("NT03/NT05 passed refusal, replacement, SIGQUIT and replacement", flush=True)


def check_activation():
    entry = Path(os.environ["XDG_CONFIG_HOME"])/"autostart/hexface-notifications.desktop"
    assert "OnlyShowIn=Hexface;" in entry.read_text()
    for file, key in [(entry,"Exec"), (Path.home()/"systemd/config/systemd/user/hexface-notifications.service","ExecStart")]:
        argv = shlex.split(next(s for s in file.read_text().splitlines() if s.startswith(key+"=")).split("=",1)[1])
        with child(argv) as proc:
            notify()
            wait_for(both)
            wait_for(listed)
            owner = daemon("GetConnectionUnixProcessID", PUBLIC)
            assert daemon("GetConnectionUnixProcessID", PRIVATE) == owner
            if owner != proc.pid:
                assert proc.wait(6) == 0
            quit_service()
            assert proc.wait(6) == 0
    notify()
    wait_for(listed)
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
        wait_for(listed)
        quit_service()
        assert owns(desktop) and proc.poll() is None
        notify()
        wait_for(both)
        assert daemon("GetConnectionUnixProcessID", PUBLIC) != proc.pid
        quit_service()
        assert proc.wait(10) == 0
    print("NT02/NT05 passed embedded Quit and standalone reactivation", flush=True)


def setting(key, value=None, kind="bool"):
    args = ["xfconf-query", "-c", "xfce4-notifyd", "-p", "/"+key]
    if value is None:
        return sp.check_output(args, text=True)
    if isinstance(value, list):
        args += ["-a"]
        for item in value:
            args += ["-t","string","-s",item]
    else:
        args += ["-t",kind,"-s",str(value).lower() if kind=="bool" else str(value)]
    sp.run(args+["-n"], check=True)


def close(ident):
    call("CloseNotification",GLib.Variant("(u)",(ident,)))


def drain():
    ctx=GLib.MainContext.default()
    while ctx.pending():
        ctx.iteration(False)


def expect_signal(ident, reason):
    wait_for(lambda: (drain(), ("NotificationClosed", (ident,reason)) in events)[1])


def panel(method, args=None, error=None):
    """The interface that the popup of the panel uses."""
    reply = call(method, args, dest=PRIVATE, path=PRIVATE_PATH, interface="org.hexface.Notifications", error=error)
    return None if reply is None else reply.unpack()


def rows():
    return call("List", GLib.Variant("(sub)", ("", 100, False)), dest=PRIVATE, path=PRIVATE_PATH,
                interface=PRIVATE+".Log").unpack()[0]


def closed(ident):
    drain()
    return [args[1] for name, args in events if name == "NotificationClosed" and args[0] == ident]


def invoke(row, action, error=None):
    return panel("Invoke", GLib.Variant("(ss)", (row, action)), error)


@contextmanager
def other_client():
    flags = Gio.DBusConnectionFlags
    peer = Gio.DBusConnection.new_for_address_sync(os.environ["DBUS_SESSION_BUS_ADDRESS"],
        flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION, None)
    peer.set_exit_on_close(False)
    try:
        yield peer
    finally:
        if not peer.is_closed():
            peer.close_sync()


def check_delivery():
    env = dict(os.environ, PATH=str(Path.home())+":"+os.environ["PATH"])
    player = Path.home()/"pw-play"
    player.write_text('#!/bin/sh\nprintf "%s\\n" "$1" >> "$HOME/plays"\nexit 1\n')
    player.chmod(0o700)
    plays = Path.home()/"plays"
    event = Path(os.environ["XDG_DATA_HOME"])/"sounds/freedesktop/stereo/test.wav"
    event.parent.mkdir(parents=True)
    event.write_bytes(b"fixture")
    value = GLib.Variant
    name = {"sound-name": value("s", "test")}
    urgent = {"urgency": value("y", 2)}

    def played(count):
        wait_for(lambda: plays.exists() and len(plays.read_text().splitlines()) == count)

    with child([EXE], env=env) as proc:
        wait_for(both)
        drain()
        events.clear()
        assert "sound" in call("GetCapabilities").unpack()[0]
        assert notify(replace=1, timeout=100, hints=name) == 1
        wait_for(listed)
        row = rows()[0][0]
        assert notify(replace=1, timeout=100, summary="Replacement", hints={"sound-file": value("s", str(event))}) == 1
        wait_for(lambda: listed("Replacement"))
        assert rows()[0][0] == row
        played(2)
        silent = notify(timeout=100, hints={**name, **urgent, "transient": value("b", True),
                                            "suppress-sound": value("b", True)})
        assert silent == 2
        time.sleep(.5)
        assert not closed(1) and not closed(2) and len(panel("LiveRows")[0]) == 2 and not windows()
        close(1)
        close(1)
        close(999)
        expect_signal(1, 3)
        assert closed(1) == [3] and next(r for r in rows() if r[0] == row)[-1]
        print("NT07/NT08 passed the list without windows, timeouts, replacement and idempotent close", flush=True)
        for key in ["desktop-entry", "desktop_entry"]:
            close(notify(app="ignored", hints={key: value("s", "Editor"), "transient": value("b", False)}))
        notify(hints={"value": value("u", 1)}, error="InvalidArgs")
        for app in ("editor", "Zulu", "Alpha", ""):
            close(notify(app=app))
        known = setting("applications/known_applications").splitlines()
        assert "ignored" not in known and known.count("Editor") == known.count("editor") == 1, known
        assert known.index("Alpha") < known.index("editor") < known.index("Zulu")
        setting("applications/muted_applications", ["Quiet"])
        notify(app="Quiet", summary="Muted", hints=name)
        wait_for(lambda: listed("Muted"))
        notify(app="Quiet", summary="Muted, urgent", hints={**name, **urgent})
        played(3)
        setting("applications/excluded-from-log", ["Ignored", "Denied"])
        setting("applications/denied-critical-notifications", ["Denied"])
        expect_signal(notify(app="Ignored", hints=name), 4)
        expect_signal(notify(app="Denied", hints={**name, **urgent}), 4)
        notify(app="Ignored", summary="Urgent", hints=urgent)
        wait_for(lambda: listed("Urgent"))
        setting("do-not-disturb", True)
        notify(summary="In quiet mode", hints={**name, **urgent})
        wait_for(lambda: listed("In quiet mode"))
        setting("do-not-disturb", False)
        setting("mute-sounds", True)
        close(notify(hints=name))
        setting("mute-sounds", False)
        close(notify(hints={"sound-file": value("s", "/missing")}))
        time.sleep(.2)
        played(3)
        quit_service()
        assert proc.wait(5) == 0
    with child([EXE], env=dict(os.environ, PATH="/nonexistent")) as proc:
        wait_for(both)
        assert "sound" not in call("GetCapabilities").unpack()[0]
        notify(hints=name)
        wait_for(listed)
        quit_service()
        assert proc.wait(5) == 0
    print("NT09–NT12 passed typed hints, rules, quiet mode and isolated audio", flush=True)


def check_answers():
    actions = ["default", "", "save", "Save"]
    with child([EXE]) as proc:
        wait_for(both)
        drain()
        events.clear()
        ident = notify(summary="Choices", actions=actions)
        row = rows()[0][0]
        assert panel("LiveRows") == ([row],) and rows()[0][8] == [("default", ""), ("save", "Save")]
        invoke(row, "unknown", error="InvalidArgs")
        invoke("unknown", "save", error="InvalidArgs")
        panel("Invoke", GLib.Variant("(s)", (row,)), error="InvalidArgs")
        assert invoke(row, "save") == ()
        expect_signal(ident, 2)
        assert events == [("ActionInvoked", (ident, "save")), ("NotificationClosed", (ident, 2))], events
        wait_for(lambda: all(r[0] != row for r in rows()))
        invoke(row, "save", error="InvalidArgs")
        with other_client() as peer:
            payload = GLib.Variant("(susssasa{sv}i)", ("Quits", 0, "", "Left", "", actions, {}, 0))
            left = peer.call_sync(PUBLIC, PUBLIC_PATH, PUBLIC, "Notify", payload, None,
                                  Gio.DBusCallFlags.NONE, 5000).unpack()[0]
            row = rows()[0][0]
            assert panel("LiveRows") == ([row],)
        wait_for(lambda: panel("LiveRows") == ([],))
        assert listed("Left") and not closed(left)
        invoke(row, "save", error="InvalidArgs")
        assert notify(replace=left, summary="Taken over", actions=actions) == left
        assert listed("Taken over") and rows()[0][0] == row and panel("LiveRows") == ([row],)
        call("Delete", GLib.Variant("(as)", ([row],)), dest=PRIVATE, path=PRIVATE_PATH, interface=PRIVATE+".Log")
        expect_signal(left, 2)
        many = [notify(summary="Many") for _ in range(300)]
        expect_signal(many[43], 1)
        assert not closed(many[44]) and len(panel("LiveRows")[0]) == 256
        call("Clear", dest=PRIVATE, path=PRIVATE_PATH, interface=PRIVATE+".Log")
        expect_signal(many[-1], 2)
        assert all(len(closed(i)) == 1 for i in many) and panel("LiveRows") == ([],)
        quit_service()
        assert proc.wait(6) == 0
    print("NT14/NT17 passed actions, checked input, leaving senders, retirement and clearing", flush=True)


def capture(xid):
    import struct
    from PIL import Image
    raw = sp.check_output(["xwd", "-silent", "-id", xid])
    header = struct.unpack_from(">25I", raw)
    offset = header[0]+12*header[19]
    return Image.frombytes("RGB", (header[4], header[5]), raw[offset:], "raw", "BGRX", header[12])


def check_gauge():
    from PIL import Image
    fill, track, background = (5, 94, 196), (179, 191, 209), (248, 250, 252)
    icon = Path(os.environ["XDG_DATA_HOME"])/"green.png"
    Image.new("RGBA", (40, 40), (0, 255, 0, 255)).save(icon)
    value = GLib.Variant

    def gauge(percent, **kwargs):
        return notify(summary="Brightness", hints={"value": value("i", percent), "transient": value("b", True)}, **kwargs)

    with child([EXE]) as proc:
        wait_for(both)
        drain()
        events.clear()
        before = rows()
        ident = gauge(40)
        wait_for(windows)
        xid = windows()[0]
        for percent in [-10, 0, 50, 100, 150]:
            assert gauge(percent, replace=ident) == ident
            part = max(0, min(percent, 100))/100

            def filled():
                image = capture(xid)
                line = [image.getpixel((x, image.height//2)) for x in range(20, image.width-20)]
                return line.count(fill) >= len(line)*part-8 and line.count(track) >= len(line)*(1-part)-8

            wait_for(filled)
            assert windows() == [xid]
        assert capture(xid).getpixel((3, 3)) == background
        expect_signal(ident, 1)
        wait_for(lambda: not windows())
        ident = gauge(30, icon=str(icon), timeout=700)
        wait_for(lambda: windows() and capture(windows()[0]).getpixel((32, 32)) == (0, 255, 0))
        other = gauge(60)
        expect_signal(ident, 1)
        wait_for(lambda: len(windows()) == 1)
        close(other)
        expect_signal(other, 3)
        wait_for(lambda: not windows())
        setting("do-not-disturb", True)
        close(gauge(10))
        setting("gauge-ignores-dnd", False)
        expect_signal(gauge(10), 4)
        setting("do-not-disturb", False)
        assert rows() == before
        notify(summary="A level to keep", hints={"value": value("i", 5)})
        wait_for(lambda: listed("A level to keep"))
        quit_service()
        assert proc.wait(6) == 0
    print("NT15/NT16 passed gauge pixels, icon, replacement, time and quiet mode", flush=True)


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
        events=[]
        subscription=bus.signal_subscribe(None,PUBLIC,None,PUBLIC_PATH,None,Gio.DBusSignalFlags.NONE,
            lambda conn,sender,path,iface,member,params: events.append((member,params.unpack())))
        check_delivery()
        check_answers()
        check_gauge()
