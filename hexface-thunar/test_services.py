#!/usr/bin/python3
"""Exercise the primary instance, compatibility interfaces and restore in a private session."""
from pathlib import Path
import json
import os
import subprocess as sp
import sys
import tempfile
import time


def wait(condition):
    end = time.monotonic() + 12
    while time.monotonic() < end:
        try:
            if result := condition():
                return result
        except (FileNotFoundError, ValueError, IndexError, KeyError):
            pass
        time.sleep(.08)
    raise AssertionError("Timed out waiting for the private file manager")


class SessionFixture:
    """Only serve the session protocol on the disposable test bus."""
    path = "/org/xfce/SessionClients/test"
    interface = "org.xfce.Session.Client"

    def __init__(self):
        from gi.repository import Gio, GLib
        from threading import Thread
        self.loop = GLib.MainLoop()
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        self.responses = []
        self.properties = {}
        self.tray = None
        xml = """<node>
          <interface name="org.xfce.Session.Manager">
            <method name="RegisterClient"><arg type="s"/><arg type="s"/><arg type="o" direction="out"/></method>
          </interface>
          <interface name="org.xfce.Session.Client">
            <method name="SetSmProperties"><arg type="a{sv}"/></method>
            <method name="EndSessionResponse"><arg type="b"/><arg type="s"/></method>
          </interface>
          <interface name="org.kde.StatusNotifierWatcher">
            <method name="RegisterStatusNotifierItem"><arg type="s"/></method>
          </interface>
        </node>"""
        self.node = Gio.DBusNodeInfo.new_for_xml(xml)
        for path, info in zip(("/org/xfce/SessionManager", self.path, "/StatusNotifierWatcher"),
                              self.node.interfaces):
            self.bus.register_object(path, info, self.handle, None, None)
        for name in ("org.xfce.SessionManager", "org.kde.StatusNotifierWatcher"):
            result = self.bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                                        "org.freedesktop.DBus", "RequestName",
                                        GLib.Variant("(su)", (name, 4)), None,
                                        Gio.DBusCallFlags.NONE, 3000, None)
            assert result.unpack() == (1,)
        Thread(target=self.loop.run, daemon=True).start()

    def handle(self, bus, sender, path, interface, method, params, call):
        from gi.repository import GLib
        if method == "RegisterClient":
            self.client = sender
            self.app, self.identifier = params.unpack()
            call.return_value(GLib.Variant("(o)", (self.path,)))
            return
        if method == "SetSmProperties":
            self.properties, = params.unpack()
        elif method == "EndSessionResponse":
            self.responses.append(params.unpack())
        elif method == "RegisterStatusNotifierItem":
            self.tray, = params.unpack()
        call.return_value(None)

    def signal(self, name):
        from gi.repository import GLib
        self.bus.emit_signal(self.client, self.path, self.interface, name,
                             None if name == "Stop" else GLib.Variant("(u)", (1,)))


