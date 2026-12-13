#!/usr/bin/python3
"""PM25–PM31 in a private session. No host bus, display, locker or settings."""
from test_services import (Buses,Fixtures,connect,wait,call,owner,set_value,failed,stop,
    INHIBIT,STATUS,XFCONF,PM,GLib,PATHS,SAVER,BIN,V,claim,register,policy)
import ctypes
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import threading
import time
import xml.etree.ElementTree as ET

SERVICE="org.xfce.ScreenSaver"
PATHS[SERVICE]="/org/xfce/ScreenSaver"
def status(bus):
    return call(bus,SERVICE,"GetStatus",interface="org.hexface.ScreenSaver.Status")[0]


def start(buses,wayland):
    if wayland:
        assert os.environ.get("HEXTK_WAYLAND_PRIVATE")=="1"
        buses.env["WAYLAND_DISPLAY"]=os.environ["WAYLAND_DISPLAY"]
    else:
        x=sp.Popen(["Xvfb","-displayfd","1","-screen","0","800x600x24","-noreset","-nolisten","tcp",
                    "-extension","GLX"],env=buses.env,stdout=sp.PIPE,text=True)
        buses.children.append(x)
        number=x.stdout.readline().strip()
        assert number.isdecimal()
        buses.env["DISPLAY"]=":"+number
    bus=connect(buses.session)
    f=Fixtures(buses)
    buses.launch("hexconfd")
    wait(lambda:owner(bus,XFCONF))
    set_value(bus,"/saver/idle-activation/delay","i",1,SAVER)
    daemon=buses.launch("hex-screensaver")
    wait(lambda:owner(bus,SERVICE))
    wait(lambda:status(bus)["SettingsCurrent"] and status(bus)["IdleSupported"])
    return bus,f,daemon


def contracts(buses,bus):
    def cli(*args):
        return sp.check_output([BIN/"hex-screensaver-command",*args],env=buses.env,text=True,timeout=4)
    first=owner(bus,SERVICE)
    assert buses.launch("hex-screensaver").wait(5)!=0 and owner(bus,SERVICE)==first
    xml=ET.fromstring(call(bus,SERVICE,"Introspect",interface="org.freedesktop.DBus.Introspectable")[0])
    assert len(xml.findall(f"./interface[@name='{SERVICE}']/method"))==13
    assert "inactive" in cli("--query")
    assert failed(lambda:call(bus,SERVICE,"SetActive","s","bad")).endswith("InvalidArgs")
    assert failed(lambda:call(bus,SERVICE,"Lock"))
    assert not call(bus,SERVICE,"GetActive")[0]
    cli("-a")
    wait(lambda:call(bus,SERVICE,"GetActive")[0])
    time.sleep(1.1)
    assert call(bus,SERVICE,"GetActiveTime")[0]>=1
    assert "seconds" in cli("--time")
    cli("--poke")
    assert not call(bus,SERVICE,"GetActive")[0]
    c=buses.launch("hex-screensaver-command","--inhibit","--application-name","Movie","--reason","Playing")
    wait(lambda:"Movie" in str(call(bus,SERVICE,"GetInhibitors")))
    stop(c)
    wait(lambda:not call(bus,SERVICE,"GetInhibitors")[0])
    print("Command, duplicate instance, lock refusal and activity passed.",flush=True)


