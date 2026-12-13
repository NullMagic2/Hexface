#!/usr/bin/python3
"""PM37–PM42. Private X display, temporary Xfconf, mock power devices."""
from test_services import (Buses,Fixtures,connect,wait,call,owner,set_value,failed,stop,
    INHIBIT,STATUS,XFCONF,PM,GLib,SAVER,BIN,V,battery,policy,PWR,PREFIX)
from test_controls import backlights
import json
import os
import pwd
from pathlib import Path
import subprocess as sp
import tempfile
import threading
import time


def read(path):
    try:
        return json.loads(path.read_text())
    except (OSError,ValueError):
        return {}


def widgets(path):
    dialogs=read(path).get("dialogs") or [{}]
    return {w["name"]:w for w in dialogs[0].get("widgets",[])}


def click(b,path,key):
    w=wait(lambda:widgets(path).get(key))
    x,y,width,height=w["bounds"]
    assert min(width,height)>0,(key,w)
    window=read(path)["dialogs"][0]["id"]
    sp.check_call(["xdotool","mousemove","--window",str(window),str(x+width//2),str(y+height//2),
                   "sleep","0.1","click","1"],env=b.env)
    time.sleep(.65)


def preferences(b,bus,f):
    path=b.root/"power.json"
    tool=b.launch("hex-power-manager-settings","--device-id",f.bat,"--status-file",str(path))
    try:
        wait(lambda:"power-device" in widgets(path))
        assert "power-page-Battery" in widgets(path)
        f.devices.clear()
        f.changed()
        wait(lambda:"power-page-Battery" not in widgets(path))
        assert "power-device" not in widgets(path)
        assert "no longer" in widgets(path)["power-settings-status"]["text"]
        f.devices[f.bat]=battery(53)
        f.changed()
        wait(lambda:"power-device" in widgets(path))
        click(b,path,"power-page-AC")
        wait(lambda:"power-xfce4-power-manager-brightness-on-ac" in widgets(path))
        click(b,path,"apply-brightness-on-ac")
        prop=PREFIX+"brightness-on-ac"
        wait(lambda:call(bus,XFCONF,"GetProperty","ss",PWR,prop)==(9,))
        click(b,path,"reset-brightness-on-ac")
        wait(lambda: not call(bus,XFCONF,"PropertyExists","ss",PWR,prop)[0])
        click(b,path,"power-page-Battery")
        wait(lambda:"power-xfce4-power-manager-critical-power-level" in widgets(path))
        print("Live power capabilities and device removal passed.",flush=True)
    finally:
        stop(tool)
    path=b.root/"missing.json"
    tool=b.launch("hex-power-manager-settings","--device-id",f.other,"--status-file",str(path))
    try:
        wait(lambda:"no longer" in (widgets(path).get("power-settings-status",{}).get("text") or ""))
    finally:
        stop(tool)
    path=b.root/"saver.json"
    set_value(bus,"/saver/themes/list","av",[V("s","missing-theme")],SAVER)
    tool=b.launch("hex-screensaver-settings","--status-file",str(path))
    try:
        wait(lambda:"power-preview-missing-theme" in widgets(path))
        click(b,path,"power-preview-missing-theme")
        wait(lambda:"missing" in (widgets(path).get("power-settings-status",{}).get("text") or ""))
        click(b,path,"power-page-Floaters")
        wait(lambda:"power-screensavers-floaters-count" in widgets(path))
        click(b,path,"apply-count")
        wait(lambda:call(bus,XFCONF,"GetProperty","ss",SAVER,"/screensavers/floaters/count")== (5,))
        click(b,path,"power-page-Slideshow")
        wait(lambda:"power-screensavers-slideshow-folder" in widgets(path))
        click(b,path,"apply-interval")
        wait(lambda:call(bus,XFCONF,"GetProperty","ss",SAVER,"/screensavers/slideshow/interval")== (10,))
        click(b,path,"reset-interval")
        wait(lambda:not call(bus,XFCONF,"PropertyExists","ss",SAVER,"/screensavers/slideshow/interval")[0])
        assert call(bus,XFCONF,"GetProperty","ss",SAVER,"/screensavers/floaters/count")== (5,)
        click(b,path,"power-page-Lock")
        wait(lambda:"power-lock-saver-activation-delay" in widgets(path))
        assert not widgets(path)["power-lock-saver-activation-delay"]["sensitive"]
        assert not owner(bus,"org.xfce.ScreenSaver")
        print("Missing preview and lock settings passed.",flush=True)
    finally:
        stop(tool)
    frames=sp.check_output(["xvfb-run","-a","-s","-screen 0 288x144x24 -extension GLX -nolisten tcp",BIN/"hex-screensaver","--preview","hexface-popsquares"],env=b.env,timeout=10)
    size=288*144*4
    assert len(frames)==24*size and frames[:size]!=frames[-size:]
    from test_saver import sample_pictures
    folder=b.root/"sample pictures"
    sample_pictures(folder)
    for name in ("hexface-floaters","hexface-slideshow"):
        frames=sp.check_output(["xvfb-run","-a","-s","-screen 0 288x144x24 -extension GLX -nolisten tcp",BIN/"hex-screensaver","--preview",name],env=dict(b.env,HEXFACE_FLOAT_IMAGE=str(folder/"1.png"),HEXFACE_SLIDES_FOLDER=str(folder),HEXFACE_SLIDES_INTERVAL="1"),timeout=10)
        assert len(frames)==24*size and bytes([13,16,243]) in frames
        if name=="hexface-slideshow":
            assert bytes([74,207,15]) in frames
    print("X11 theme options, reset and native previews passed.",flush=True)


def panel(b,bus,f,level):
    path=b.root/"panel.json"
    config=b.root/"scales.json"
    def surface():
        return (read(path).get("components") or [{}])[0]
    def indicator():
        return surface().get("power") or {}
    def click_panel(number):
        x,y,w,h=indicator()["bounds"]
        sp.check_call(["xdotool","mousemove","--window",str(surface()["panel"]["id"]),str(x+w//2),str(y+h//2),"sleep","0.12","click",str(number)],env=b.env)
    def launch():
        return b.launch("hextk-desktop-session","--panel","--config",str(config),"--status-file",str(path))
    tool=launch()
    try:
        wait(lambda:indicator().get("visible"),12)
        wait(lambda:indicator()["label"]=="53%")
        set_value(bus,"show-panel-label","i",3)
        wait(lambda:"1:02" in indicator()["label"])
        cookie=call(bus,INHIBIT,"Inhibit","ss","Fixture","active")[0]
        wait(lambda:"Fixture" in indicator()["inhibitors"])
        call(bus,INHIBIT,"UnInhibit","u",cookie)
        for _ in range(3):
            click_panel(4)
        wait(lambda:int(level.read_text())>=72)
        click_panel(1)
        wait(lambda:indicator().get("menu"))
        def menu_click(name,ratio):
            menu=indicator()["menu"]
            x,y,w,h=next(v["bounds"] for v in menu["widgets"] if v["name"]==name)
            assert h>5,(name,x,y,w,h)
            sp.check_call(["xdotool","mousemove","--window",str(menu["id"]),str(x+int(w*ratio)),str(y+h//2),"sleep","0.2","click","1"],env=b.env)
        before=level.read_text()
        menu_click("power-brightness",.82)
        wait(lambda:level.read_text()!=before)
        time.sleep(1.3)
        menu_click("power-presentation",.5)
        wait(lambda:policy(bus)["Presentation"] and indicator()["presentation"])
        f.devices.clear()
        f.changed()
        wait(lambda:indicator()["label"] is None)
        assert indicator()["menu"]
        set_value(bus,"show-tray-icon","b",True)
        config.with_suffix(".extensions.json").write_text(json.dumps(dict(version=3,next_id=6,initialized_outputs=[surface()["output"]],items=[
            dict(kind="systray",settings=dict(legacy=False,notifier=True,icon_size=0),output=surface()["output"],id=5)])))
        wait(lambda:indicator().get("tray") and indicator().get("visible"),10)
        assert not indicator()["menu"]
        set_value(bus,"show-tray-icon","b",False)
        wait(lambda:not indicator()["tray"])
        f.devices[f.bat]=battery(70)
        f.changed()
        wait(lambda:"70%" in (indicator()["label"] or ""))
        slot=config.with_suffix(".panel.json")
        panels=read(slot)
        if not panels:
            panels=dict(version=4,launchers=[],selected_panel=surface()["output"],imports={},panels={surface()["output"]:dict(id=1,height=56,layout=surface()["layout"],visibility=dict(mode="never",hide_delay_ms=300,show_delay_ms=150,reveal_size=3,reserve_space=True),launchers=[])})
        next(iter(panels["panels"].values()))["layout"].update(edge="left",mode="vertical")
        stop(tool)
        slot.write_text(json.dumps(panels))
        tool=launch()
        wait(lambda:read(path).get("pid")==tool.pid and indicator().get("vertical") and "70%\n" in (indicator().get("label") or ""),12)
        x,_,width,_=indicator()["bounds"]
        assert x>=0 and x+width<=surface()["panel_bounds"][2],indicator()["bounds"]
        print("Panel labels, scrolling, inhibitor and live menu passed.",flush=True)
    except Exception:
        print("power",str(indicator())[:680],tool.poll(),flush=True)
        raise
    finally:
        stop(tool)


def exercise(b):
    server=sp.Popen(["Xvfb","-displayfd","1","-screen","0","1280x900x24","-noreset","-nolisten","tcp","-extension","GLX"],env=b.env,stdout=sp.PIPE,text=True)
    b.children.append(server)
    display=server.stdout.readline().strip()
    assert display.isdecimal()
    b.env["DISPLAY"]=":"+display
    bus=connect(b.session)
    f=Fixtures(b)
    level,_=backlights(b)
    cfg=b.root/"system/xfce4/xfconf/xfce-perchannel-xml"
    cfg.mkdir(parents=True)
    user=pwd.getpwuid(os.getuid()).pw_name
    (cfg/(SAVER+".xml")).write_text(f'<channel name="{SAVER}" version="1.0"><property name="lock" type="empty">'
        f'<property name="saver-activation" type="empty"><property name="delay" type="int" value="5" locked="{user}"/></property></property></channel>')
    b.launch("hexconfd")
    wait(lambda:owner(bus,XFCONF))
    b.launch("hex-power-manager")
    wait(lambda:owner(bus,PM) and call(bus,PM,"GetControls",interface=STATUS)[0]["MaxBrightness"]==100)
    try:
        assert call(bus,PM,"SetBrightness","u",42,interface=STATUS)==(42,)
        assert failed(lambda:call(bus,PM,"SetBrightness","u",101,interface=STATUS))
        assert level.read_text().strip()=="42"
        preferences(b,bus,f)
        panel(b,bus,f,level)
    finally:
        f.close()
        bus.close_sync(None)


if __name__=="__main__":
    loop=GLib.MainLoop()
    thread=threading.Thread(target=loop.run,daemon=True)
    thread.start()
    with tempfile.TemporaryDirectory() as root:
        b=Buses(Path(root))
        try:
            exercise(b)
        finally:
            b.close()
            loop.quit()
            thread.join(2)
