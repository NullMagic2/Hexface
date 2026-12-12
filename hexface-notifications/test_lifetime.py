#!/usr/bin/python3
"""M04. Test real window geometry and opacity on a disposable X11 display."""
import ctypes as ct
import os
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
import test_service as f


def geometry(xid):
    data = sp.check_output(["xdotool", "getwindowgeometry", "--shell", xid], text=True)
    info = dict(line.split("=") for line in data.splitlines())
    return tuple(int(info[k]) for k in ("X", "Y", "WIDTH", "HEIGHT"))


def opacity(xid):
    value = sp.check_output(["xprop", "-id", xid, "_NET_WM_WINDOW_OPACITY"], text=True)
    return int(value.split(" = ")[1]) / 0xffffffff if " = " in value else 1.


def move(x, y):
    sp.run(["xdotool", "mousemove", str(x), str(y)], check=True)


class Selection:
    """Advertise the compositor selection, without claiming to render a desktop."""
    def __init__(self):
        lib = self.lib = ct.CDLL("libX11.so.6")
        lib.XOpenDisplay.restype = ct.c_void_p
        self.display = ct.c_void_p(lib.XOpenDisplay(None))
        assert self.display.value
        self.atom = lib.XInternAtom(self.display, b"_NET_WM_CM_S0", 0)
        self.window = lib.XDefaultRootWindow(self.display)

    def enable(self, active):
        self.lib.XSetSelectionOwner(self.display, self.atom, self.window if active else 0, 0)
        self.lib.XSync(self.display, 0)


def check_timeout():
    f.setting("expire-timeout", 1, "int")
    f.setting("expire-timeout-allow-override", False)
    start = time.monotonic()
    ident = f.notify(timeout=0)
    f.expect_signal(ident, 1)
    assert time.monotonic() - start >= .95
    f.setting("expire-timeout-enabled", False)
    ident = f.notify(timeout=120, summary="Disabled")
    f.wait_for(lambda: f.window_id("Disabled"))
    time.sleep(.35)
    assert f.window_id("Disabled")
    f.setting("expire-timeout-enabled", True)
    f.setting("expire-timeout-allow-override", True)
    assert f.notify(replace=ident, timeout=-1, summary="New") == ident
    f.wait_for(lambda: f.window_id("New"))
    assert f.notify(replace=ident, timeout=80, summary="Critical",
                    hints={"urgency": f.GLib.Variant("y", 2)}) == ident
    time.sleep(1.2)
    assert f.window_id("Critical")
    assert f.notify(replace=ident, timeout=90) == ident
    f.expect_signal(ident, 1)
    print("NT19 passed timeout policy, persistent critical replacement and short expiry", flush=True)


def check_layout():
    first = f.notify(summary="First")
    second = f.notify(summary="Second", body="Second line\n" * 4)
    f.wait_for(lambda: f.window_id("Second"))
    a, b = f.window_id("First"), f.window_id("Second")
    for side in ("left", "center", "right"):
        for end in ("top", "bottom"):
            f.setting("notify-location", end + "-" + side, "string")

            def placed():
                x, y, w, h = geometry(a)
                xx, yy, ww, hh = geometry(b)
                anchor = lambda width: {"left": 8, "center": (1024-width)//2, "right": 1016-width}[side]
                if end == "top":
                    return x == anchor(w) and xx == anchor(ww) and y == 8 and yy == y+h+8
                return x == anchor(w) and xx == anchor(ww) and y+h == 760 and yy+hh == y-8

            f.wait_for(placed)
    f.close(first)
    f.wait_for(lambda: geometry(b)[1] + geometry(b)[3] == 760)
    f.close(second)
    f.wait_for(lambda: not f.window_id("Second"))
    print("NT23 passed six anchors, mixed heights and reclaimed space", flush=True)


def check_effects():
    cm = Selection()
    cm.enable(True)
    f.setting("initial-opacity", .8, "double")
    f.setting("notify-location", "top-center", "string")
    for fade, slide in [(False, False), (True, False), (False, True), (True, True)]:
        f.setting("do-fadeout", fade)
        f.setting("do-slideout", slide)
        ident = f.notify(summary="Effects", timeout=1250)
        f.wait_for(lambda: f.window_id("Effects"))
        xid = f.window_id("Effects")
        f.wait_for(lambda: .79 < opacity(xid) < .81)
        f.wait_for(lambda: geometry(xid)[0] == (1024-geometry(xid)[2])//2)
        x = geometry(xid)[0]
        if slide:
            f.wait_for(lambda: geometry(xid)[0] > x+15)
        elif fade:
            f.wait_for(lambda: opacity(xid) < .65)
        else:
            time.sleep(.95)
        assert (geometry(xid)[0] > x) == slide
        assert (opacity(xid) < .79) == fade
        f.expect_signal(ident, 1)
        f.wait_for(lambda: not f.window_id("Effects"))
        assert f.events.count(("NotificationClosed", (ident, 1))) == 1
    ident = f.notify(summary="Hover", timeout=1400, actions=["save", "Save"])
    f.wait_for(lambda: f.window_id("Hover"))
    xid = f.window_id("Hover")
    f.wait_for(lambda: geometry(xid)[0] == (1024-geometry(xid)[2])//2)
    x, y, w, h = geometry(xid)
    f.wait_for(lambda: geometry(xid)[0] > x+10)
    move(x+w-40, y+20)
    f.wait_for(lambda: opacity(xid) == 1 and geometry(xid)[0] == x)
    move(x+w//2, y+h-40)
    time.sleep(1.55)
    assert f.window_id("Hover") == xid and opacity(xid) == 1
    move(20, 600)
    start = time.monotonic()
    f.wait_for(lambda: opacity(xid) < .7)
    cm.enable(False)
    f.wait_for(lambda: opacity(xid) == 1)
    f.expect_signal(ident, 1)
    assert time.monotonic()-start > 1.32
    print("NT20/NT21 passed hover across children, restart, all effects and compositor loss", flush=True)


if __name__ == "__main__":
    if len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="hexface-time-") as tmp:
            env = dict(HOME=tmp, PATH=os.environ["PATH"], LC_ALL="C.UTF-8", XDG_RUNTIME_DIR=tmp,
                       XDG_CONFIG_HOME=tmp+"/config", XDG_DATA_HOME=tmp+"/data", XDG_CACHE_HOME=tmp+"/cache")
            sp.run(["xvfb-run", "-a", "-s", "-screen 0 1024x768x24 -nolisten tcp",
                    "dbus-run-session", "--", sys.executable, __file__, f.EXE, "--private", tmp],
                   env=env, timeout=70, check=True)
            # Let the bus-activated xfconfd finish flushing the private channel.
            time.sleep(.25)
    else:
        from gi.repository import Gio, GLib
        assert sys.argv[2] == "--private" and sys.argv[3] == os.environ["HOME"] == os.environ["XDG_RUNTIME_DIR"]
        f.Gio, f.GLib = Gio, GLib
        f.bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        f.events = []
        f.bus.signal_subscribe(None, f.PUBLIC, None, f.PUBLIC_PATH, None, Gio.DBusSignalFlags.NONE,
                               lambda c, s, p, i, m, v: f.events.append((m, v.unpack())))
        with f.child([f.EXE]) as proc:
            f.wait_for(f.both)
            move(20, 600)
            check_timeout()
            check_layout()
            check_effects()
            f.quit_service()
            assert proc.wait(5) == 0
