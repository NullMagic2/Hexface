#!/usr/bin/python3
"""A private UDisks service with temporary directories in place of real devices."""
from pathlib import Path
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import hashlib
from urllib.parse import quote, unquote, urlsplit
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
    """Small in-memory share. No request maps to a host filesystem path."""
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        self.server.log.append(fmt % args)

    def key(self):
        return unquote(urlsplit(self.path).path.rstrip("/"))

    def reply(self, status, body=b"", **headers):
        self.send_response(status)
        for k, v in headers.items():
            self.send_header(k, v)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if self.command != "HEAD" and body:
            self.wfile.write(body)

    def do_OPTIONS(self):
        self.reply(200, DAV="1,2", Allow="OPTIONS, HEAD, GET, PROPFIND, MKCOL, MOVE, DELETE, PUT")

    def read_request(self):
        if self.headers.get("Transfer-Encoding") != "chunked":
            return self.rfile.read(int(self.headers.get("Content-Length", 0)))
        body = bytearray()
        while True:
            length = int(self.rfile.readline().strip(), 16)
            body.extend(self.rfile.read(length))
            self.rfile.readline()
            if not length:
                return bytes(body)

    def do_PROPFIND(self):
        self.read_request()
        if self.server.offline:
            self.close_connection = True
            return
        key = self.key()
        if key not in self.server.items:
            return self.reply(404)
        items = [key]
        if self.headers.get("Depth") != "0":
            items.extend(k for k in self.server.items if k and k.rsplit("/", 1)[0] == key)
        xml = '<?xml version="1.0"?><D:multistatus xmlns:D="DAV:">'
        for item in items:
            content = self.server.items[item]
            href = quote(item) + ("/" if content is None else "")
            kind = "<D:collection/>" if content is None else ""
            xml += f"""<D:response><D:href>{href}</D:href><D:propstat>
                <D:prop><D:resourcetype>{kind}</D:resourcetype>
                <D:getetag>{self.etag(item)}</D:getetag>
                <D:getcontentlength>{len(content or b'')}</D:getcontentlength></D:prop>
                <D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"""
        self.reply(207, (xml+"</D:multistatus>").encode(), **{"Content-Type": "application/xml"})

    def etag(self, key):
        return '"' + hashlib.sha256(self.server.items[key] or b"").hexdigest() + '"'

    def do_GET(self):
        key = self.key()
        if key not in self.server.items:
            return self.reply(404)
        self.reply(200, self.server.items[key] or b"", ETag=self.etag(key))

    do_HEAD = do_GET

    def do_PUT(self):
        data = self.read_request()
        key = self.key()
        if key == "/denied":
            return self.reply(403)
        exists = key in self.server.items
        if exists and self.headers.get("If-None-Match") == "*":
            return self.reply(412)
        if self.headers.get("If-Match") and (not exists or self.headers["If-Match"] != self.etag(key)):
            return self.reply(412)
        self.server.items[key] = data
        self.reply(204 if exists else 201, ETag=self.etag(key))

    def do_MKCOL(self):
        if self.key() in self.server.items:
            return self.reply(405)
        self.server.items[self.key()] = None
        self.reply(201)

    def do_MOVE(self):
        target = unquote(urlsplit(self.headers["Destination"]).path.rstrip("/"))
        if self.key() not in self.server.items:
            return self.reply(404)
        if target in self.server.items and self.headers.get("Overwrite") == "F":
            return self.reply(412)
        self.server.items[target] = self.server.items.pop(self.key())
        self.reply(201)

    def do_DELETE(self):
        if self.key() not in self.server.items:
            return self.reply(404)
        del self.server.items[self.key()]
        self.reply(204)


def start_dav():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Dav)
    server.offline = False
    server.log = []
    server.items = {"": None, "/Summer": None, "/Summer/preserve.txt": b"keep", "/old.txt": b"old"}
    Thread(target=server.serve_forever, daemon=True).start()
    return server, "dav://127.0.0.1:%d/" % server.server_port