def check(binary, root, children):
    assert root == Path(os.environ["HOME"]) and os.environ["THUNAR_PRIVATE_TEST"] == "1"
    display = sp.Popen(["Xvfb", "-displayfd", "1", "-screen", "0", "1100x740x24",
                        "-extension", "GLX", "-nolisten", "tcp"], stdout=sp.PIPE, text=True)
    children.append(display)
    os.environ["DISPLAY"] = ":" + display.stdout.readline().strip()
    one, two = root / "one", root / "two"
    one.mkdir()
    two.mkdir()
    a, b, c = one / "a file.txt", one / "b.txt", two / "c.txt"
    for p in (a, b, c):
        p.write_text(p.name)
    state = root / "status"
    session = root / "config/hexface/thunar/session.json"
    def dialogs():
        return json.loads(state.read_text())["dialogs"]

    def controls(i=0):
        return {w["name"]: w for w in dialogs()[i]["widgets"]}

    def click(name, i=0, button="1"):
        w = wait(lambda: controls(i).get(name))
        x, y, width, height = w["bounds"]
        xid = str(dialogs()[i]["id"])
        sp.check_call(["xdotool", "windowraise", xid, "windowfocus", xid, "mousemove", "--window",
                       xid, str(x+width//2), str(y+height//2), "sleep", ".1", "click", button])
        time.sleep(.28)

    def call(interface, name, *args, reject=False):
        manager = interface == "org.freedesktop.FileManager1"
        path = "/org/freedesktop/FileManager1" if manager else "/org/xfce/FileManager"
        reply = sp.run(["gdbus", "call", "--session", "--dest", interface if manager else "org.xfce.FileManager",
                        "--object-path", path, "--method", interface+"."+name, *args],
                       capture_output=True, text=True, timeout=8)
        assert (reply.returncode != 0) == reject, (name,reply)
        return reply.stdout.strip()

    def snapshot():
        sp.check_call([binary, "--save-session"],timeout=8)
        return json.loads(session.read_text())["windows"]

    fixture = SessionFixture()
    app = sp.Popen([binary, "--file-manager", "--sm-client-id=test-client", "--duration", "110", "--status-file", state, "."], cwd=one)
    children.append(app)
    wait(lambda: "thunar-7" in controls())
    assert wait(lambda: fixture.properties)["RestartCommand"] == [binary, "--restore", "--file-manager"]
    assert (fixture.app, fixture.identifier) == ("org.hexface.Thunar", "test-client")
    assert wait(lambda: fixture.tray) == "/StatusNotifierItem"
    extra = sp.run([binary, "--wrong", ".", "missing"], cwd=two, capture_output=True,timeout=8)
    assert extra.returncode == 0 and b"missing" in extra.stderr and b"wrong" in extra.stderr
    wait(lambda: "tab-1" in controls())
    sp.check_call(["xdotool","windowmove",str(dialogs()[0]["id"]),"17","23"])
    click("split")
    wait(lambda: "pane-1" in controls())
    x,y,w,h=controls()["sidebar-divider"]["bounds"]
    xid=str(dialogs()[0]["id"])
    sp.check_call(["xdotool","mousemove","--window",xid,str(x+2),str(y+50),
                   "mousedown","1","sleep",".15","mousemove_relative","--","36","0","sleep",".2","mouseup","1"])
    wait(lambda: controls()["sidebar-divider"]["bounds"][0] > x+20)
    first = snapshot()[0]
    assert first["sidebar_width"] > x+20
    assert first["origin"]==[17,23],first["origin"]
    assert first["active"] == 1 and len(first["tabs"][1]["panes"]) == 2
    assert first["tabs"][1]["panes"][0]["uri"] == two.as_uri()
    print("Two caller working directories and split snapshot passed", flush=True)
    xid=str(dialogs()[0]["id"])
    sp.check_call(["xdotool","windowfocus",xid,"key","F6"])
    wait(lambda: "›" in controls()["file"]["access"]["accessible_name"])
    sp.check_call(["xdotool","key","Return"])
    wait(lambda: "file-Preferences" in controls())
    click("file-Preferences")
    normal_width=38
    click("file-Compact")
    wait(lambda: "file" in controls() and controls()["thunar-0"]["bounds"][2] < normal_width)
    assert sp.check_output(["xfconf-query","-c","hexface-thunar","-p","/compact-toolbar"],text=True).strip()=="true"
    print("Keyboard traversal and shared toolbar preference passed",flush=True)
    fdo = "org.freedesktop.FileManager1"
    xf = "org.xfce.FileManager"
    tr = "org.xfce.Trash"
    for method, paths in [("ShowFolders",[one,two]),("ShowItems",[a,b,c]),("ShowItemProperties",[a,c])]:
        assert call(fdo,method,str([p.as_uri() for p in paths]),"") == "()"
    wait(lambda: len(dialogs()) == 4)
    assert len(snapshot()[2]["tabs"]) == 2
    assert controls(1)["thunar-0"]["bounds"][2] < normal_width
    wait(lambda: "file-Apply" in controls(3))
    call(fdo,"ShowItems","['https://example.invalid/']","",reject=True)
    call(fdo, "ShowItems", str([(one / "missing").as_uri()]), "", reject=True)
    call(xf,"DisplayFolderAndSelect",one.as_uri(),"../outside","","",reject=True)
    print("FileManager1 and malformed requests passed",flush=True)
    assert call(xf,"CopyInto",str(one),str([a.name]),str(two),"","")=="()"
    wait(lambda: (two/a.name).exists())
    assert call(tr,"QueryTrash")=="(false,)"
    monitor=sp.Popen(["dbus-monitor","--session","type='signal',interface='org.xfce.Trash',member='TrashChanged'"],
                     stdout=sp.PIPE,text=True)
    children.append(monitor)
    time.sleep(.2)
    assert call(tr,"MoveToTrash",str([(two/a.name).as_uri()]),"","")=="()"
    wait(lambda:not (two/a.name).exists())
    assert call(tr,"QueryTrash")=="(true,)"
    time.sleep(1.1)
    monitor.terminate()
    assert "TrashChanged" in monitor.communicate(timeout=3)[0]
    icon=sp.check_output(["gdbus","call","--session","--dest","org.hexface.Thunar",
        "--object-path","/StatusNotifierItem","--method","org.freedesktop.DBus.Properties.Get",
        "org.kde.StatusNotifierItem","IconName"],text=True)
    assert "user-trash-full" in icon,icon
    print("Compatibility jobs, panel indicator and Trash notifications passed",flush=True)
    assert call("org.xfce.Thunar","BulkRename",str(one),str([a.name,b.name]),"false","","")=="()"
    wait(lambda: "file-Commit(false)" in controls(-1))
    assert a.exists() and b.exists()
    click("file-Order(0, true)",-1)
    click("file-Commit(false)",-1)
    wait(lambda:(one/"File-001.txt").exists())
    assert (one/"File-001.txt").read_text()==b.name
    print("Native bulk preview, reordering and commit passed",flush=True)
    # A literal argument recorder and a non-existent Send To handler.
    custom=root/"config/Thunar"
    custom.mkdir(parents=True,exist_ok=True)
    record=root/"record.py"
    record.write_text("from pathlib import Path\nimport json,sys\nPath(sys.argv[1]).write_text(json.dumps(sys.argv[2:]))\n")
    (custom/"uca.xml").write_text(f"""<actions><action><name>Record arguments</name>
        <command>/usr/bin/python3 {record} {root}/args %F</command>
        <patterns>*.txt</patterns><text-files/></action></actions>""")
    send=root/"data/Thunar/sendto"
    send.mkdir(parents=True)
    (send/"absent.desktop").write_text("[Desktop Entry]\nName=Missing test handler\nType=Application\nExec=/no/such/handler %F\n")
    quoted=one/"a 'quote' & space.txt"
    quoted.write_text("Hello")
    call(fdo,"ShowFolders",str([one.as_uri()]),"")
    wait(lambda: len(dialogs())>=8 and "thunar-7" in controls(-1))
    def entry(label):
        return next((name for name,w in controls(-1).items() if w["access"]["accessible_name"]==label),None)
    click(wait(lambda:entry(quoted.name)), -1, "3")
    click(wait(lambda:entry("Record arguments")),-1)
    assert wait(lambda:json.loads((root/"args").read_text()))==[str(quoted)]
    print("Right-click UCA literal arguments passed",flush=True)
    import struct,zlib
    def chunk(kind,data):
        return struct.pack(">I",len(data))+kind+data+struct.pack(">I",zlib.crc32(kind+data))
    image=one/"image.png"
    image.write_bytes(b"\x89PNG\r\n\x1a\n"+chunk(b"IHDR",struct.pack(">IIBBBBB",1,1,8,6,0,0,0))+
                      chunk(b"IDAT",zlib.compress(b"\0\xff\x33\x22\xff"))+chunk(b"IEND",b""))
    click(wait(lambda:entry("image.png")),-1,"3")
    wait(lambda:"file-Wallpaper(0)" in controls(-1))
    assert not entry("Send to Missing test handler")
    output=controls(-1)["file-Wallpaper(0)"]["access"]["accessible_name"].split(" on ")[1].split(" ·")[0]
    click("file-Wallpaper(0)",-1)
    wait(lambda:entry("image.png"))
    key=f"/backdrop/screen0/monitor{output}/workspace0/last-image"
    actual=sp.check_output(["xfconf-query","-c","xfce4-desktop","-p",key],text=True)
    assert actual.strip()==str(image),actual
    print("Output wallpaper and missing Send To handler passed",flush=True)
    session.unlink()
    for index, name in enumerate(("QueryEndSession", "EndSession"), 1):
        fixture.signal(name)
        wait(lambda: len(fixture.responses) == index)
        assert fixture.responses[-1] == (True, "")
        assert len(json.loads(session.read_text())["windows"]) == 8
    fixture.signal("Stop")
    print("Private session registration, save and shutdown passed", flush=True)
    assert app.wait(timeout=9)==0
    saved=json.loads(session.read_text())
    saved["windows"][0].update(origin=[6600,-2300],size=[4096,2160])
    session.write_text(json.dumps(saved))
    two.rename(root/"offline")
    restored=root/"restored"
    instance=sp.Popen([binary,"--restore","--duration","40","--status-file",restored],
                      env=dict(os.environ, LC_ALL="ar_EG.UTF-8"))
    children.append(instance)
    wait(lambda:len(json.loads(restored.read_text())["dialogs"])>=2)
    wait(lambda:len(snapshot())>=2)
    assert len(snapshot()[0]["tabs"][1]["panes"])==2
    wait(lambda: not any(w["name"]=="window" for w in json.loads(restored.read_text())["dialogs"][0]["widgets"]))
    def rtl():
        widgets = json.loads(restored.read_text())["dialogs"][0]["widgets"]
        return {w["name"]: w for w in widgets}
    wait(lambda: rtl()["file"]["access"]["accessible_name"] == "ملف")
    assert rtl()["file"]["bounds"][0] > rtl()["tab-new"]["bounds"][0]
    window=snapshot()[0]
    assert window["sidebar_width"]==first["sidebar_width"]
    assert window["size"][0]<=1100 and window["size"][1]<=740,window["size"]
    assert window["origin"]==[0,0],window["origin"]
    print("Missing output, sidebar width and mirrored Arabic toolbar after restart passed", flush=True)
    sp.check_call([binary,"--quit"])
    assert instance.wait(timeout=10)==0
    print("Restore after removal of a saved location passed",flush=True)


if __name__=="__main__":
    if len(sys.argv)==2:
        with tempfile.TemporaryDirectory() as tmp:
            env=dict(os.environ,HOME=tmp,XDG_RUNTIME_DIR=tmp,XDG_CONFIG_HOME=tmp+"/config",
                     XDG_DATA_HOME=tmp+"/data", XDG_CACHE_HOME=tmp+"/cache",XDG_SESSION_TYPE="x11",
                     DBUS_SYSTEM_BUS_ADDRESS="unix:path=/nonexistent-test-bus",THUNAR_PRIVATE_TEST="1")
            for key in ["WAYLAND_DISPLAY","DBUS_SESSION_BUS_ADDRESS","XDG_ACTIVATION_TOKEN","DESKTOP_STARTUP_ID"]:
                env.pop(key,None)
            sp.run(["dbus-run-session","--","/usr/bin/python3","-B",__file__,
                    str(Path(sys.argv[1]).resolve()/"hexface-thunar"),tmp],env=env,check=True)
    else:
        children=[]
        try:
            check(sys.argv[1],Path(sys.argv[2]),children)
        finally:
            for child in reversed(children):
                if child.poll() is None:
                    child.terminate()
                    child.wait(timeout=5)
