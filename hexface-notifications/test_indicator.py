#!/usr/bin/python3
"""M07 integration with a real panel, private X server, Xfconf and log."""
from pathlib import Path
import json
import os
import sqlite3
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
import test_service as f
import test_history as history

PANEL = f.EXE.with_name("hextk-desktop-session")
ROOT = Path.home()
STATUS = ROOT/"panel.json"
CONFIG = ROOT/"scales.json"


def state():
    try:
        return json.loads(STATUS.read_text())
    except (OSError, ValueError):
        return {}


def surface():
    return (state().get("components") or [{}])[0]


def indicators():
    return surface().get("notifications", [])


def item(index=0):
    return (indicators()+[{}, {}])[index]


def register(*ids):
    home = surface()["output"]
    settings = dict(version=3, next_id=6, initialized_outputs=[home],
                    items=[dict(kind="notification-plugin", settings={}, output=home, id=i) for i in ids])
    path = CONFIG.with_suffix(".extensions.json")
    tmp = path.with_suffix(".new")
    tmp.write_text(json.dumps(settings))
    tmp.replace(path)
    f.wait_for(lambda: [r["id"] for r in indicators()] == list(ids))


def key(*keys):
    sp.run(["xdotool", "key", "--delay", "90", *keys], check=True)


def click(button="1", index=0):
    target = "plugin:"+str(item(index)["id"])
    def bounds():
        return next((i["physical_bounds"] for i in surface()["customization"]["items"]
                     if i["id"] == target and i["physical_bounds"][2] > 1), None)
    f.wait_for(bounds)
    x, y, w, h = bounds()
    sp.run(["xdotool", "mousemove", str(x+w//2), str(y+h//2), "click", button], check=True)


def menu(count=None):
    click()
    f.wait_for(lambda: item().get("open"))
    if count is not None:
        assert item()["rows"] == count, item()


def escape():
    key("Escape")
    f.wait_for(lambda: not item().get("open"))


def send(summary):
    f.close(f.notify(summary=summary, icon="missing-icon"))


def option(name, value, kind="bool"):
    f.setting("plugin/"+name, value, kind)
    time.sleep(.35)


def exercise():
    f.setting("notification-log", True)
    f.setting("log-level", "always", "string")
    option("after-menu-shown", "do-nothing", "string")
    f.wait_for(lambda: surface().get("output"))
    register(1, 2)
    f.wait_for(lambda: item(1).get("bounds", [0,0,0])[2] > 1)
    assert item()["connected"] is False
    menu(0)
    escape()
    with history.service():
        f.wait_for(lambda: item().get("unread") is False)
        click("2")
        f.wait_for(lambda: item().get("quiet") and item(1).get("quiet"))
        assert f.setting("do-not-disturb").strip() == "true"
        menu(0)
        f.setting("do-not-disturb", False)
        f.wait_for(lambda: not item()["quiet"])
        assert item()["open"]
        key("Home", "Return")
        f.wait_for(lambda: item()["quiet"] and not item()["open"])
        click("2", 1)
        f.wait_for(lambda: not item()["quiet"])
        print("NT37/NT40 passed two instances, late startup, middle click and live keyboard toggle", flush=True)
        option("hide-on-read", True)
        f.wait_for(lambda: not item()["visible"])
        send("Unread")
        f.wait_for(lambda: item()["visible"] and item(1)["unread"])
        click("2")
        f.wait_for(lambda: item()["quiet"] and item()["unread"])
        history.log("MarkAllRead")
        f.wait_for(lambda: not item()["visible"] and not item(1)["visible"])
        option("hide-on-read", False)
        f.setting("do-not-disturb", False)
        f.wait_for(lambda: item()["visible"] and not item()["quiet"])
        send("More")
        send("Latest")
        menu(3)
        escape()
        assert len(history.rows(unread=True)) == 2
        option("log-display-limit", 1, "int")
        option("after-menu-shown", "mark-shown-read", "string")
        menu(1)
        f.wait_for(lambda: len(history.rows(unread=True)) == 1)
        assert history.rows(unread=True)[0][6] == "More"
        escape()
        option("show-in-menu", "show-unread", "string")
        option("log-display-limit", 0, "int")
        menu(1)
        f.wait_for(lambda: not history.log("HasUnread"))
        escape()
        print("NT38/NT39 passed log updates, visibility and four icon states", flush=True)
        option("show-in-menu", "show-all", "string")
        menu(3)
    f.wait_for(lambda: item()["connected"] is False and not item()["open"])
    db = ROOT/"cache/xfce4/notifyd/log.sqlite"
    with sqlite3.connect(db) as c:
        c.execute("UPDATE notifications SET timestamp=0, is_read=0")
    with history.service():
        f.wait_for(lambda: item()["unread"] is True)
        option("log-only-today", True)
        menu(0)
        escape()
        assert len(history.rows(unread=True)) == 3
        send("Today")
        option("after-menu-shown", "mark-all-read", "string")
        menu(1)
        f.wait_for(lambda: not history.log("HasUnread"))
        escape()
        option("log-only-today", False)
        option("after-menu-shown", "do-nothing", "string")
        for n in range(14):
            send(str(n))
        menu()
        assert item()["more"]
        assert item()["rows"] > 0
        key("End", "Up", "Up", "Up", "Return")
        f.wait_for(lambda: dialog("notification-confirm-clear"))
        # Xvfb runs without a window manager to focus new dialogs.
        confirm, _ = dialog("notification-confirm-clear")
        sp.run(["xdotool", "windowfocus", str(confirm["id"])], check=True)
        key("Escape")
        f.wait_for(lambda: not dialog("notification-confirm-clear"))
        assert len(history.rows()) == 18
        menu()
        key("End", "Up", "Up", "Up", "Return")
        f.wait_for(lambda: dialog("notification-confirm-clear"))
        click_control("notification-confirm-clear")
        f.wait_for(lambda: not history.rows())
        print("NT41/NT42 passed today, unread, limits, all read policies and cancel/confirm", flush=True)
        menu(0)
        key("End", "Up", "Return")
        f.wait_for(lambda: dialog("notification-apply"))
        click_control("notification-apply")
        f.wait_for(lambda: not dialog("notification-apply"))
        menu(0)
        key("End", "Up", "Up", "Return")
        f.wait_for(lambda: (ROOT/"settings-opened").exists())
        menu(0)
        register(2)
        f.wait_for(lambda: not item()["open"])
        click()
        register()
        send("Removed")
        assert not indicators()
        print("NT37/NT42 passed preferences, settings launch and removal during popup", flush=True)


def dialog(name):
    return next(((d,w) for d in state().get("dialogs",[]) for w in d["widgets"] if w["name"]==name),None)


def click_control(name):
    d,w=dialog(name)
    x,y,width,height=w["bounds"]
    f.click(str(d["id"]),x+width//2,y+height//2)


if __name__ == "__main__":
    if len(sys.argv)==2:
        with tempfile.TemporaryDirectory(prefix="hexface-panel-") as tmp:
            env=dict(HOME=tmp,PATH=tmp+":"+os.environ["PATH"],LC_ALL="C.UTF-8",XDG_RUNTIME_DIR=tmp,
                     XDG_DATA_HOME=tmp+"/data",XDG_CONFIG_HOME=tmp+"/config",XDG_CACHE_HOME=tmp+"/cache",
                     XDG_CURRENT_DESKTOP="Hexface:XFCE",LP_NUM_THREADS="2")
            sp.run(["xvfb-run","-a","-s","-screen 0 1280x800x24 -nolisten tcp","dbus-run-session",
                    "--",sys.executable,__file__,f.EXE,"--private",tmp],env=env,timeout=110,check=True)
            time.sleep(.3)
    else:
        from gi.repository import Gio, GLib
        assert sys.argv[2]=="--private" and sys.argv[3]==os.environ["HOME"]==os.environ["XDG_RUNTIME_DIR"]
        f.Gio,f.GLib,history.GLib=Gio,GLib,GLib
        f.bus=Gio.bus_get_sync(Gio.BusType.SESSION)
        stub=ROOT/"hexface-notifications-settings"
        stub.write_text('#!/bin/sh\ntouch "$HOME/settings-opened"\n')
        stub.chmod(0o700)
        with f.child([PANEL,"--panel","--config",CONFIG,"--status-file",STATUS]) as proc:
            try:
                exercise()
            except Exception:
                print("Panel process",proc.poll(), "indicators",indicators(), "panel",str(surface())[:800],flush=True)
                raise
