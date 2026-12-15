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


def visible():
    return "M01 bubble" in sp.check_output(["xwininfo", "-root", "-tree"], text=True)


def gone():
    wait_for(lambda: not owns(PUBLIC) and not owns(PRIVATE) and not visible())


def quit_service(legacy=False):
    reply = call("Quit", path=PUBLIC_PATH if legacy else PRIVATE_PATH,
                 dest=PUBLIC if legacy else PRIVATE, interface=PRIVATE)
    assert reply.get_type_string() == "()"
    gone()


def notify(app="M01", actions=(), hints=None, timeout=0, error=None, replace=0, icon="", summary="M01 bubble", body="hello"):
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
        wait_for(visible)
        quit_service(legacy=True)
        assert proc.wait(5) == 0
    print("NT01/NT05 passed standalone display, shared host and acknowledged Quit", flush=True)


def check_protocol():
    caps = call("GetCapabilities")
    assert caps.get_type_string() == "(as)" and set(caps.unpack()[0]) == {"actions", "body", "icon-static","action-icons","body-markup","body-hyperlinks"} | ({"sound"} if shutil.which("pw-play") else set())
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


def window_id(text):
    tree=sp.check_output(["xwininfo","-root","-tree"],text=True)
    return next((line.split()[0] for line in tree.splitlines() if text in line and "Notification " in line),None)


def check_delivery():
    env=dict(os.environ, PATH=str(Path.home())+":"+os.environ["PATH"])
    player=Path.home()/"pw-play"
    player.write_text('#!/bin/sh\nprintf "%s\\n" "$1" >> "$HOME/plays"\nexit 1\n')
    player.chmod(0o700)
    plays=Path.home()/"plays"
    event=Path(os.environ["XDG_DATA_HOME"])/"sounds/freedesktop/stereo/test.wav"
    event.parent.mkdir(parents=True)
    event.write_bytes(b"fixture")
    value=GLib.Variant
    name={"sound-name":value("s","test")}
    urgent={"urgency":value("y",2)}
    gauge={"value":value("i",0)}
    with child([EXE],env=env) as proc:
        wait_for(both)
        events.clear()
        assert "sound" in call("GetCapabilities").unpack()[0]
        ident=notify(replace=1,timeout=800,hints=name)
        assert ident==1
        wait_for(visible)
        xid=window_id("M01 bubble")
        assert notify(replace=1,summary="Replacement",hints={"sound-file":value("s",str(event))})==1
        wait_for(lambda: window_id("Replacement")==xid)
        wait_for(lambda: plays.exists() and len(plays.read_text().splitlines())==2)
        other=notify(timeout=120,hints={**name,"suppress-sound":value("b",True)})
        assert other==2
        expect_signal(2,1)
        time.sleep(.85)
        assert window_id("Replacement")==xid
        close(1)
        close(1)
        close(999)
        expect_signal(1,3)
        assert events.count(("NotificationClosed",(1,3)))==1
        print("NT07/NT08 passed in-place replacement, pending timer and idempotent close",flush=True)
        for key in ["desktop-entry","desktop_entry"]:
            ident=notify(app="ignored",hints={key:value("s","Editor"),"transient":value("b",False),
                "x-canonical-private-icon-only":value("b",False),"action-icons":value("b",False)})
            close(ident)
        notify(hints={"value":value("u",1)},error="InvalidArgs")
        notify(hints={"action-icons":value("s","false")},error="InvalidArgs")
        for app in ("editor","Zulu","Alpha",""):
            close(notify(app=app))
        known=setting("applications/known_applications").splitlines()
        assert "ignored" not in known and known.count("Editor")==known.count("editor")==1,known
        assert known.index("Alpha")<known.index("editor")<known.index("Zulu")
        setting("applications/muted_applications",["Editor"])
        setting("applications/denied-critical-notifications",["Editor"])
        expect_signal(notify(app="EDIt",hints={**gauge,**name}),4)
        expect_signal(notify(app="Editor",hints=urgent),4)
        live=notify(app="editor",hints=urgent,timeout=50,summary="Allowed")
        wait_for(lambda: window_id("Allowed"))
        normal=notify(summary="Remove me")
        setting("do-not-disturb",True)
        expect_signal(normal,4)
        assert window_id("Allowed")
        expect_signal(notify(hints=name),4)
        allowed=notify(hints=gauge)
        wait_for(lambda: window_id(f"Notification {allowed} —"))
        close(allowed)
        setting("gauge-ignores-dnd",False)
        expect_signal(notify(hints=gauge),4)
        assert notify(replace=live,hints=name)==live
        expect_signal(live,1)
        setting("do-not-disturb",False)
        setting("mute-sounds",True)
        close(notify(hints=name))
        setting("mute-sounds",False)
        close(notify(hints={"sound-file":value("s","/missing")}))
        time.sleep(.2)
        assert plays.read_text().splitlines()==[str(event)]*2, plays.read_text()
        quit_service()
        assert proc.wait(5)==0
    with child([EXE],env=dict(os.environ,PATH="/nonexistent")) as proc:
        wait_for(both)
        assert "sound" not in call("GetCapabilities").unpack()[0]
        notify(hints=name)
        wait_for(visible)
        quit_service()
        assert proc.wait(5)==0
    print("NT09–NT12 passed typed hints, Xfconf identity, live quiet mode, permissions and isolated audio",flush=True)


