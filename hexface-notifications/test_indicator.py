#!/usr/bin/python3
"""M07 integration with a real panel, private X server, Xfconf and log."""
from pathlib import Path
import json
import os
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
    settings = dict(version=4, next_id=6, initialized_outputs=[home],
                    items=[dict(kind="notification-plugin", settings={}, output=home, id=i) for i in ids])
    path = CONFIG.with_suffix(".extensions.json")
    tmp = path.with_suffix(".new")
    tmp.write_text(json.dumps(settings))
    tmp.replace(path)
    f.wait_for(lambda: [r["id"] for r in indicators()] == list(ids))


def click_bell(button="1", index=0):
    target = "plugin:"+str(item(index)["id"])

    def bounds():
        return next((i["physical_bounds"] for i in surface()["customization"]["items"]
                     if i["id"] == target and i["physical_bounds"][2] > 1), None)

    f.wait_for(bounds)
    x, y, w, h = bounds()
    sp.run(["xdotool", "mousemove", str(x+w//2), str(y+h//2), "click", button], check=True)


def controls(prefix):
    """The buttons of the popup whose names start like this, from top to bottom."""
    popup = item().get("popup") or {}
    found = [w for w in popup.get("widgets", []) if w["name"].startswith(prefix)]
    return popup.get("id"), sorted(found, key=lambda w: (w["bounds"][1], w["bounds"][0]))


def press(prefix, index=0):
    f.wait_for(lambda: len(controls(prefix)[1]) > index)
    time.sleep(.25)
    window, found = controls(prefix)
    x, y, w, h = found[index]["bounds"]
    sp.run(["xdotool", "mousemove", "--window", str(window), str(x+w//2), str(y+h//2),
            "sleep", ".1", "click", "1"], check=True)
    time.sleep(.3)


def popup(count):
    click_bell()
    f.wait_for(lambda: item().get("open") and item()["rows"] == count)


def escape():
    sp.run(["xdotool", "key", "Escape"], check=True)
    f.wait_for(lambda: not item().get("open"))


def option(name, value, kind="bool"):
    f.setting("plugin/"+name, value, kind)
    time.sleep(.35)


def unread():
    return [r[6] for r in history.rows(unread=True)]


def check_bell():
    f.wait_for(lambda: surface().get("output"))
    register(1, 2)
    f.wait_for(lambda: item(1).get("bounds", [0, 0, 0])[2] > 1)
    assert item()["connected"] is False
    popup(0)
    escape()
    with history.service():
        f.wait_for(lambda: item().get("unread") == 0)
        click_bell("2")
        f.wait_for(lambda: item().get("quiet") and item(1).get("quiet"))
        assert f.setting("do-not-disturb").strip() == "true"
        popup(0)
        press("notification-quiet")
        f.wait_for(lambda: not item()["quiet"] and item()["open"])
        escape()
        print("NT37/NT40 passed two instances, late startup and both ways to quiet mode", flush=True)
        option("hide-on-read", True)
        f.wait_for(lambda: not item()["visible"])
        f.notify(summary="First")
        f.wait_for(lambda: item()["visible"] and item(1)["unread"] == 1)
        option("hide-on-read", False)
        f.notify(summary="Second")
        option("after-menu-shown", "do-nothing", "string")
        popup(2)
        escape()
        assert unread() == ["Second", "First"]
        option("log-display-limit", 1, "int")
        option("after-menu-shown", "mark-shown-read", "string")
        popup(1)
        escape()
        f.wait_for(lambda: unread() == ["First"])
        option("log-display-limit", 0, "int")
        option("after-menu-shown", "mark-all-read", "string")
        popup(2)
        escape()
        f.wait_for(lambda: not unread())
        option("after-menu-shown", "do-nothing", "string")
        print("NT38/NT39 passed log updates, visibility and what opening marks as read", flush=True)


def check_cards():
    actions = ["default", "", "reply", "Reply", "later", ""]
    with history.service():
        history.log("Clear")
        f.events.clear()
        first = f.notify(app="Chat", summary="Lunch?", actions=actions)
        second = f.notify(app="Chat", summary="Now?", actions=actions)
        plain = f.notify(app="Mail", summary="No answers")
        popup(3)
        f.wait_for(lambda: len(controls("notification-answer-")[1]) == 2)
        press("notification-answer-")
        f.expect_signal(second, 2)
        assert ("ActionInvoked", (second, "reply")) in f.events
        f.wait_for(lambda: not item()["open"])
        popup(2)
        press("notification-open-", 0)
        f.wait_for(lambda: unread() == ["Lunch?"])
        assert item()["open"]
        press("notification-open-", 1)
        f.expect_signal(first, 2)
        assert ("ActionInvoked", (first, "default")) in f.events
        f.wait_for(lambda: not item()["open"])
        popup(1)
        press("notification-dismiss-")
        f.expect_signal(plain, 2)
        f.wait_for(lambda: item()["rows"] == 0 and not history.rows())
        with f.other_client() as peer:
            payload = GLib.Variant("(susssasa{sv}i)", ("Quits", 0, "", "Left", "", actions, {}, 0))
            peer.call_sync(f.PUBLIC, f.PUBLIC_PATH, f.PUBLIC, "Notify", payload, None,
                           Gio.DBusCallFlags.NONE, 5000)
            f.wait_for(lambda: item()["rows"] == 1 and len(controls("notification-answer-")[1]) == 2)
        f.wait_for(lambda: not controls("notification-answer-")[1])
        assert item()["rows"] == 1
        print("NT41 passed answers, default action, marking, dismissal and a leaving sender", flush=True)
        press("notification-options-")
        press("notification-rule-ignore")
        f.wait_for(lambda: "Quits" in f.setting("applications/excluded-from-log"))
        ignored = f.notify(app="Quits")
        f.expect_signal(ignored, 4)
        press("notification-muted")
        press("notification-show-")
        f.wait_for(lambda: not controls("notification-show-")[1])
        escape()
        f.notify(app="Quits", summary="Back")
        waiting = f.notify(app="Mail")
        popup(3)
        press("notification-clear")
        press("notification-cancel")
        assert len(history.rows()) == 3 and not f.closed(waiting)
        press("notification-clear")
        press("notification-clear")
        f.expect_signal(waiting, 2)
        f.wait_for(lambda: item()["rows"] == 0)
        press("notification-settings")
        f.wait_for(lambda: (ROOT/"settings-opened").exists() and not item()["open"])
        popup(0)
        register(2)
        f.wait_for(lambda: [i["id"] for i in indicators()] == [2] and not item()["open"])
        print("NT42 passed ignoring, showing again, clearing, settings and removal while open", flush=True)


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
        f.events=[]
        f.bus.signal_subscribe(None,f.PUBLIC,None,f.PUBLIC_PATH,None,Gio.DBusSignalFlags.NONE,
            lambda conn,sender,path,iface,name,args: f.events.append((name,args.unpack())))
        stub=ROOT/"hexface-notifications-settings"
        stub.write_text('#!/bin/sh\ntouch "$HOME/settings-opened"\n')
        stub.chmod(0o700)
        with f.child([PANEL,"--panel","--config",CONFIG,"--status-file",STATUS]) as proc:
            try:
                check_bell()
                check_cards()
            except Exception:
                print("Panel process",proc.poll(),"indicators",[{k:v for k,v in i.items() if k!="popup"} for i in indicators()],
                      "controls",[(w["name"],w["bounds"]) for w in controls("notification-")[1]],flush=True)
                raise