def check_writes(server, source, xid, controls, find, click):
    def choose(label):
        click(wait(lambda: find(label)))

    def enter(text):
        wait(lambda: "editor" in controls())
        sp.check_call(["xdotool", "windowfocus", xid, "type", "--delay", "36", text])
        sp.check_call(["xdotool", "key", "Return"])

    def notice(part):
        wait(lambda: part in (controls().get("network-status", {}).get("label") or ""))

    try:
        choose("New folder")
        enter("Blue sky")
        wait(lambda: find("▸ Blue sky"))
        assert server.items["/Blue sky"] is None
        choose("New file")
        enter("notes.txt")
        wait(lambda: find("notes.txt"))
        assert server.items["/notes.txt"] == b""
        choose("notes.txt")
        choose("Rename…")
        enter("moved.txt")
        wait(lambda: find("moved.txt"))
        assert "/notes.txt" not in server.items
        choose("Upload selected")
        choose("Upload")
        wait(lambda: find("send.txt"))
        assert server.items["/send.txt"] == (source/"send.txt").read_bytes()
        choose("Upload selected")
        choose("Upload")
        notice("Already exists")
        choose("old.txt")
        choose("Replace with selected file…")
        choose("Back to folder")
        assert server.items["/old.txt"] == b"old"
        choose("old.txt")
        choose("Replace with selected file…")
        wait(lambda: find("Replace permanently"))
        server.items["/old.txt"] = b"new"
        choose("Replace permanently")
        notice("changed")
        assert server.items["/old.txt"] == b"new"
        choose("old.txt")
        choose("Replace with selected file…")
        choose("Replace permanently")
        notice("Remote file replaced")
        assert server.items["/old.txt"] == (source/"send.txt").read_bytes()
        choose("old.txt")
        choose("Download…")
        enter("returned.txt")
        notice("Downloaded")
        assert (source/"returned.txt").read_bytes() == server.items["/old.txt"]
        choose("old.txt")
        choose("Download…")
        enter("other.txt")
        notice("already exists")
        assert (source/"other.txt").read_text() == "unselected"
        choose("moved.txt")
        choose("Delete…")
        choose("Back to folder")
        assert "/moved.txt" in server.items
        choose("moved.txt")
        choose("Delete…")
        choose("Delete permanently")
        notice("Deleted")
        assert "/moved.txt" not in server.items
        choose("Actions · Summer")
        choose("Delete…")
        choose("Delete permanently")
        notice("Only empty")
        assert server.items["/Summer/preserve.txt"] == b"keep"
        choose("Actions · Blue sky")
        choose("Delete…")
        choose("Delete permanently")
        notice("Deleted")
        assert "/Blue sky" not in server.items
        choose("New file")
        enter("denied")
        notice("failed")
        assert "/denied" not in server.items
        print("WebDAV create, rename, binary upload and download, stale and confirmed replacement, collision, denial and delete passed", flush=True)
    except Exception:
        print("DAV", server.log[-18:], server.items, flush=True)
        raise


