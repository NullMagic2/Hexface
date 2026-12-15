#!/usr/bin/python3
"""PM49–54 on disposable Sway outputs, mock power hardware and two private buses."""
from test_services import (Buses, Fixtures, connect, wait, call, owner, set_value, stop,
                           INHIBIT, STATUS, XFCONF, PM, GLib, SAVER, V, battery, PWR, PREFIX)
from test_controls import backlights
from test_preferences import read
import os
import pwd
import json
import subprocess as sp
import tempfile
import threading
import time
from pathlib import Path


def sway(*args):
    return sp.check_output([os.environ["HEXTK_SWAYMSG"], "-r", *args], text=True)


def exercise(b):
    b.env.update(WAYLAND_DISPLAY=os.environ["WAYLAND_DISPLAY"], XDG_SESSION_TYPE="wayland")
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
    manager=b.launch("hex-power-manager")
    wait(lambda:owner(bus,PM) and call(bus,PM,"GetControls",interface=STATUS)[0]["MaxBrightness"]==100)
    path=b.root/"power.json"

    root=Path(os.environ['XDG_RUNTIME_DIR'])/"peer"
    peer=sp.Popen(["/usr/bin/python3","apps/hexface/tests/fixtures/wayland_input_peer.py",root],stdout=sp.PIPE,text=True)
    b.children.append(peer)
    assert peer.stdout.readline().strip()=="ready"
    def send(op,**kw):
        tmp=root/"next"
        tmp.write_text(json.dumps(dict(op=op,sequence=time.monotonic_ns(),**kw)))
        tmp.replace(root/"command.json")
        time.sleep(.1)

    def click(key,offset=(2,25)):
        state=read(path)
        x,y,w,h=wait(lambda:read(path).get("controls",{}).get(key))
        dx,dy=offset
        if state.get("popup"):
            dx+=state["popup"][0]
            dy+=state["popup"][1]
        for op in ["move","press","release"]:
            send(op,x=x+w//2+dx,y=y+h//2+dy)
        time.sleep(.2)
    try:
        sway("focus output HEADLESS-1")
        tool=b.launch("hex-power-manager-settings","--device-id",f.bat,"--status-file",str(path))
        wait(lambda:"page-Battery" in read(path).get("controls",{}),10)
        assert read(path)["device"]==f.bat
        f.devices[f.other]=battery(75)
        f.changed()
        wait(lambda:"device-"+f.other in read(path).get("controls",{}))
        assert b.launch("hex-power-manager-settings","--device-id="+f.other).wait(3)==0
        wait(lambda:read(path).get("device")==f.other)
        del f.devices[f.other]
        f.changed()
        wait(lambda:"no longer" in str(read(path).get("labels")))
        assert b.launch("hex-power-manager-settings","--device-id",f.other).wait(3)==0
        wait(lambda:read(path).get("device") is None and "no longer" in str(read(path).get("labels")))
        click("page-AC")
        prop=PREFIX+"brightness-on-ac"
        assert read(path)["widgets"]["number-"+prop]=="SpinButton"
        click("more-"+prop)
        click("apply-"+prop)
        wait(lambda:call(bus,XFCONF,"GetProperty","ss",PWR,prop)==(10,))
        click("number-"+prop)
        send("key",key=2)
        send("key",key=3)
        click("apply-"+prop)
        wait(lambda:call(bus,XFCONF,"GetProperty","ss",PWR,prop)==(12,))
        click("number-"+prop)
        for _ in range(5):
            send("key",key=3)  # 22222 > 3600
        send("key",key=28)
        wait(lambda:read(path)["values"]["number-"+prop]==3600)
        send("key",key=1)
        wait(lambda:read(path)["values"]["number-"+prop]==12)
        assert call(bus,XFCONF,"GetProperty","ss",PWR,prop)==(12,)
        click("number-"+prop)
        send("key",key=2)  # 1 < 9
        click("apply-"+prop)
        wait(lambda:call(bus,XFCONF,"GetProperty","ss",PWR,prop)==(9,))
        click("reset-"+prop)
        wait(lambda:not call(bus,XFCONF,"PropertyExists","ss",PWR,prop)[0])
        dim=PREFIX+"brightness-level-on-ac"
        scale="scale-"+dim
        assert read(path)["widgets"][scale]=="Scale"
        x,y,w,h=read(path)["controls"][scale]
        send("press",x=x+2+w//4,y=y+25+h//2)
        send("move",x=x+2+3*w//4,y=y+25+h//2)
        send("release",x=x+2+3*w//4,y=y+25+h//2)
        wait(lambda:read(path)["focus"]==scale and read(path)["values"][scale]==75)
        # Check visible native track, fill and thumb, in addition to the adjustment.
        import io
        from PIL import Image
        def assert_scale():
            pixels=Image.open(io.BytesIO(sp.check_output([os.environ["HEXTK_GRIM"],"-o","HEADLESS-1","-"]))).convert("RGB")
            row=[pixels.getpixel((x+2+i,y+25+h//2)) for i in range(w)]
            assert (20,85,147) in row and (190,205,221) in row, set(row)
            thumb=[i for i,c in enumerate(row) if c==(168,32,89)]
            assert thumb and abs(sum(thumb)/len(thumb)-(3*w//4))<=2,thumb
        assert_scale()
        send("key",key=106)
        wait(lambda:read(path)["values"][scale]==76)
        click("apply-"+dim)
        wait(lambda:call(bus,XFCONF,"GetProperty","ss",PWR,dim)==(76,))
        print("SpinButton bounds, Escape and Scale drag, arrow and persistence passed.",flush=True)
        click("page-Battery")
        wait(lambda:"apply-"+PREFIX+"critical-power-level" in read(path).get("controls",{}))
        f.up.close_sync(None)
        wait(lambda:"page-Battery" not in read(path).get("controls",{}))
        f.upower()
        wait(lambda:"page-Battery" in read(path).get("controls",{}))
        sway("move container to output HEADLESS-2")
        wait(lambda:read(path).get("scale")==180)
        stop(tool)
        print("Wayland settings, device activation, hotplug and Xfconf passed.",flush=True)
        sway("focus output HEADLESS-1")
        path=b.root/"saver.json"
        set_value(bus,"/saver/themes/list","av",[V("s","missing-theme")],SAVER)
        tool=b.launch("hex-screensaver-settings","--status-file",str(path))
        wait(lambda:"down" in read(path).get("controls",{}))
        for _ in range(4):
            if "preview" in read(path).get("controls",{}):
                break
            click("down")
        click("preview")
        wait(lambda:read(path).get("preview"))
        def frame():
            return sp.check_output([os.environ["HEXTK_GRIM"],"-o","HEADLESS-1","-t","ppm","-"])
        first=frame()
        time.sleep(.4)
        assert frame()!=first
        assert not owner(bus,"org.xfce.ScreenSaver")
        click("preview-stop")
        wait(lambda:read(path).get("preview") is False)
        click("theme-hexface-popsquares")
        wait(lambda:call(bus,XFCONF,"GetProperty","ss",SAVER,"/saver/themes/list")==(["hexface-popsquares"],))
        click("preview")
        wait(lambda:read(path).get("preview"))
        click("page-Floaters")
        count="/screensavers/floaters/count"
        click("more-"+count)
        click("apply-"+count)
        wait(lambda:call(bus,XFCONF,"GetProperty","ss",SAVER,count)==(6,))
        click("page-Slideshow")
        delay="/screensavers/slideshow/interval"
        click("more-"+delay)
        click("apply-"+delay)
        wait(lambda:call(bus,XFCONF,"GetProperty","ss",SAVER,delay)==(11,))
        click("reset-"+delay)
        wait(lambda:not call(bus,XFCONF,"PropertyExists","ss",SAVER,delay)[0])
        assert call(bus,XFCONF,"GetProperty","ss",SAVER,count)==(6,)
        click("page-Themes")
        for _ in range(5):
            if "preview-hexface-floaters" in read(path).get("controls",{}):
                break
            click("down")
        click("preview-hexface-floaters")
        wait(lambda:read(path).get("preview"))
        first=frame()
        time.sleep(.35)
        assert first!=frame()
        click("page-Lock")
        wait(lambda:"Locked" in str(read(path).get("labels")))
        assert not read(path)["preview"]
        assert "apply-/lock/saver-activation/delay" not in read(path)["controls"]
        toggle="toggle-/lock/sleep-activation"
        assert read(path)["widgets"][toggle]=="CheckButton"
        click(toggle)
        wait(lambda:read(path)["focus"]==toggle and not read(path)["values"][toggle])
        send("key",key=28)
        wait(lambda:read(path)["values"][toggle])
        send("key",key=28)
        wait(lambda:not read(path)["values"][toggle])
        click("apply-/lock/sleep-activation")
        wait(lambda:call(bus,XFCONF,"GetProperty","ss",SAVER,"/lock/sleep-activation")== (False,))
        stop(tool)
        print("Lock policy, live preview pixels and independent saver settings passed.",flush=True)
        path=b.root/"panel.json"
        tool=b.launch("hextk-desktop-session","--panel","--panel-output","HEADLESS-1","--status-file",str(path))
        def check(key):
            wait(lambda:key in read(path).get("controls",{}),10)
        check("indicator")
        assert "65%" in read(path)["labels"]
        send("move",x=600,y=301)
        send("axis",value=-10)
        wait(lambda:int(level.read_text())>90)
        cookie=call(bus,INHIBIT,"Inhibit","ss","NativeFixture","active")[0]
        click("indicator",(0,0))
        check("brightness")
        click("brightness",(0,0))
        wait(lambda:int(level.read_text())==50)
        send("key",key=106)
        wait(lambda:int(level.read_text())==51 and read(path)["values"]["brightness"]==51)
        click("profile-power-saver",(0,0))
        wait(lambda:f.profile=="power-saver")
        click("presentation",(0,0))
        wait(lambda:"End presentation mode" in read(path).get("labels",[]))
        click("down",(0,0))
        wait(lambda:"NativeFixture" in str(read(path).get("labels")))
        call(bus,INHIBIT,"UnInhibit","u",cookie)
        send("key",key=1)
        check("indicator")
        click("indicator",(0,0))
        check("presentation")
        click("presentation",(0,0))
        wait(lambda:"Enable presentation mode" in read(path).get("labels",[]))
        send("press",x=10,y=80)
        send("release",x=10,y=80)
        check("indicator")
        assert b.launch("hextk-desktop-session","--panel","--panel-output","HEADLESS-2").wait(3)==0
        wait(lambda:read(path).get("scale")==180)
        stop(manager)
        wait(lambda:read(path).get("controls")=={})
        b.launch("hex-power-manager")
        check("indicator")
        print("Indicator, scroll, slider, profiles, inhibitors, presentation and owner recovery passed.",flush=True)
        for op in ["move","press","release"]:
            send(op,x=500,y=380,width=533,height=400,output="HEADLESS-2")
        check("brightness")
        sway("output HEADLESS-2 disable")
        wait(lambda:read(path).get("scale")==120)
        check("indicator")
        detail=b.root/"detail.json"
        extra=b.launch("hex-power-manager-settings","--status-file",str(detail))
        wait(lambda:read(detail).get("page")=="General")
        click("indicator",(0,0))
        check("open-"+f.bat)
        click("open-"+f.bat,(0,0))
        wait(lambda:read(detail).get("device")==f.bat)
        check("indicator")
        stop(extra)
        print("Open menu output removal, fallback and device activation passed.",flush=True)
    except Exception:
        print("Last native view",read(path),flush=True)
        raise
    finally:
        f.close()
        bus.close_sync(None)


if __name__=="__main__":
    assert os.environ.get("HEXTK_WAYLAND_PRIVATE")=="1" and "DISPLAY" not in os.environ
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
