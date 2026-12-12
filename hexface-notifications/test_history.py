#!/usr/bin/python3
"""M05 history checks. The child owns a temporary home, session bus and X server."""
from contextlib import contextmanager
import os
from pathlib import Path
import sqlite3
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
import test_service as f

LOG = "org.xfce.Notifyd.Log"


def run_private():
    with tempfile.TemporaryDirectory(prefix="hexface-history-") as tmp:
        env = dict(HOME=tmp, PATH=os.environ["PATH"], LC_ALL="C.UTF-8", XDG_RUNTIME_DIR=tmp,
                   XDG_CONFIG_HOME=tmp+"/config", XDG_DATA_HOME=tmp+"/data",
                   XDG_CACHE_HOME=tmp+"/cache", XDG_CURRENT_DESKTOP="Hexface:XFCE")
        sp.run(["xvfb-run", "-a", "-s", "-screen 0 1024x768x24 -nolisten tcp",
                "dbus-run-session", "--", sys.executable, __file__, f.EXE, "--private", tmp],
               env=env, timeout=65, check=True)


@contextmanager
def service():
    with f.child([f.EXE]) as proc:
        f.wait_for(f.both)
        yield
        f.quit_service()
        assert proc.wait(5) == 0


def log(method, signature="", *args, error=None):
    payload = GLib.Variant("("+signature+")", args) if signature else None
    reply = f.call(method, payload, interface=LOG, dest=f.PRIVATE, path=f.PRIVATE_PATH, error=error)
    if not error:
        expected = dict(Get="(sxssssssa(ss)ib)", List="a(sxssssssa(ss)ib)", HasUnread="b",
                        GetAppIdCounts="a{su}").get(method, "")
        assert reply.get_type_string() == "("+expected+")"
        if expected:
            return reply.unpack()[0]


def rows(cursor="", count=50, unread=False):
    return log("List", "sub", cursor, count, unread)


def migration():
    root.mkdir(parents=True)
    src = root/"log"
    archive = root/"log.old.safe-to-delete"
    staged = root/"log.migrating"
    legacy = r"""[2020-01-01T01:00:00.123456+0100]
app_name=Legacy
summary=Imported
app_icon=xterm
body=one\ntwo
action-id-0=go
action-label-0=Go
action-id-1=skip
[bad]
summary=Ignore
[2020-01-01T00:00:00.123456Z]
summary=Same timestamp
"""
    src.write_text(legacy)
    with service():
        r = rows()
        assert len(r) == 2 and r[1][1] == r[0][1] == 1577836800123456, r
        assert r[1][5:9] == ("xterm", "Imported", "one\ntwo", [("go", "Go")])
        assert rows(r[0][0], 1) == r[1:] and not log("HasUnread")
        assert archive.read_text() == legacy
    archive.rename(staged)
    with service():
        assert rows() == r
    staged.write_text("[2020-01-02T03:04:05Z]\nsummary=Recovered\n")
    with service():
        assert len(rows()) == 3 and archive.read_text() == legacy
        log("Clear")
        assert not rows() and not log("GetAppIdCounts")
    print("NT27/NT29 passed migration, replay, tied cursors and empty queries", flush=True)


def policy():
    with service():
        f.close(f.notify())
        f.setting("notification-log", True)
        f.close(f.notify())
        assert not rows()
        f.setting("notification-display-fields", "icon-summary", "string")
        f.close(f.notify(body="before redaction"))
        assert rows()[0][7] == "before redaction"
        f.setting("notification-display-fields", "full", "string")
        f.setting("do-not-disturb", True)
        f.notify(summary="hidden")
        f.setting("applications/excluded-from-log", ["Private"])
        f.notify(app="Private")
        f.notify(hints={"transient": GLib.Variant("b", True)})
        f.setting("applications/muted_applications", ["Quiet"])
        f.setting("log-level-apps", "only-blocked", "string")
        f.notify(app="Quiet", summary="muted")
        f.notify(app="Other")
        f.setting("log-level-apps", "except-blocked", "string")
        f.notify(app="Quiet")
        assert [r[6] for r in rows()] == ["muted", "hidden", "M01 bubble"], rows()
        f.setting("log-level", "always", "string")
        f.setting("do-not-disturb", False)
        log("Clear")
        nid = f.notify()
        f.notify(replace=nid)
        f.notify(replace=nid, body="different")
        actions = ["one", "First", "two", "Second"]
        f.notify(replace=nid, body="different", icon="xterm", actions=actions)
        f.close(nid)
        r = rows()
        assert len(r) == 3 and r[0][8] == [("one", "First"), ("two", "Second")], r
    with service():
        assert r == rows()
        nid = f.notify()
        log("Clear")
        f.notify(replace=nid)
        f.notify(replace=nid)
        f.close(nid)
        assert len(rows()) == 1
        with sqlite3.connect(db) as lock:
            lock.execute("BEGIN EXCLUSIVE")
            start = time.monotonic()
            f.close(f.notify(summary="queued"))
            assert time.monotonic()-start < 1
            time.sleep(.12)
        assert rows()[0][6] == "queued"
        assert log("GetAppIdCounts") == {"M01": 2}
    print("NT25/NT26 passed policy, replacement, action order, restart and concurrent lock", flush=True)


