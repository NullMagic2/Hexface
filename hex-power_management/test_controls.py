#!/usr/bin/python3
"""Power controls on private buses with a disposable software X server."""
from test_services import (Buses,Fixtures,connect,wait,call,owner,set_value,failed,stop,
                           INHIBIT,STATUS,XFCONF,PM,GLib)
from pathlib import Path
import os
import ctypes
import socket
import struct
import subprocess as sp
import tempfile
import threading
import time


def controls(bus):
    return call(bus,PM,"GetControls",interface=STATUS)[0]


def backlights(buses):
    root=buses.root/"sys"
    for name,kind,maximum in [("bad","firmware",0),("screen","platform",100),("raw","raw",200)]:
        path=root/"class/backlight"/name
        path.mkdir(parents=True)
        for attr,value in [("brightness",90),("max_brightness",maximum),("type",kind)]:
            (path/attr).write_text(str(value))
    switch=root/"module/video/parameters/brightness_switch_enabled"
    switch.parent.mkdir(parents=True)
    switch.write_text("1")
    return root/"class/backlight/screen/brightness",switch


def lighting(bus,f,level):
    def step(action):
        return call(bus,PM,"StepBrightness","s",action,interface=STATUS)[0]
    assert controls(bus)["MaxBrightness"]==100
    assert step("up")==100 and step("down")==90
    assert f.notices[-1][6]["value"]==90 and f.notices[-1][1]==1
    assert step("keyboard-cycle")==1 and step("keyboard-cycle")==0
    assert step("keyboard-up")==1 and step("keyboard-down")==0
    f.kmax=0
    assert failed(lambda:step("keyboard-up"))
    f.kmax=1
    set_value(bus,"show-brightness-popup","b",False)
    n=len(f.notices)
    time.sleep(.2)
    assert step("up")==100 and len(f.notices)==n
    assert failed(lambda:step("other"))
    level.chmod(0o444)
    assert failed(lambda:step("down"))
    level.chmod(0o644)
    level.parent.rename((level.parent.parent.parent/"gone"))
    assert failed(lambda:step("up"))
    wait(lambda:controls(bus)["MaxBrightness"]==200)
    (level.parent.parent.parent/"gone").rename(level.parent)
    wait(lambda:controls(bus)["MaxBrightness"]==100)
    assert step("down")==90


def x11(buses,bus,f):
    level,switch=backlights(buses)
    server=sp.Popen(["Xvfb","-displayfd","1","-screen","0","800x600x24","-noreset","-nolisten","tcp",
                     "-extension","GLX","-extension","DPMS"],env=buses.env,stdout=sp.PIPE,text=True)
    buses.children.append(server)
    number=server.stdout.readline().strip()
    assert number.isdecimal()
    buses.env["DISPLAY"]=":"+number
    def run(*args):
        return sp.check_output(args,env=buses.env,text=True)
    run("xset","s","137","93")
    # A competing client owns the power key. Other controls must still work.
    x=ctypes.CDLL("libX11.so.6")
    x.XOpenDisplay.restype=ctypes.c_void_p
    x.XDefaultRootWindow.restype=ctypes.c_ulong
    handle=ctypes.c_void_p(x.XOpenDisplay(buses.env["DISPLAY"].encode()))
    assert handle
    code=x.XKeysymToKeycode(handle,0x1008ff2a)
    assert code
    x.XGrabKey(handle,code,0x8000,x.XDefaultRootWindow(handle),0,1,1)
    x.XSync(handle,0)
    daemon=buses.launch("hex-power-manager")
    wait(lambda:owner(bus,PM))
    status=controls(bus)
    print(status,flush=True)
    assert status["Backend"]=="x11" and status["IdleSupported"] and not status["PowerSupported"]
    assert status["BrightnessKeys"] and switch.read_text().strip()=="0"
    assert call(bus,PM,"GetConfig")[0]["power-button"]=="FALSE"
    assert not any("handle-power-key" in lease for lease,_ in f.leases)
    x.XCloseDisplay(handle)
    wait(lambda:call(bus,PM,"GetConfig")[0]["power-button"]=="TRUE")
    lighting(bus,f,level)
    run("xdotool","key","XF86MonBrightnessDown")
    wait(lambda:level.read_text().strip()=="80")
    level.write_text("70")
    run("xdotool","key","XF86MonBrightnessDown")
    time.sleep(.3)
    assert int(level.read_text())==70
    run("xdotool","keydown","XF86MonBrightnessUp")
    wait(lambda:level.read_text().strip()=="80")
    set_value(bus,"handle-brightness-keys","b",False)
    wait(lambda:switch.read_text().strip()=="1")
    set_value(bus,"handle-brightness-keys","b",True)
    wait(lambda:switch.read_text().strip()=="0")
    run("xdotool","keyup","XF86MonBrightnessUp")
    assert int(level.read_text())==80
    set_value(bus,"sleep-button-action","u",1)
    wait(lambda:call(bus,PM,"GetConfig")[0]["sleep-button"]=="TRUE")
    assert any("handle-suspend-key" in lease for lease,_ in f.leases)
    run("xdotool","keydown","XF86Sleep")
    wait(lambda:f.actions==["Suspend"])
    set_value(bus,"logind-handle-suspend-key","b",True)
    wait(lambda:call(bus,PM,"GetConfig")[0]["sleep-button"]=="FALSE")
    set_value(bus,"logind-handle-suspend-key","b",False)
    wait(lambda:call(bus,PM,"GetConfig")[0]["sleep-button"]=="TRUE")
    run("xdotool","keyup","XF86Sleep")
    assert f.actions==["Suspend"]
    f.actions.clear()
    set_value(bus,"brightness-on-ac","u",10)
    set_value(bus,"brightness-level-on-ac","u",30)
    run("xdotool","mousemove","100","100")
    wait(lambda:level.read_text().strip()=="30",13)
    cookie=call(bus,INHIBIT,"Inhibit","ss","test","pause")[0]
    wait(lambda:level.read_text().strip()=="80")
    call(bus,INHIBIT,"UnInhibit","u",cookie)
    wait(lambda:level.read_text().strip()=="30")
    f.ac=False
    f.changed()
    wait(lambda:level.read_text().strip()=="80")
    f.ac=True
    f.changed()
    wait(lambda:level.read_text().strip()=="30")
    level.write_text("62")
    run("xdotool","mousemove","200","200")
    wait(lambda:controls(bus)["IdleThreshold"]==0)
    assert int(level.read_text())==62
    stop(daemon)
    assert daemon.returncode==0 and switch.read_text().strip()=="1"
    assert "timeout:  137" in run("xset","q")
    stop(server)
    del buses.env["DISPLAY"]
    print("Backlights, keys, logind leases, XSync reset and X11 restoration passed.",flush=True)


