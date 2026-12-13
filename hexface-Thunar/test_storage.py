#!/usr/bin/python3
"""A private UDisks service with temporary directories in place of real devices."""
from pathlib import Path
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import subprocess as sp
import sys
import tempfile
import time
from threading import Thread
from gi.repository import Gio, GLib
from test_services import wait

SERVICE = "org.freedesktop.UDisks2"
ROOT = "/org/freedesktop/UDisks2"
DRIVE = ROOT + "/drives/Fixture"
BLOCK = ROOT + "/block_devices/example"
V = GLib.Variant


class Dav(BaseHTTPRequestHandler):
    def log_message(self,*args):
        pass
    def do_OPTIONS(self):
        self.send_response(200)
        self.send_header("DAV","1,2")
        self.send_header("Allow","OPTIONS, GET, PROPFIND")
        self.end_headers()
    def do_PROPFIND(self):
        if self.server.offline:
            self.close_connection=True
            return
        items=[self.path]
        if self.headers.get("Depth")!="0":
            items.append(self.path.rstrip("/")+"/Summer/")
        xml='<?xml version="1.0"?><D:multistatus xmlns:D="DAV:">'
        for item in items:
            xml+=f"""<D:response><D:href>{item}</D:href><D:propstat>
                <D:prop><D:resourcetype><D:collection/></D:resourcetype>
                <D:getcontentlength>0</D:getcontentlength></D:prop>
                <D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"""
        data=(xml+"</D:multistatus>").encode()
        self.send_response(207)
        self.send_header("Content-Type","application/xml")
        self.send_header("Content-Length",str(len(data)))
        self.end_headers()
        self.wfile.write(data)
def start_dav():
    server=ThreadingHTTPServer(("127.0.0.1",0),Dav)
    server.offline=False
    Thread(target=server.serve_forever,daemon=True).start()
    return server,"dav://127.0.0.1:%d/"%server.server_port


class Disk:
    def __init__(self, folder):
        self.folder = folder
        self.present = False
        self.mounted = False
        self.reject = True
        self.serial = 0
        self.requests = []
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        self.node = Gio.DBusNodeInfo.new_for_xml("""<node>
          <interface name="org.freedesktop.DBus.ObjectManager">
            <method name="GetManagedObjects"><arg type="a{oa{sa{sv}}}" direction="out"/></method>
          </interface>
          <interface name="org.freedesktop.UDisks2.Filesystem">
            <method name="Mount"><arg type="a{sv}"/><arg type="s" direction="out"/></method>
            <method name="Unmount"><arg type="a{sv}"/></method>
          </interface>
          <interface name="org.freedesktop.UDisks2.Drive">
            <method name="Eject"><arg type="a{sv}"/></method>
            <method name="PowerOff"><arg type="a{sv}"/></method>
          </interface>
        </node>""")
        for path, info in zip((ROOT, BLOCK, DRIVE), self.node.interfaces):
            self.bus.register_object(path, info, self.handle, None, None)
        result = self.bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                                    "org.freedesktop.DBus", "RequestName", V("(su)", (SERVICE, 4)),
                                    None, Gio.DBusCallFlags.NONE, 3000, None)
        assert result.unpack() == (1,)
        self.loop = GLib.MainLoop()
        Thread(target=self.loop.run, daemon=True).start()

    def signal(self):
        self.bus.emit_signal(None, BLOCK, "org.freedesktop.DBus.Properties", "PropertiesChanged",
                             V("(sa{sv}as)", (SERVICE+".Filesystem", {}, ["MountPoints"])))

    def insert(self):
        self.serial += 1
        self.present = True
        self.signal()
        self.signal()

    def remove(self):
        self.present = self.mounted = False
        self.signal()

    def handle(self, bus, sender, path, interface, method, params, call):
        if method == "GetManagedObjects":
            mounts = [os.fsencode(self.folder)+b"\0"] if self.mounted else []
            objects = {
                DRIVE: {SERVICE+".Drive": {
                    "Serial": V("s", "fixture"), "TimeMediaDetected": V("t", self.serial),
                    "Removable": V("b", True), "Ejectable": V("b", True),
                    "CanPowerOff": V("b", True), "MediaAvailable": V("b", self.present)}},
                BLOCK: {SERVICE+".Block": {
                    "Device": V("ay", b"/dev/test-only\0"), "Drive": V("o", DRIVE),
                    "IdUsage": V("s", "filesystem"), "IdLabel": V("s", "TestDisk")},
                    SERVICE+".Filesystem": {"MountPoints": V("aay", mounts)}}}
            call.return_value(V("(a{oa{sa{sv}}})", (objects,)))
            return
        self.requests.append(method)
        if method == "Mount":
            if self.reject:
                call.return_dbus_error(SERVICE+".Error.NotAuthorizedDismissed", "Cancelled")
                return
            self.mounted = True
            call.return_value(V("(s)", (str(self.folder),)))
        else:
            self.mounted = False
            if method != "Unmount":
                self.present = False
            call.return_value(None)
        self.signal()


