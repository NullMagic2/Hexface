#!/usr/bin/python3
"""M06. Real settings and service, with isolated X11, private bus and disposable Xfconf."""
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
import test_service as f
import test_history as history

SETTINGS = f.EXE.with_name("hexface-notifications-settings")
STATUS = Path.home()/"window.json"


def dialog():
    try:
        return json.loads(STATUS.read_text())["dialogs"][0]
    except (OSError, ValueError, IndexError, KeyError):
        return {}


def widgets(name):
    return sorted((w for w in dialog().get("widgets", []) if w["name"] == name),
                  key=lambda w: w["bounds"][1])


def text(name):
    return next((w["text"] or "" for w in widgets("notification-settings-"+name)), "")


def click(name, index=0):
    f.wait_for(lambda: len(widgets(name)) > index)
    time.sleep(.22)
    x, y, w, h = widgets(name)[index]["bounds"]
    assert w > 0 and h > 0, (name, x, y, w, h)
    sp.run(["xdotool","mousemove","--window",str(dialog()["id"]),str(x+w//2),str(y+h//2),"sleep","0.18","click","1"],check=True)
    time.sleep(.75)


def value(key):
    return f.setting(key).strip()


def start():
    assert b"hexface-notifications-settings " in sp.check_output([SETTINGS, "--version"])
    assert sp.check_output([SETTINGS, "-V"]) == sp.check_output([f.HOST, "--notification-settings", "--version"])
    f.setting("primary-monitor", 1, "uint")
    f.setting("log-max-size", 0, "uint")
    f.setting("notify-location", 3, "uint")
    f.setting("log-level", 1, "uint")
    f.setting("notification-log", True)
    f.setting("date-time-format", 3, "uint")
    f.setting("date-time-custom-format", "%Q", "string")
    f.setting("theme", "MissingTheme", "string")
    with f.child([SETTINGS, "--socket-id", "4294967295", "--status-file", STATUS]) as ui:
        try:
            f.wait_for(lambda: widgets("notify-apply"))
            assert value("show-notifications-on") == "primary-monitor"
            assert value("notify-location") == "bottom-right"
            assert value("log-max-size") == "1000" and value("log-max-size-enabled") == "false"
            assert value("log-level") == "always" and value("date-time-format") == "custom"
            assert not f.owns(f.PRIVATE)
            print("NT31 typed migration and NT32 offline standalone fallback passed", flush=True)
            click("notify-preview")
            f.wait_for(lambda: "unavailable" in text("status"))
            click("notification-behavior")
            click("notify-do-not-disturb")
            click("notify-apply")
            f.wait_for(lambda: value("do-not-disturb") == "true")
            f.setting("do-not-disturb", False)
            time.sleep(.65)
            with history.service():
                f.wait_for(lambda: "online" in text("service"))
                click("notify-preview")
                f.wait_for(lambda: f.window_id("Notification preview"))
                assert not history.rows()
                print("NT33 live quiet mode, preview, missing theme and recovery passed", flush=True)
                f.close(f.notify(app="Mail"))
                f.wait_for(lambda: len(history.rows()) == 1)
                click("notification-apps")
                f.wait_for(lambda: len(widgets("notify-app-muted_applications")) == 2)
                for key in ["muted_applications", "denied-critical-notifications", "excluded-from-log"]:
                    click("notify-app-"+key, 1)
                    f.wait_for(lambda: "Mail" in value("applications/"+key))
                f.notify(app="Mail")
                assert len(history.rows()) == 1
                click("notify-remove-app", 1)
                click("notify-cancel-remove")
                assert "Mail" in value("applications/known_applications")
                click("notify-remove-app", 1)
                click("notify-confirm-remove")
                f.wait_for(lambda: "Mail" not in value("applications/known_applications"))
                print("NT34 sender rules, cancellation and confirmed removal passed", flush=True)
                exercise_history()
            f.wait_for(lambda: "offline" in text("service"))
            with history.service():
                f.wait_for(lambda: "online" in text("service"))
                assert not history.rows()
            assert ui.poll() is None
            print("NT32 service reconnect and NT36 durable clear passed", flush=True)
        except Exception:
            print("Process", ui.poll(), "controls", [(w["name"],w["bounds"],w["text"])
                  for w in dialog().get("widgets",[]) if w["name"].startswith(("notify-","notification-"))][:35],flush=True)
            raise


    f.setting("primary-monitor", 0, "uint")
    with f.child(["xmessage","-geometry","640x500","-title","SocketFixture","Settings parent"]):
        f.wait_for(lambda: sp.run(["xdotool","search","--name","SocketFixture"],capture_output=True).returncode == 0)
        parent = sp.check_output(["xdotool","search","--name","SocketFixture"],text=True).splitlines()[0]
        with f.child([f.HOST,"--notification-settings","-s",parent,"--status-file",STATUS]) as embedded:
            f.wait_for(lambda: json.loads(STATUS.read_text()).get("pid")==embedded.pid and widgets("notify-apply"))
            tree=sp.check_output(["xwininfo","-id",parent,"-tree"],text=True)
            assert hex(dialog()["id"]) in tree, tree[:700]
            assert value("show-notifications-on")=="primary-monitor"
            print("NT31 current preference preserved and NT32 XEmbed passed",flush=True)


def exercise_history():
    f.setting("do-not-disturb", True)
    for i in range(26):
        f.notify(app="Mail", summary=str(i), icon="missing-icon")
    f.wait_for(lambda: len(history.rows()) == 27)
    click("notification-history")
    f.wait_for(lambda: len(widgets("notify-select")) == 24)
    click("notify-select")
    click("notify-select",1)
    click("notify-mark")
    f.wait_for(lambda: len(history.rows(unread=True)) == 25)
    f.wait_for(lambda: (widgets("notify-select")[0]["access"]["accessible_name"] or "").startswith("Read"))
    click("notify-delete")
    f.wait_for(lambda: len(history.rows()) == 25)
    f.wait_for(lambda: (widgets("notify-select")[0]["access"]["accessible_name"] or "").startswith("Unread"))
    click("notify-all")
    f.wait_for(lambda: not history.log("HasUnread"))
    f.wait_for(lambda: all((w["access"]["accessible_name"] or "").startswith("Read") for w in widgets("notify-select")))
    x,y,w,h = widgets("notification-content-view")[0]["bounds"]
    for _ in range(12):
        if len(widgets("notify-select")) == 25:
            break
        sp.run(["xdotool","mousemove","--window",str(dialog()["id"]),str(x+w//2),str(y+h//2),
                "click","--repeat","12","--delay","80","5"],check=True)
        time.sleep(.25)
    f.wait_for(lambda: len(widgets("notify-select")) == 25)
    f.notify(app="Mail", summary="Appended while browsing")
    f.wait_for(lambda: len(widgets("notify-select")) == 26)
    print("NT35 scroll paging, invalid date format and icon fallback passed", flush=True)
    history.log("Truncate","u",2)
    f.wait_for(lambda: len(widgets("notify-select")) == 2)
    click("notify-clear")
    click("notify-cancel")
    assert len(history.rows()) == 2
    click("notify-clear")
    click("notify-clean-icons")
    click("notify-confirm")
    f.wait_for(lambda: not history.rows())
    f.wait_for(lambda: not widgets("notify-select"))


if __name__ == "__main__":
    if len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="hexface-settings-") as tmp:
            env=dict(HOME=tmp, PATH=os.environ["PATH"], LC_ALL="C.UTF-8", XDG_RUNTIME_DIR=tmp,
                     XDG_DATA_HOME=tmp+"/data", XDG_CONFIG_HOME=tmp+"/config", XDG_CACHE_HOME=tmp+"/cache",
                     XDG_CURRENT_DESKTOP="Hexface:XFCE", LP_NUM_THREADS="2")
            sp.run(["xvfb-run","-a","-s","-screen 0 1280x800x24 -nolisten tcp","dbus-run-session",
                    "--",sys.executable,__file__,f.EXE,"--private",tmp],env=env,timeout=110,check=True)
    else:
        from gi.repository import Gio, GLib
        assert sys.argv[2]=="--private" and sys.argv[3]==os.environ["HOME"]==os.environ["XDG_RUNTIME_DIR"]
        f.Gio,f.GLib,history.GLib=Gio,GLib,GLib
        f.bus=Gio.bus_get_sync(Gio.BusType.SESSION)
        start()