def cookies_and_presentation(buses,bus):
    power=buses.launch("hex-power-manager")
    wait(lambda:owner(bus,PM))
    a,b=connect(buses.session),connect(buses.session)
    tokens=[call(a,SERVICE,"Inhibit","ss",n,"play")[0] for n in ("one","two")]
    t=call(b,SERVICE,"Throttle","ss","three","slow")[0]
    assert len(call(bus,SERVICE,"GetInhibitors")[0])==2
    assert failed(lambda:call(b,SERVICE,"UnInhibit","u",tokens[0]))
    assert failed(lambda:call(b,SERVICE,"UnInhibit","u",t))
    wait(lambda:call(bus,INHIBIT,"HasInhibit")[0])
    call(bus,PM,"SetPresentation","b",True,interface=STATUS)
    wait(lambda:status(bus)["Presentation"] and policy(bus)["Presentation"])
    a.close_sync(None)
    wait(lambda:not call(bus,SERVICE,"GetInhibitors")[0])
    assert status(bus)["Throttled"] and status(bus)["Presentation"]
    hold=call(bus,INHIBIT,"Inhibit","ss","another","keep")[0]
    call(bus,PM,"SetPresentation","b",False,interface=STATUS)
    wait(lambda:not status(bus)["Presentation"] and not policy(bus)["Presentation"])
    assert call(bus,INHIBIT,"GetInhibitors")[0]==["another"]
    call(bus,INHIBIT,"UnInhibit","u",hold)
    b.close_sync(None)
    wait(lambda:not status(bus)["Throttled"])
    stop(power)
    print("Independent cookies, owner cleanup and presentation passed.",flush=True)


def pixels(buses,wayland):
    if wayland:
        grim=os.environ["HEXTK_GRIM"]
        ppm=sp.check_output([grim,"-o","HEADLESS-1","-t","ppm","-"],timeout=3)
        return ppm.split(b"\n",3)[3]
    return sp.check_output(["xwd","-silent","-root"],env=buses.env,timeout=3)[-800*600*4:]


def themes(buses,bus,daemon,wayland):
    def choose(name):
        set_value(bus,"/saver/themes/list","av",[V("s",name)],SAVER)
    choose("hexface-popsquares")
    set_value(bus,"/saver/mode","i",2,SAVER)
    call(bus,SERVICE,"SetActive","b",True)
    expected=2 if wayland else 1
    wait(lambda:status(bus)["Jobs"]==expected)
    time.sleep(.6)
    assert status(bus)["Jobs"]==expected
    first=pixels(buses,wayland)
    assert any(first)
    wait(lambda:pixels(buses,wayland)!=first)
    cookie=call(bus,SERVICE,"Throttle","ss","player","pause")[0]
    wait(lambda:status(bus)["Jobs"]==0)
    wait(lambda:not any(pixels(buses,wayland)))
    call(bus,SERVICE,"Cycle")
    assert status(bus)["Jobs"]==0 and call(bus,SERVICE,"GetActive")[0]
    call(bus,SERVICE,"UnThrottle","u",cookie)
    wait(lambda:status(bus)["Jobs"]==expected)
    children=Path(f"/proc/{daemon.pid}/task/{daemon.pid}/children")
    child=int(children.read_text().split()[0])
    assert b"--popsquares" in Path(f"/proc/{child}/cmdline").read_bytes()
    os.kill(child,15)
    wait(lambda:status(bus)["Jobs"]==expected-1)
    assert call(bus,SERVICE,"GetActive")[0]
    call(bus,SERVICE,"Cycle")
    wait(lambda:status(bus)["Jobs"]==expected)
    choose("missing-engine")
    wait(lambda:status(bus)["Theme"]=="" and not status(bus)["Jobs"])
    assert call(bus,SERVICE,"GetActive")[0]
    call(bus,SERVICE,"SetActive","b",False)
    assert not children.read_text().strip()
    choose("hexface-popsquares")
    for _ in range(6):
        call(bus,SERVICE,"SetActive","b",True)
        wait(lambda:status(bus)["Jobs"]==expected)
        call(bus,SERVICE,"SetActive","b",False)
        assert not children.read_text().strip()
        assert status(bus)["IdleSupported"]
    print("Output jobs, throttle, crash, cycle and missing theme passed.",flush=True)