def check(binary, root, children):
    assert root == Path(os.environ["HOME"]) and os.environ["THUNAR_PRIVATE_TEST"] == "1"
    os.environ["DBUS_SYSTEM_BUS_ADDRESS"] = os.environ["DBUS_SESSION_BUS_ADDRESS"]
    display = sp.Popen(["Xvfb", "-displayfd", "1", "-screen", "0", "1100x740x24",
                        "-extension", "GLX", "-nolisten", "tcp"], stdout=sp.PIPE, text=True)
    children.append(display)
    os.environ["DISPLAY"] = ":" + display.stdout.readline().strip()
    folder = root / "mounted"
    folder.mkdir()
    (folder / "inside.txt").write_text("ready")
    software = folder / "autorun"
    software.write_text("inert test file")
    software.chmod(0o700)
    disk = Disk(folder)
    source = root / "source"
    source.mkdir()
    (source / "send.txt").write_text("exact selection")
    (source / "other.txt").write_text("unselected")
    state = root / "status"
    app = sp.Popen([binary, "--duration", "130", "--status-file", state, source])
    children.append(app)

    def controls():
        dialog = json.loads(state.read_text())["dialogs"][0]
        return {w["name"]: w for w in dialog["widgets"]}

    def find(label):
        return next((key for key, w in controls().items()
                     if w["access"]["accessible_name"] == label), None)

    def click(name):
        w = wait(lambda: controls().get(name))
        x, y, width, height = w["bounds"]
        sp.check_call(["xdotool", "mousemove", "--window", xid, str(x+width//2), str(y+height//2),
                       "sleep", ".1", "click", "1"])
        time.sleep(.25)

    wait(lambda: find("send.txt"))
    xid = str(json.loads(state.read_text())["dialogs"][0]["id"])
    sp.check_call(["xdotool", "windowfocus", xid])
    try:
        click("file")
        click(wait(lambda: find("Media settings")))
        click(wait(lambda: find("Off · Open mounted folders")))
        def locked():
            return any("locked" in (w["access"]["accessible_name"] or "").lower()
                       for w in json.loads(state.read_text())["dialogs"][0]["widgets"])
        wait(locked)
        click("file-Dismiss")
        print("Locked Xfconf policy passed", flush=True)
        disk.insert()
        volume = wait(lambda: find("+ TestDisk"))
        assert not disk.requests
        click(volume)
        wait(lambda: "file-Dismiss" in controls() and disk.requests == ["Mount"])
        click("file-Dismiss")
        assert find("send.txt")
        disk.reject = False
        click(volume)
        wait(lambda: find("inside.txt"))
        menu = "device-" + volume.split("-")[1]
        click(menu)
        click(wait(lambda: find("Unmount")))
        wait(lambda: find("+ TestDisk"))
        assert disk.requests == ["Mount", "Mount", "Unmount"]
        print("Duplicate signals, mount denial, retry and unmount passed", flush=True)
        sp.check_call([binary, source])
        wait(lambda: find("send.txt"))
        click(find("send.txt"))
        click(menu)
        click(wait(lambda: find("Copy selection here")))
        wait(lambda: (folder/"send.txt").exists())
        assert (folder/"send.txt").read_text() == "exact selection"
        assert not (folder/"other.txt").exists()
        print("Mount and send selected files passed", flush=True)
        click(menu)
        click(wait(lambda: find("Settings for this device")))
        click(wait(lambda: find("Off · Offer to run software")))
        click(menu)
        click(wait(lambda: find("Settings for this device")))
        wait(lambda: find("On · Offer to run software"))
        click("file-Dismiss")
        for index in range(2):
            disk.remove()
            wait(lambda: volume not in controls())
            disk.mounted = True
            disk.insert()
            wait(lambda: find("Allow once"))
            if index == 0:
                click(find("Decline"))
                wait(lambda: find("send.txt"))
            else:
                disk.remove()
                wait(lambda: find("send.txt") and not find("Allow once"))
        print("Saved device setting, software refusal and unplug during consent passed", flush=True)
        disk.insert()
        wait(lambda: find("+ TestDisk"))
        click(menu)
        click(wait(lambda: find("Unmount all volumes and power off")))
        wait(lambda: "PowerOff" in disk.requests and volume not in controls())
        print("Drive stop passed", flush=True)
        server, url = start_dav()
        sp.check_call(["xdotool", "windowfocus", xid, "key", "ctrl+l"])
        time.sleep(.25)
        sp.check_call(["xdotool", "type", "--delay", "50", url])
        sp.check_call(["xdotool", "key", "Return"])
        wait(lambda: find("Connect with GIO") or find("▸ Summer"))
        if find("Connect with GIO"):
            click(find("Connect with GIO"))
        wait(lambda: find("▸ Summer"))
        server.offline = True
        click(find("Reload"))
        wait(lambda: find("Retry listing"))
        server.offline = False
        click(find("Retry listing"))
        wait(lambda: find("▸ Summer"))
        click("file-Dismiss")
        sp.run(["gio", "mount", "-u", url], timeout=10, check=True)
        server.shutdown()
        print("Loopback WebDAV connection, disconnect and retry passed", flush=True)
        sp.check_call([binary, "--quit"])
        assert app.wait(timeout=12) == 0
        # A daemon doing mount-only work must remain windowless.
        software.unlink()
        sp.check_call(["xfconf-query", "-c", "hexface-thunar", "-p", "/media/default/mount",
                       "-n", "-t", "bool", "-s", "true"])
        background = root / "background"
        daemon = sp.Popen([binary, "--daemon", "--status-file", background])
        children.append(daemon)
        time.sleep(1.5)
        before = len(disk.requests)
        disk.insert()
        wait(lambda: disk.mounted)
        time.sleep(.6)
        assert disk.requests[before:] == ["Mount"] and not background.exists()
        sp.check_call([binary, "--quit"])
        assert daemon.wait(timeout=12) == 0
        print("Mount-only daemon stayed windowless", flush=True)
    except Exception:
        print("Calls", disk.requests, "controls", [(n, w["access"]["accessible_name"])
              for n,w in controls().items()], flush=True)
        raise

if __name__=="__main__":
    if len(sys.argv)==2:
        with tempfile.TemporaryDirectory() as tmp:
            system = Path(tmp) / "system/xfce4/xfconf/xfce-perchannel-xml"
            system.mkdir(parents=True)
            (system/"hexface-thunar.xml").write_text("""<channel name="hexface-thunar" version="1.0">
              <property name="media" type="empty"><property name="default" type="empty">
              <property name="browse" type="bool" value="false" unlocked="no-such-user-73"/>
              </property></property></channel>""")
            env=dict(os.environ, XDG_CONFIG_DIRS=tmp+"/system",HOME=tmp,XDG_RUNTIME_DIR=tmp,XDG_CONFIG_HOME=tmp+"/config",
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