def capture(xid):
    import struct
    from PIL import Image
    raw=sp.check_output(["xwd","-silent","-id",xid])
    header=struct.unpack_from(">25I",raw)
    offset=header[0]+12*header[19]
    return Image.frombytes("RGB",(header[4],header[5]),raw[offset:],"raw","BGRX",header[12])


def click(xid,x,y):
    sp.run(["xdotool","mousemove","--window",xid,str(x),str(y),"click","1"],check=True)


def check_bubbles():
    from PIL import Image
    data=Path(os.environ["XDG_DATA_HOME"])
    applications=data/"applications"
    applications.mkdir(exist_ok=True)
    link=Path.home()/"open-link"
    link.write_text('#!/bin/sh\nprintf "%s" "$1" > "$HOME/uri"\n')
    link.chmod(0o700)
    opened=Path.home()/"uri"
    icon=data/"green.png"
    Image.new("RGBA",(18,18),(0,255,0,255)).save(icon)
    (applications/"bubble.desktop").write_text(
        f"[Desktop Entry]\nType=Application\nName=Example\nExec={link} %u\nIcon={icon}\nMimeType=x-scheme-handler/https;\n")
    (Path(os.environ["XDG_CONFIG_HOME"])/"mimeapps.list").write_text(
        "[Default Applications]\nx-scheme-handler/https=bubble.desktop;\n")
    theme=data/"themes/Fixture/xfce-notify-4.0"
    theme.mkdir(parents=True)
    (theme/"gtk.css").write_text("#XfceNotifyWindow {background-color:#4d4d4d;} #XfceNotifyWindow label {color:#fff;}")
    setting("theme","Fixture","string")
    v=GLib.Variant
    with child([EXE]) as proc:
        wait_for(both)
        events.clear()
        ident=notify(app="Example",summary="Private Title",body="Private body")
        wait_for(lambda:window_id("Private Title"))
        xid=window_id("Private Title")
        wait_for(lambda:capture(xid).getpixel((3,3))==(77,77,77))
        full=capture(xid)
        setting("notification-display-fields","icon-summary","string")
        wait_for(lambda:capture(xid).height<full.height)
        assert window_id("Private Title")==xid
        setting("notification-display-fields","icon-appname","string")
        wait_for(lambda:window_id("Example")==xid)
        assert not window_id("Private Title")
        setting("notification-display-fields","full","string")
        wait_for(lambda:window_id("Private Title")==xid)
        setting("min-width","440","uint")
        setting("min-width-enabled",True)
        wait_for(lambda:capture(xid).width==440)
        setting("initial-opacity","0.5","double")
        setting("theme","missing","string")
        wait_for(lambda:capture(xid).getpixel((3,3))==(248,250,252))
        notify(replace=ident,summary="Long body",body="Unusually long wrapped text. "*140)
        wait_for(lambda:window_id("Long body")==xid and capture(xid).height>full.height)
        print("NT13/NT18 passed live privacy, theme colors, minimum width and long text",flush=True)
        setting("theme","Fixture","string")
        setting("min-width-enabled",False)
        def update(title,**kwargs):
            assert notify(summary=title,replace=ident,**kwargs)==ident
            wait_for(lambda:window_id(title)==xid)
        red=v("(iiibiiay)",(1,1,4,True,8,4,b"\xff\x00\x00\xff"))
        bad=v("(iiibiiay)",(3,3,1,True,8,4,b"x"))
        transparent=v("(iiibiiay)",(1,1,4,True,8,4,b"\xff\x00\x00\x00"))
        def has_color(color):
            return sum(n for n,c in capture(xid).getcolors(1000000) if c==color)>200
        update("Raw",hints={"image_data":red,"image-path":v("s",str(icon))})
        wait_for(lambda:has_color((255,0,0)))
        update("Path",hints={"image-data":bad,"image_path":v("s",str(icon))})
        wait_for(lambda:has_color((0,255,0)))
        update("Legacy",hints={"icon_data":red,"image-path":v("s","/missing")})
        wait_for(lambda:has_color((255,0,0)))
        update("App icon",icon=str(icon),hints={"icon-data":red})
        wait_for(lambda:has_color((0,255,0)))
        update("Transparent",hints={"image-data":transparent})
        wait_for(lambda:not has_color((255,0,0)) and not has_color((0,255,0)))
        update("Desktop fallback",hints={"desktop_entry":v("s","bubble")})
        wait_for(lambda:has_color((0,255,0)))
        flag={"x-canonical-private-icon-only":v("b",False)}
        notify(replace=ident,summary="Hidden",hints={**flag,"image-data":red})
        wait_for(lambda:has_color((255,0,0)))
        assert not window_id("Hidden")
        update("Missing",hints=flag)
        for theme,fill,track in [("Fixture",(135,214,255),(80,100,124)),("Default",(5,94,196),(179,191,209))]:
            setting("theme",theme,"string")
            for percent in [-10,0,50,100,150]:
                notify(replace=ident,summary="Level",hints={"value":v("i",percent)})
                def filled():
                    image=capture(xid)
                    row=[image.getpixel((x,16)) for x in range(10,image.width-10)]
                    width=round(len(row)*max(0,min(percent,100))/100)
                    return row==[fill]*width+[track]*(len(row)-width)
                try:
                    wait_for(filled)
                except Exception:
                    print(theme,percent,capture(xid).getcolors(1000000)[:12],flush=True)
                    raise
                assert not window_id("Level")
        setting("show-text-with-gauge",True)
        wait_for(lambda:window_id("Level")==xid)
        print("NT15/NT16 passed image precedence, bad stride, alpha, icon only and gauge pixels",flush=True)
        update("Choices",body="<b>Bold</b> and <i>italics</i>",actions=["default","","save","Save"],
               hints={"action-icons":v("b",True),"resident":v("b",True)})
        time.sleep(.35)
        click(xid,160,108)
        expect_signal(ident,2)
        assert events[-2:]==[("ActionInvoked",(ident,"save")),("NotificationClosed",(ident,2))],events
        wait_for(lambda:not window_id("Choices"))
        ident=notify(summary="Surface",actions=["default",""])
        wait_for(lambda:window_id("Surface"))
        time.sleep(.3)
        click(window_id("Surface"),120,19)
        expect_signal(ident,2)
        assert ("ActionInvoked",(ident,"default")) not in events
        print("NT17 passed action identity, resident dismissal, surface and signal order",flush=True)
        ident=notify(summary="Safe link",body='<a href="https://example.invalid/">Open page</a>')
        wait_for(lambda:window_id("Safe link"))
        time.sleep(.4)
        assert not opened.exists()
        click(window_id("Safe link"),28,44)
        wait_for(opened.exists)
        assert opened.read_text()=="https://example.invalid/"
        close(ident)
        quit_service()
        assert proc.wait(6)==0
        print("NT14 passed explicit link activation in isolated desktop handler",flush=True)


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
        check_bubbles()
