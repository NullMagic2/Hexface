#!/usr/bin/python3
"""M08 live checks. Only operate inside disposable XDG, X11 and Wayland sessions."""
import json
import os
from pathlib import Path
import secrets
import select
import subprocess as sp
import sys
import tempfile
import time
from contextlib import ExitStack
from gi.repository import Gio, GLib

sys.dont_write_bytecode = True
import test_service as f

home = Path.home()
status = home/"notifications.json"
f.Gio, f.GLib = Gio, GLib


def read(path=status):
    try:
        return json.loads(path.read_text())
    except (OSError, ValueError):
        return {}


def gauge(percent, replace=0, timeout=-1):
    return f.notify(summary="Brightness", replace=replace, timeout=timeout, icon="missing-icon",
                    hints={"value": GLib.Variant("i", percent), "transient": GLib.Variant("b", True)})


def shown():
    return (read().get("gauge") or {}).get("value")


def native():
    assert "DISPLAY" not in os.environ
    with f.child([f.EXE, "--status-file", status]) as daemon:
        f.wait_for(f.both)
        f.wait_for(lambda: read().get("backend") == "wayland")
        f.events = []
        f.bus.signal_subscribe(None, f.PUBLIC, None, f.PUBLIC_PATH, None, Gio.DBusSignalFlags.NONE,
            lambda conn, sender, path, iface, member, params: f.events.append((member, params.unpack())))
        kept = f.notify(actions=["open", "Open"], hints={"urgency": GLib.Variant("y", 2)})
        time.sleep(.5)
        assert read()["surface"] is None and read()["commits"] == 0
        assert [row[6] for row in f.rows()] == ["M01 notice"]
        f.invoke(f.rows()[0][0], "open")
        f.expect_signal(kept, 2)
        assert ("ActionInvoked", (kept, "open")) in f.events
        ident = gauge(0)
        for percent in (0, 50, 100):
            commits = read().get("commits", 0)
            assert gauge(percent, ident) == ident
            f.wait_for(lambda: shown() == percent and read()["surface"] and read()["commits"] > commits - (percent == 0))
        f.expect_signal(ident, 1)
        f.wait_for(lambda: read()["surface"] is None and shown() is None)
        ident = gauge(30, timeout=5000)
        f.wait_for(lambda: read()["surface"])
        f.close(ident)
        f.wait_for(lambda: read()["surface"] is None)
        gauge(30, timeout=5000)
        f.wait_for(lambda: read()["surface"])
        f.call("Quit", path=f.PRIVATE_PATH, dest=f.PRIVATE, interface=f.PRIVATE)
        f.wait_for(lambda: not f.owns(f.PUBLIC) and not f.owns(f.PRIVATE))
        assert daemon.wait(6) == 0
    print("NT45/NT48 passed the list without surfaces, actions, gauge and shutdown", flush=True)


def provider(stack,display):
    env=dict(os.environ,DISPLAY=display)
    win=stack.enter_context(f.child(["xmessage","-title","Focus fixture","Own focus"],env=env))
    def search():
        return sp.run(["xdotool","search","--name","Focus fixture"],env=env,capture_output=True,text=True).stdout.strip()
    f.wait_for(search)
    xid=search()
    sp.run(["xdotool","windowfocus",xid],env=env,check=True)
    owner=stack.enter_context(f.child([f.EXE,"--display",display],env=env))
    f.wait_for(f.both)
    return owner,xid


def xwayland(stack):
    auth=home/"xauth"
    auth.touch(mode=0o600)
    secret=secrets.token_hex(16)
    def allow(name):
        sp.run(["xauth","-f",auth,"add",name,".",secret],check=True)
    allow(":0")
    server=stack.enter_context(f.child(["Xwayland","-displayfd","1","-auth",auth,"-nolisten","tcp","-geometry","800x600"],stdout=sp.PIPE,text=True))
    assert select.select([server.stdout],[],[],10)[0]
    display=":"+str(int(server.stdout.readline()))
    allow(display)
    os.environ.update(DISPLAY=display,XAUTHORITY=str(auth))