def icons():
    from PIL import Image
    image = Path.home()/"test.png"
    Image.new("RGBA", (15, 15), (12, 25, 31, 120)).save(image)
    raw = GLib.Variant("(iiibiiay)", (1, 1, 4, True, 8, 4, bytes([12, 24, 36, 180])))
    with service():
        log("Clear")
        f.setting("log-max-size-enabled", False)
        f.setting("log-max-size", 1, "uint")
        f.close(f.notify(icon=str(image)))
        f.close(f.notify(icon=image.as_uri()))
        f.close(f.notify(hints={"image-data": raw}))
        r = rows()
        assert len(r) == 3 and r[1][5] == r[2][5], r
        cached = root/"icons"/(r[1][5]+".png")
        data = root/"icons"/(r[0][5]+".png")
        assert cached.is_file() and data.is_file()
        image.unlink()
    with service():
        assert rows() == r
        assert Image.open(data).getpixel((0, 0)) == (12, 24, 36, 180)
        log("Delete", "as", [r[1][0]])
        assert cached.exists()
        f.setting("log-max-size-enabled", True)
        f.wait_for(lambda: len(rows()) == 1)
        assert not cached.exists() and data.exists()
        f.close(f.notify(icon=str(image)))
        assert len(rows()) == 1 and not rows()[0][5] and not data.exists()
        f.setting("log-max-size-enabled", False)
    print("NT28 passed shared file and byte icons, retention and last-reference cleanup", flush=True)


def changes():
    flags = Gio.DBusConnectionFlags
    peer = Gio.DBusConnection.new_for_address_sync(os.environ["DBUS_SESSION_BUS_ADDRESS"],
            flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION, None)
    events = [[], []]
    for conn, seen in zip((f.bus, peer), events):
        conn.signal_subscribe(None, LOG, None, f.PRIVATE_PATH, None, Gio.DBusSignalFlags.NONE,
            lambda conn, sender, path, iface, name, args, seen=seen: seen.append((name, args.unpack())))
    f.events = []
    f.bus.signal_subscribe(None, f.PUBLIC, None, f.PUBLIC_PATH, None, Gio.DBusSignalFlags.NONE,
        lambda conn, sender, path, iface, name, args: f.events.append((name, args.unpack())))
    with service():
        log("Clear")
        log("Get", "s", "unknown", error="FileNotFound")
        log("List", "u", 1, error="InvalidArgs")
        log("Missing", error="UnknownMethod")
        nid = f.notify(summary="Expires", timeout=250)
        f.expect_signal(nid, 1)
        assert log("HasUnread")
        expired = rows()[0]
        assert not expired[-1]
        nid = f.notify(summary="Dismiss")
        f.wait_for(lambda: f.window_id("Dismiss"))
        time.sleep(.2)
        f.click(f.window_id("Dismiss"), 120, 19)
        f.expect_signal(nid, 2)
        dismissed = rows()[0]
        assert dismissed[-1] and log("Get", "s", dismissed[0]) == dismissed
        assert rows(dismissed[0], 2, True) == [expired]
        f.close(f.notify())
        f.close(f.notify())
        r = rows()
        log("MarkRead", "as", [r[1][0], expired[0], "missing", expired[0]])
        assert rows(unread=True) == r[:1]
        log("MarkAllRead")
        assert not log("HasUnread")
        log("Delete", "as", ["unknown", expired[0], expired[0]])
        log("List", "sub", expired[0], 2, False, error="FileNotFound")
        log("Truncate", "u", 1)
        assert [item[0] for item in rows()] == [r[0][0]]
        log("Clear")
        assert not rows()
        f.wait_for(lambda: (f.drain(), events[0] == events[1] and events[0].count(("Cleared", ())) == 2)[1])
        seen = events[0]
        assert seen.count(("RowChanged", (expired[0],))) == 1
        assert ("RowChanged", (dismissed[0],)) in seen and ("RowChanged", ("",)) in seen
        assert seen.count(("RowDeleted", (expired[0],))) == 1
        assert ("Truncated", (1,)) in seen and ("RowAdded", (expired[0],)) in seen
    peer.close_sync()
    print("NT29/NT30 passed typed queries, expiry, dismissal, batch changes and two listeners", flush=True)


def failures():
    if os.geteuid() != 0:
        db.chmod(0o400)
        with service():
            nid = f.notify()
            f.wait_for(f.visible)
            f.close(nid)
        db.chmod(0o600)
        with sqlite3.connect(db) as conn:
            assert not conn.execute("SELECT 1 FROM notifications").fetchall()
    db.rename(root/"backup")
    db.write_bytes(b"not sqlite")
    with service():
        log("HasUnread", error="Failed")
        nid = f.notify()
        f.wait_for(f.visible)
        f.close(nid)
        assert db.read_bytes() == b"not sqlite"
    db.unlink()
    db.mkdir()
    with service():
        log("HasUnread", error="Failed")
        nid = f.notify()
        f.wait_for(f.visible)
        f.close(nid)
    print("NT26 passed live delivery with corrupt and inaccessible history", flush=True)


if __name__ == "__main__":
    if len(sys.argv) == 2:
        run_private()
    else:
        from gi.repository import Gio, GLib
        assert sys.argv[2] == "--private" and sys.argv[3] == os.environ["HOME"] == os.environ["XDG_RUNTIME_DIR"]
        root = Path(os.environ["XDG_CACHE_HOME"])/"xfce4/notifyd"
        db = root/"log.sqlite"
        f.Gio, f.GLib = Gio, GLib
        f.bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        migration()
        policy()
        icons()
        changes()
        failures()