class Disk:
    def __init__(self, folder):
        self.folder = folder
        self.present = False
        self.mounted = False
        self.challenge = None
        self.authorization = []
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
        interactive = bool(call.get_message().get_flags() &
                           Gio.DBusMessageFlags.ALLOW_INTERACTIVE_AUTHORIZATION)
        self.authorization.append((interactive, params.unpack()[0]))
        if method == "Mount":
            if self.reject:
                if interactive:
                    # Keep the call pending until the simulated user responds.
                    self.challenge = call
                else:
                    call.return_dbus_error(SERVICE+".Error.NotAuthorizedCanObtain", "Authorization required")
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
    (source / "send.txt").write_bytes(b"exact selection\0\xff")
    (source / "other.txt").write_text("unselected")
    state = root / "status"
    app = sp.Popen([binary, "--duration", "130", "--status-file", state, source])
    children.append(app)

    def controls():
        dialog = json.loads(state.read_text())["dialogs"][0]
        return {w["name"]: w for w in dialog["controls"]}

    def find(label):
        return next((key for key, w in controls().items()
                     if w["label"] == label), None)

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
        wait(lambda: find("On · Mount automatically"))
        assert find("Off · Offer to run software")
        click(wait(lambda: find("Off · Open mounted folders")))
        def locked():
            return any("locked" in (w["label"] or "").lower()
                       for w in json.loads(state.read_text())["dialogs"][0]["controls"])
        wait(locked)
        click("file-Dismiss")
        print("Locked Xfconf policy passed", flush=True)
        disk.insert()
        volume = wait(lambda: find("TestDisk"))
        wait(lambda: disk.authorization)
        quiet = (False, {"auth.no_user_interaction": True})
        assert disk.authorization == [quiet] and not disk.mounted
        assert find("send.txt") and not find("inside.txt")
        click(volume)
        challenge = wait(lambda: disk.challenge)
        assert disk.authorization == [quiet, (True, {})]
        wait(lambda:any(w["label"] == "Mounting TestDisk…"
                        for w in json.loads(state.read_text())["dialogs"][0]["controls"]))
        wait(lambda: "file-Dismiss" in controls())
        assert not disk.mounted and not find("inside.txt")
        challenge.return_dbus_error(SERVICE+".Error.NotAuthorizedDismissed", "Cancelled")
        disk.challenge = None
        wait(lambda: any(w["label"] == "Mount cancelled during authorization."
                         for w in json.loads(state.read_text())["dialogs"][0]["controls"]))
        click("file-Dismiss")
        assert find("send.txt") and not disk.mounted
        disk.reject = False
        click(volume)
        wait(lambda: find("inside.txt"))
        menu = "device-" + volume.split("-")[1]
        click(menu)
        click(wait(lambda: find("Unmount")))
        wait(lambda: find("TestDisk") and not disk.mounted)
        assert disk.requests == ["Mount", "Mount", "Mount", "Unmount"]
        assert disk.authorization == [quiet] + [(True, {})] * 3
        print("Silent mount, interactive authorization, cancellation, retry and unmount passed", flush=True)
        sp.check_call([binary, source])
        wait(lambda: find("send.txt"))
        click(find("send.txt"))
        click(menu)
        click(wait(lambda: find("Copy selection here")))
        wait(lambda: (folder/"send.txt").exists())
        assert (folder/"send.txt").read_bytes() == b"exact selection\0\xff"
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
        software.unlink()
        disk.insert()
        wait(lambda: disk.mounted and find("TestDisk"))
        assert find("send.txt") and not find("inside.txt")
        click(menu)
        click(wait(lambda: find("Unmount all volumes and power off")))
        wait(lambda: "PowerOff" in disk.requests and volume not in controls())
        print("Drive stop passed", flush=True)
        disk.insert()
        wait(lambda: disk.mounted and find("TestDisk"))
        # Unplug after a drag but before confirmation. The directory which
        # stood in for the mount remains writable and must not receive data.
        def center(name):
            x, y, width, height = controls()[name]["bounds"]
            return ["mousemove","--window",xid,str(x+width//2),str(y+height//2)]
        sp.check_call(["xdotool", *center(find("other.txt")), "mousedown", "1", "sleep", ".15",
                       *center(volume), "sleep", ".2", "mouseup", "1"])
        wait(lambda: "file-Drop(Copy)" in controls())
        disk.remove()
        wait(lambda: find("other.txt") and "file-Drop(Copy)" not in controls())
        assert not (folder/"other.txt").exists()
        print("Device removal cancelled a pending drop", flush=True)
        disk.insert()
        wait(lambda: disk.mounted and find("TestDisk"))
        click("eject-" + volume.split("-")[1])
        wait(lambda:"Eject" in disk.requests and volume not in controls())
        assert disk.requests[-2:] == ["Unmount","Eject"]
        print("Inline eject of the selected drive passed",flush=True)
        sp.check_call(["xdotool", "windowfocus", xid, "key", "ctrl+t"])
        wait(lambda: "tab-2" in controls())
        wait(lambda: find("send.txt"))
        server, url = start_dav()
        sp.check_call(["xdotool", "windowfocus", xid, "key", "ctrl+l"])
        time.sleep(.25)
        sp.check_call(["xdotool", "type", "--delay", "50", url])
        sp.check_call(["xdotool", "key", "Return"])
        wait(lambda: find("Connect with GIO") or find("Summer"))
        if find("Connect with GIO"):
            click(find("Connect with GIO"))
        wait(lambda: find("Summer") and "location" in controls())
        click("view")
        click("view-breadcrumbs")
        wait(lambda: find("Summer") and "network-crumb-0" in controls())
        click(find("Summer"))
        wait(lambda: find("preserve.txt") and "network-crumb-1" in controls())
        click("network-crumb-0")
        wait(lambda: find("Summer"))
        click("thunar-0")
        wait(lambda: find("preserve.txt"))
        click("thunar-1")
        wait(lambda: find("Summer"))
        server.offline = True
        sp.check_call(["xdotool", "windowfocus", xid, "key", "F5"])
        wait(lambda: find("Retry listing"))
        click("tab-1")
        wait(lambda: find("send.txt") and not find("Retry listing"))
        sp.check_call([binary, "--save-session"])
        saved = json.loads((root/"config/hexface/thunar/session.json").read_text())["windows"][0]
        assert saved["tabs"][2]["panes"][0]["remote"] == url
        click("tab-2")
        wait(lambda: find("Retry listing") and find("Summer"))
        server.offline = False
        click(find("Retry listing"))
        wait(lambda: find("Summer") and not find("Retry listing"))
        click("network-actions")
        wait(lambda: find("▸ Summer"))
        check_writes(server, source, xid, controls, find, click)
        click("file-Dismiss")
        wait(lambda: find("send.txt") and "network-actions" in controls())
        click("thunar-0")
        wait(lambda: find("preserve.txt"))
        click("thunar-0")
        wait(lambda: find("Summer"))
        click("thunar-0")
        wait(lambda: find("send.txt") and "network-actions" not in controls())
        sp.run(["gio", "mount", "-u", url], timeout=10, check=True)
        server.shutdown()
        print("Loopback WebDAV connection, disconnect and retry passed", flush=True)
        sp.check_call([binary, "--quit"])
        assert app.wait(timeout=12) == 0
        # A daemon doing mount-only work must remain windowless.
        background = root / "background"
        daemon = sp.Popen([binary, "--daemon", "--status-file", background])
        children.append(daemon)
        time.sleep(1.5)
        before = len(disk.requests)
        disk.insert()
        wait(lambda: disk.mounted)
        time.sleep(.6)
        assert disk.requests[before:] == ["Mount"] and not background.exists()
        assert disk.authorization[-1] == quiet
        disk.remove()
        sp.check_call(["xfconf-query", "-c", "hexface-thunar", "-p", "/media/default/mount",
                       "-n", "-t", "bool", "-s", "false"])
        time.sleep(.6)
        disk.insert()
        time.sleep(2.5)
        assert not disk.mounted and disk.requests[before:] == ["Mount"]
        assert not background.exists()
        sp.check_call([binary, "--quit"])
        assert daemon.wait(timeout=12) == 0
        print("Default automatic mount stayed windowless and saved opt-out prevented remount", flush=True)
    except Exception:
        print("Calls", disk.requests, "controls", [(n, w["label"])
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
            run = sp.run(["dbus-run-session","--","/usr/bin/python3","-B",__file__,
                          str(Path(sys.argv[1]).resolve()/"hexface-thunar"),tmp],
                         env=env, stderr=sp.PIPE)
            sys.stderr.buffer.write(run.stderr)
            run.check_returncode()
            assert b"Worker(Backpressure)" not in run.stderr, "X11 dialog sync exhausted the worker queue"
    else:
        children=[]
        try:
            check(sys.argv[1],Path(sys.argv[2]),children)
        finally:
            for child in reversed(children):
                if child.poll() is None:
                    child.terminate()
                    child.wait(timeout=5)