def accessible():
    address=f.call("GetAddress",dest="org.a11y.Bus",path="/org/a11y/bus",interface="org.a11y.Bus").unpack()[0]
    bus=Gio.DBusConnection.new_for_address_sync(address,Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT|Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,None,None)
    root="/org/a11y/atspi/accessible/root"
    acc="org.a11y.atspi.Accessible"
    def query(ref,method,args=None,interface=acc):
        return bus.call_sync(*ref,interface,method,args,None,Gio.DBusCallFlags.NONE,3000).unpack()[0]
    def apps():
        return query(("org.a11y.atspi.Registry",root),"GetChildren")
    announced=[]
    bus.signal_subscribe(None,"org.a11y.atspi.Event.Object","Announcement",None,None,
        Gio.DBusSignalFlags.NONE,lambda *args: announced.append(args[5].unpack()[3]))
    def received():
        GLib.MainContext.default().iteration(False)
        return announced
    def check():
        f.notify(app="Mail",summary="Private subject",body="Private details",actions=["read","Private reply"])
        f.wait_for(lambda: apps())
        app=next(item for item in apps() if query(item,"GetRole")==75)
        f.wait_for(lambda:query(app,"GetChildren"))
        ref=query(app,"GetChildren")[0]
        assert query(ref,"GetRole")==101
        props=query(ref,"GetAll",GLib.Variant("(s)",(acc,)),"org.freedesktop.DBus.Properties")
        choices=query(ref,"GetActions",None,"org.a11y.atspi.Action")
        assert props["Name"]=="Private subject" and choices[0][0]=="Private reply",(props,choices)
        f.wait_for(received)
        assert announced==["Private subject Private details"],announced
        assert choices[-1][0]=="Dismiss"
        assert query(ref,"DoAction",GLib.Variant("(i)",(len(choices)-1,)),"org.a11y.atspi.Action")
        f.wait_for(lambda:not query(app,"GetChildren"))
        print("NT44 external AT-SPI registry, role, name, actions and dismissal passed",flush=True)
    return check


def x11(nested):
    with ExitStack() as stack:
        if nested:
            xwayland(stack)
        bridge=accessible() if not nested else None
        daemon,xid=provider(stack,os.environ["DISPLAY"])
        gauge(50, timeout=1500)
        f.wait_for(f.windows)
        assert sp.check_output(["xdotool","getwindowfocus"],text=True).strip()==xid
        f.wait_for(lambda: not f.windows())
        assert sp.check_output(["xdotool","getwindowfocus"],text=True).strip()==xid
        print("NT47","XWayland" if nested else "X11","gauge without taking the focus passed",flush=True)
        if bridge:
            bridge()
        f.quit_service()
        assert daemon.wait(6)==0


def main():
    if len(sys.argv)==2:
        with tempfile.TemporaryDirectory(prefix="hexface-platform-") as tmp:
            env=dict(HOME=tmp,PATH=os.environ["PATH"],LC_ALL="C.UTF-8",XDG_RUNTIME_DIR=tmp,
                     XDG_DATA_HOME=tmp+"/data",XDG_CONFIG_HOME=tmp+"/config",XDG_CACHE_HOME=tmp+"/cache",
                     XDG_CURRENT_DESKTOP="Hexface:XFCE",LP_NUM_THREADS="2")
            sp.run(["xvfb-run","-a","-s","-screen 0 1280x800x24 -nolisten tcp","dbus-run-session",
                    "--",sys.executable,__file__,f.EXE,"--private",tmp],env=env,timeout=85,check=True)
        return
    f.bus=Gio.bus_get_sync(Gio.BusType.SESSION)
    if sys.argv[2]=="--private":
        assert sys.argv[3]==os.environ["HOME"]==os.environ["XDG_RUNTIME_DIR"] and "WAYLAND_DISPLAY" not in os.environ
        x11(False)
        return
    assert home.name.startswith("hextk-private-wayland-") and "DISPLAY" not in os.environ and os.environ["HEXTK_WAYLAND_PRIVATE"]=="1"
    executable=next(Path("/usr/lib").glob("*/xfce4/xfconf/xfconfd"))
    with f.child([executable]):
        f.wait_for(lambda:f.owns("org.xfce.Xfconf"))
        if sys.argv[2]=="--xwayland":
            x11(True)
        else:
            assert sys.argv[2]=="--wayland"
            native()


if __name__=="__main__":
    main()