def lid_and_outputs(buses,bus,f):
    # Compositor fixture with explicit connector names and hotplug events.
    def packet(obj,op,payload):
        return struct.pack("=II",obj,((8+len(payload))<<16)|op)+payload
    def integer(value):
        return struct.pack("=I",value)
    def string(name):
        raw=name.encode()+bytes(1)
        return integer(len(raw))+raw+bytes(-len(raw)%4)
    def announce(name):
        return packet(2,0,integer(name)+string("wl_output")+integer(4))
    def output_count(n):
        return wait(lambda:len(controls(bus)["Outputs"])==n)
    def lid(closed):
        f.lid=closed
        f.changed()
        time.sleep(.35)
    set_value(bus,"lid-action-on-ac","u",2)
    set_value(bus,"lid-action-on-battery","u",1)
    buses.env["WAYLAND_DISPLAY"]=str(buses.root/"wayland-test")
    with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as listener:
        listener.bind(buses.env["WAYLAND_DISPLAY"])
        listener.listen()
        listener.settimeout(5)
        daemon=buses.launch("hex-power-manager")
        peer,_=listener.accept()
        with peer:
            peer.settimeout(3)
            assert peer.recv(12,socket.MSG_WAITALL)==packet(1,1,integer(2))
            peer.sendall(announce(20)+announce(21))
            output_count(2)
            peer.sendall(packet(3,4,string("eDP-1"))+packet(4,4,string("HDMI-A-1")))
            wait(lambda:all(o["Name"] for o in controls(bus)["Outputs"]))
            assert not controls(bus)["IdleSupported"]
            wait(lambda:any("handle-lid-switch" in key for key,_ in f.leases))
            lid(True)
            assert not f.actions
            peer.sendall(packet(2,1,integer(21)))
            output_count(1)
            wait(lambda:f.actions==["Hibernate"])
            f.ac=False
            f.changed()
            lid(False)
            assert f.actions==["Hibernate"]
            lid(True)
            wait(lambda:f.actions==["Hibernate","Suspend"])
            lid(False)
            set_value(bus,"logind-handle-lid-switch","b",True)
            time.sleep(.3)
            lid(True)
            assert f.actions==["Hibernate","Suspend"]
            stop(daemon)
            assert daemon.returncode==0
    print("Docked close, unplug, battery reclose and logind delegation passed.",flush=True)


def exercise(buses):
    bus=connect(buses.session)
    f=Fixtures(buses)
    f.locker()
    buses.launch("hexconfd")
    wait(lambda:owner(bus,XFCONF))
    try:
        x11(buses,bus,f)
        lid_and_outputs(buses,bus,f)
    finally:
        f.close()
        bus.close_sync(None)


if __name__=="__main__":
    loop=GLib.MainLoop()
    thread=threading.Thread(target=loop.run,daemon=True)
    thread.start()
    with tempfile.TemporaryDirectory() as directory:
        buses=Buses(Path(directory))
        try:
            exercise(buses)
        finally:
            buses.close()
            loop.quit()
            thread.join(2)