def sample_pictures(folder):
    import zlib
    import struct
    folder.mkdir()
    def chunk(tag,data):
        return struct.pack(">I",len(data))+tag+data+struct.pack(">I",zlib.crc32(tag+data))
    for name,w,h,color in [("1.png",5,10,bytes([243,16,13])),("2.png",10,5,bytes([15,207,74]))]:
        header=struct.pack(">IIBBBBB",w,h,8,2,0,0,0)
        rows=(bytes([0])+color*w)*h
        (folder/name).write_bytes(bytes.fromhex("89504e470d0a1a0a")+chunk(b"IHDR",header)+
            chunk(b"IDAT",zlib.compress(rows))+chunk(b"IEND",b""))
    (folder/"0.png").write_bytes(b"broken")
    with (folder/"large.jpg").open("wb") as oversized:
        oversized.truncate(26*1024*1024)


def bundled(buses,bus,wayland):
    folder=buses.root/"Slide pictures"
    sample_pictures(folder)
    def choose(name):
        set_value(bus,"/saver/themes/list","av",[V("s",name)],SAVER)
    def color():
        content=pixels(buses,wayland)
        offset=len(content)//2+(320*3 if wayland else 400*4)
        return content[offset:offset+3]
    def red():
        return color()==(bytes([243,16,13]) if wayland else bytes([13,16,243]))
    def green():
        return color()==(bytes([15,207,74]) if wayland else bytes([74,207,15]))
    set_value(bus,"/screensavers/floaters/image","s",str(folder/"1.png"),SAVER)
    set_value(bus,"/screensavers/floaters/count","i",3,SAVER)
    set_value(bus,"/screensavers/slideshow/folder","s",str(folder),SAVER)
    set_value(bus,"/screensavers/slideshow/interval","i",1,SAVER)
    choose("hexface-floaters")
    call(bus,SERVICE,"SetActive","b",True)
    wait(lambda:status(bus)["Theme"]=="hexface-floaters")
    pattern=bytes([243,16,13]) if wayland else bytes([13,16,243])
    wait(lambda:pattern in pixels(buses,wayland))
    frame=pixels(buses,wayland)
    wait(lambda:frame!=pixels(buses,wayland))
    choose("hexface-slideshow")
    wait(red,10)
    wait(green,10)
    folder.rename(buses.root/"removed")
    wait(lambda:color()==bytes(3))
    assert call(bus,SERVICE,"GetActive")[0]
    choose("hexface-popsquares")
    wait(lambda:status(bus)["Theme"]=="hexface-popsquares")
    call(bus,SERVICE,"SetActive","b",False)
    print("Floaters motion, portrait and landscape slideshow, bad inputs and folder removal passed.",flush=True)


def delegation(buses,bus):
    name="org.freedesktop.ScreenSaver"
    provider=connect(buses.session)
    locked=[False]
    def handle(path,member,args):
        if member=="Lock":
            locked[0]=True
            return V("()",())
        return V("(b)",(locked[0],))
    register(provider,"/org/freedesktop/ScreenSaver",name,[("Lock",[],[]),("GetActive",[],["b"])],handle)
    claim(provider,name)
    set_value(bus,"/lock/saver-activation/delay","i",1,SAVER)
    wait(lambda:status(bus)["LockGrace"]==60)
    call(bus,SERVICE,"SetActive","b",True)
    time.sleep(0.25)
    assert not locked[0] and status(bus)["LockState"]=="saver"
    call(bus,SERVICE,"SimulateUserActivity")
    assert status(bus)["LockState"]=="inactive"
    call(bus,SERVICE,"SetActive","b",True)
    call(bus,SERVICE,"Lock")
    assert locked[0] and status(bus)["Delegated"]
    call(bus,SERVICE,"SetActive","b",False)
    assert call(bus,SERVICE,"GetActive")[0]
    locked[0]=False
    wait(lambda:not call(bus,SERVICE,"GetActive")[0])
    provider.close_sync(None)
    print("Independent locker handoff and release passed.",flush=True)


def rotation(bus,daemon,expected):
    children=Path(f"/proc/{daemon.pid}/task/{daemon.pid}/children")
    def ids():
        return set(children.read_text().split())
    set_value(bus,"/saver/themes/list","av",[V("s","missing"),V("s","hexface-popsquares")],SAVER)
    set_value(bus,"/saver/themes/cycle-delay","i",1,SAVER)
    set_value(bus,"/saver/mode","i",1,SAVER)
    call(bus,SERVICE,"SetActive","b",True)
    wait(lambda:status(bus)["Jobs"]==expected)
    original=ids()
    assert len(original)==expected
    time.sleep(58)
    assert ids()==original
    wait(lambda:len(ids())==expected and ids().isdisjoint(original),7)
    call(bus,SERVICE,"SetActive","b",False)
    assert not ids()
    time.sleep(.3)
    assert status(bus)["IdleSupported"]
    print("Automatic rotation and timer cleanup passed.",flush=True)


def countdown(buses,bus,wayland):
    if not wayland:
        x=ctypes.CDLL("libX11.so.6")
        x.XOpenDisplay.restype=ctypes.c_void_p
        h=ctypes.c_void_p(x.XOpenDisplay(buses.env["DISPLAY"].encode()))
        assert h
        root=x.XDefaultRootWindow(h)
        focus=x.XCreateSimpleWindow(h,root,0,0,200,100,0,0,0)
        atom=lambda name:x.XInternAtom(h,name,0)
        def fullscreen(enabled):
            x.XChangeProperty(h,root,atom(b"_NET_ACTIVE_WINDOW"),33,32,0,ctypes.byref(ctypes.c_ulong(focus)),1)
            x.XChangeProperty(h,focus,atom(b"_NET_WM_STATE"),4,32,0,
                    ctypes.byref(ctypes.c_ulong(atom(b"_NET_WM_STATE_FULLSCREEN"))),int(enabled))
            x.XSync(h,0)
        fullscreen(True)
        wait(lambda:status(bus)["Fullscreen"])
        time.sleep(61)
        assert not call(bus,SERVICE,"GetActive")[0]
        fullscreen(False)
        wait(lambda:not status(bus)["Fullscreen"])
        assert not call(bus,SERVICE,"GetActive")[0]
    wait(lambda:call(bus,SERVICE,"GetActive")[0],66)
    if not wayland:
        sp.check_call(["xdotool","mousemove","177","88"],env=buses.env)
        x.XCloseDisplay(h)
    else:
        sp.check_call([os.environ["HEXTK_SWAYMSG"],"seat","seat0","cursor","move","10","10"])
    wait(lambda:not call(bus,SERVICE,"GetActive")[0])
    print("Idle deadline and real activity passed.",flush=True)


def exercise(buses,wayland):
    if Path("/etc/pam.d/hexface-screensaver").exists():
        raise RuntimeError("Use a disposable fixture without a deployed Hexface PAM policy")
    bus,f,daemon=start(buses,wayland)
    try:
        if "--rotate" in sys.argv:
            rotation(bus,daemon,2 if wayland else 1)
        elif "--countdown" in sys.argv:
            countdown(buses,bus,wayland)
        else:
            contracts(buses,bus)
            cookies_and_presentation(buses,bus)
            themes(buses,bus,daemon,wayland)
            bundled(buses,bus,wayland)
            delegation(buses,bus)
        sp.check_call([BIN/"hex-screensaver-command","--exit"],env=buses.env)
        assert daemon.wait(5)==0
    finally:
        stop(daemon)
        f.close()
        bus.close_sync(None)


if __name__=="__main__":
    loop=GLib.MainLoop()
    thread=threading.Thread(target=loop.run,daemon=True)
    thread.start()
    with tempfile.TemporaryDirectory() as directory:
        buses=Buses(Path(directory))
        try:
            exercise(buses,"--wayland" in sys.argv)
        finally:
            buses.close()
            loop.quit()
            thread.join(2)
