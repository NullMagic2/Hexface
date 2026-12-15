#!/usr/bin/python3
"""M08 live checks. Only operate inside disposable XDG, X11 and Wayland sessions."""
import io
import json
import os
from pathlib import Path
import secrets
import select
import subprocess as sp
import sys
import tempfile
import time
from contextlib import ExitStack
from gi.repository import Gio, GLib
from PIL import Image

sys.dont_write_bytecode = True
import test_service as f

home = Path.home()
status = home/"notifications.json"
peer = home/"runtime/peer"
seq = 0
f.Gio, f.GLib = Gio, GLib


def read(path=status):
    try:
        return json.loads(path.read_text())
    except (OSError, ValueError):
        return {}


def device(op, **args):
    global seq
    seq += 1
    tmp = peer/"next"
    tmp.write_text(json.dumps(dict(sequence=seq,op=op,**args)))
    tmp.replace(peer/"command.json")
    f.wait_for(lambda: read(peer/"status.json").get("command") == seq)
    time.sleep(.13)


def sway(*args):
    return sp.check_output([os.environ["HEXTK_SWAYMSG"], *args], text=True)


def views():
    return read().get("surfaces", [])


def frame():
    return next((v for v in views() if v["logical_size"][0] == 960*120//v["scale_120"]), {})


def point(op, target):
    view = frame()
    x,y,w,h = view["targets"][target]["bounds"]
    width,height = view["logical_size"]
    device(op, x=x+w//2,y=y+h//2,width=width,height=height)


def capture():
    return Image.open(io.BytesIO(sp.check_output([os.environ["HEXTK_GRIM"],"-o","HEADLESS-1","-"]))).convert("RGB")


def colors(background):
    css = home/".themes/Night/xfce-notify-4.0/gtk.css"
    css.parent.mkdir(parents=True, exist_ok=True)
    css.write_text(f"#XfceNotifyWindow {{background-color:#{background};}}\n"
                   f"#XfceNotifyWindow label {{color:#{background};}}\n"
                   "#XfceNotifyWindow button {background-color:#008844;}")


def native():
    assert "DISPLAY" not in os.environ
    sway("output","HEADLESS-2","position","960","0")
    sway("output","HEADLESS-1","mode","960x640")
    tool = Path(__file__).resolve().parents[1]/"apps/hexface/tests/fixtures/wayland_input_peer.py"
    colors("181818")
    icons = home/"data/icons/Fixture"
    (icons/"48x48/apps").mkdir(parents=True)
    (icons/"index.theme").write_text("[Icon Theme]\nName=Fixture\nComment=Test\nDirectories=48x48/apps\n[48x48/apps]\nSize=48\nType=Fixed\nContext=Applications\n")
    Image.new("RGBA",(48,48),(255,0,0,128)).save(icons/"48x48/apps/half.png")
    sp.run(["xfconf-query","-c","xsettings","-p","/Net/IconThemeName","-n","-t","string","-s","Fixture"],check=True)
    f.setting("theme","Night","string")
    f.setting("initial-opacity",1.0,"double")
    f.setting("show-notifications-on","all-monitors","string")
    f.setting("notify-location","top-left","string")
    with f.child([sys.executable,tool,peer],stdout=sp.PIPE,text=True) as input_peer:
        assert input_peer.stdout.readline().strip()=="ready"
        with f.child([f.EXE,"--status-file",status]) as daemon:
            try:
                f.wait_for(f.both)
                f.events=[]
                f.bus.signal_subscribe(None,f.PUBLIC,None,f.PUBLIC_PATH,None,Gio.DBusSignalFlags.NONE,
                    lambda conn,sender,path,iface,member,params: f.events.append((member,params.unpack())))
                actions=["open","Open"]
                ident=f.notify(icon="half",actions=actions)
                f.wait_for(lambda: len(views())==2 and len(frame().get("targets",[]))==3)
                assert read()["keyboard_focus"] is None
                for scale in [120,150,180,210,240]:
                    sway("output","HEADLESS-1","scale",str(scale/120))
                    f.wait_for(lambda: frame().get("scale_120")==scale and len(frame()["targets"])==3)
                    time.sleep(.22)
                    image=capture()
                    view=frame()
                    x,y,w,h=view["targets"][0]["bounds"]
                    def pixel(dx,dy):
                        return image.getpixel((round((x+dx)*image.width/view["logical_size"][0]),
                                               round((y+dy)*image.height/view["logical_size"][1])))
                    bg=pixel(3,8)
                    red=pixel(32,32)
                    assert max(bg)<45 and 110<red[0]<230 and red[1]<50,(scale,bg,red,image.size,view)
                    assert pixel(18,82)[1]>100, (scale,pixel(18,82))
                    assert any(min(pixel(dx,dy))>140 for dx in range(66,150) for dy in range(8,30)), "missing contrast"
                print("NT45/46 five fractional densities, translucent theme icon, text contrast and logical hit regions passed",flush=True)
                other=icons.with_name("Other")
                (other/"48x48/apps").mkdir(parents=True)
                (other/"index.theme").write_text((icons/"index.theme").read_text().replace("Fixture","Other"))
                Image.new("RGBA",(48,48),(0,0,255,128)).save(other/"48x48/apps/half.png")
                sp.run(["xfconf-query","-c","xsettings","-p","/Net/IconThemeName","-s","Other"],check=True)
                f.wait_for(lambda: capture().getpixel((80,80))[2]>110)
                colors("eeeeee")
                f.wait_for(lambda: min(capture().getpixel((24,30)))>180)
                point("press",1)
                assert f.notify(replace=ident,actions=actions,icon="half")==ident
                time.sleep(.4)
                point("release",1)
                assert len(views())==2
                point("press",1)
                point("release",1)
                f.wait_for(lambda: not views())
                f.expect_signal(ident,2)
                assert f.events.count(("ActionInvoked",(ident,"open")))==1,f.events
                print("NT48 two copies, stale replacement release and native pointer action passed",flush=True)
                ident=f.notify(actions=actions)
                f.wait_for(lambda: len(views())==2)
                sp.run([f.EXE,"--focus-latest"],check=True)
                f.wait_for(lambda: read().get("keyboard_focus"))
                time.sleep(.5)
                device("key",key=108)
                f.wait_for(lambda: read().get("keyboard_selection")==1)
                device("key",key=28)
                f.wait_for(lambda: not views() and not read().get("keyboard_focus"))
                f.expect_signal(ident,2)
                assert ("ActionInvoked",(ident,"open")) not in f.events
                ident=f.notify(actions=actions)
                f.wait_for(lambda: len(views())==2)
                sp.run([f.EXE,"--focus-latest"],check=True)
                f.wait_for(lambda: read().get("keyboard_focus"))
                f.close(ident)
                f.wait_for(lambda: not views() and not read().get("keyboard_focus"))
                print("NT44 explicit keyboard selection and dismissal passed",flush=True)
                for bg,fill,track in [("181818",(135,214,255),(80,100,124)),("eeeeee",(5,94,196),(179,191,209))]:
                    colors(bg)
                    ident=0
                    for percent in (0,50,100):
                        ident=f.notify(replace=ident,body="",hints={"value":GLib.Variant("i",percent)})
                        def matches():
                            if not views() or len(frame().get("targets",[]))!=2:
                                return False
                            x,y,w,_=frame()["targets"][1]["bounds"]
                            image=capture()
                            sx,sy=[a/b for a,b in zip(image.size,frame()["logical_size"])]
                            row=[image.getpixel((round((x+w*k)*sx),round((y-10)*sy))) for k in (.25,.75)]
                            return row==[fill if percent>k else track for k in (25,75)]
                        f.wait_for(matches)
                    point("press",1)
                    point("release",1)
                    f.expect_signal(ident,2)
                    f.wait_for(lambda: not views())
                    assert f.events.count(("NotificationClosed",(ident,2)))==1
                print("Native light and dark progress tracks and single dismissal passed",flush=True)
                bad=home/"bad.png"
                Image.new("RGBA",(48,48),(255,0,0,255)).save(bad,icc_profile=b"invalid ICC")
                ident=f.notify(icon=str(bad))
                f.wait_for(lambda: len(views())==2 and len(frame().get("targets",[]))==2)
                # Without an icon the first action follows the single body
                # line at 62 logical pixels, instead of the icon inset of 68.
                assert frame()["targets"][1]["bounds"][1]-frame()["targets"][0]["bounds"][1]==62
                print("NT45/46 live icon and theme switching and rejected profile fallback passed",flush=True)
                f.wait_for(lambda: len(views())==2)
                point("press",1)
                sway("output","HEADLESS-1","unplug")
                f.wait_for(lambda: len(views())==1)
                f.close(ident)
                f.wait_for(lambda: not views())
                f.call("Quit", path=f.PRIVATE_PATH, dest=f.PRIVATE, interface=f.PRIVATE)
                f.wait_for(lambda: not f.owns(f.PUBLIC) and not f.owns(f.PRIVATE))
                assert daemon.wait(6)==0
                print("NT48 output removal during a press, retirement and shutdown passed",flush=True)
            except Exception:
                print("Native state",daemon.poll(),read(),flush=True)
                raise


def provider(stack,display):
    env=dict(os.environ,DISPLAY=display)
    win=stack.enter_context(f.child(["xmessage","-title","Focus fixture","Own focus"],env=env))
    def search():
        return sp.run(["xdotool","search","--name","Focus fixture"],env=env,capture_output=True,text=True).stdout.strip()
    f.wait_for(search)
    xid=search()
    sp.run(["xdotool","windowfocus",xid],env=env,check=True)
    owner=stack.enter_context(f.child([f.EXE,"--display",display],env=env))
    f.wait_for(f.both)
    return owner,xid


def xwayland(stack):
    auth=home/"xauth"
    auth.touch(mode=0o600)
    secret=secrets.token_hex(16)
    def allow(name):
        sp.run(["xauth","-f",auth,"add",name,".",secret],check=True)
    allow(":0")
    server=stack.enter_context(f.child(["Xwayland","-displayfd","1","-auth",auth,"-nolisten","tcp","-geometry","800x600"],stdout=sp.PIPE,text=True))
    assert select.select([server.stdout],[],[],10)[0]
    display=":"+str(int(server.stdout.readline()))
    allow(display)
    os.environ.update(DISPLAY=display,XAUTHORITY=str(auth))


def accessible():
    address=f.call("GetAddress",dest="org.a11y.Bus",path="/org/a11y/bus",interface="org.a11y.Bus").unpack()[0]
    bus=Gio.DBusConnection.new_for_address_sync(address,Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT|Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,None,None)
    root="/org/a11y/atspi/accessible/root"
    acc="org.a11y.atspi.Accessible"
    def query(ref,method,args=None,interface=acc):
        return bus.call_sync(*ref,interface,method,args,None,Gio.DBusCallFlags.NONE,3000).unpack()[0]
    def apps():
        return query(("org.a11y.atspi.Registry",root),"GetChildren")
    announced=[]
    bus.signal_subscribe(None,"org.a11y.atspi.Event.Object","Announcement",None,None,
        Gio.DBusSignalFlags.NONE,lambda *args: announced.append(args[5].unpack()[3]))
    def received():
        GLib.MainContext.default().iteration(False)
        return announced
    def check():
        f.setting("notification-display-fields","icon-appname","string")
        f.notify(app="Mail",summary="Private subject",body="Private details",actions=["read","Private reply"])
        f.wait_for(lambda: apps())
        app=next(item for item in apps() if query(item,"GetRole")==75)
        f.wait_for(lambda:query(app,"GetChildren"))
        ref=query(app,"GetChildren")[0]
        assert query(ref,"GetRole")==101
        props=query(ref,"GetAll",GLib.Variant("(s)",(acc,)),"org.freedesktop.DBus.Properties")
        choices=query(ref,"GetActions",None,"org.a11y.atspi.Action")
        assert props["Name"]=="Mail" and "Private" not in str((props,choices)),(props,choices)
        f.wait_for(received)
        assert announced==["Mail"],announced
        assert choices[-1][0]=="Dismiss"
        assert query(ref,"DoAction",GLib.Variant("(i)",(len(choices)-1,)),"org.a11y.atspi.Action")
        f.wait_for(lambda:not query(app,"GetChildren"))
        print("NT44 external AT-SPI registry, role, redacted name, actions and dismissal passed",flush=True)
    return check


def x11(nested):
    with ExitStack() as stack:
        if nested:
            xwayland(stack)
        bridge=accessible() if not nested else None
        daemon,xid=provider(stack,os.environ["DISPLAY"])
        for mode in [False,True]:
            f.setting("compat/use-override-redirect-windows",mode)
            ident=f.notify(summary="Platform check",actions=["open","Open"])
            f.wait_for(lambda:f.window_id("Platform check"))
            win=f.window_id("Platform check")
            info=sp.check_output(["xwininfo","-id",win],text=True)
            assert "Override Redirect State: "+("yes" if mode else "no") in info,info
            assert sp.check_output(["xdotool","getwindowfocus"],text=True).strip()==xid
            sp.run([f.EXE,"--focus-latest"],check=True)
            f.wait_for(lambda:int(sp.check_output(["xdotool","getwindowfocus"]))==int(win,16))
            sp.run(["xdotool","key","Escape"],check=True)
            f.wait_for(lambda:not f.window_id("Platform check"))
            sp.run(["xdotool","windowfocus",xid],check=True)
        print("NT47", "XWayland" if nested else "X11", "both compatibility modes, explicit focus and Escape passed",flush=True)
        if bridge:
            bridge()
        f.quit_service()
        assert daemon.wait(6)==0


def main():
    if len(sys.argv)==2:
        with tempfile.TemporaryDirectory(prefix="hexface-platform-") as tmp:
            env=dict(HOME=tmp,PATH=os.environ["PATH"],LC_ALL="C.UTF-8",XDG_RUNTIME_DIR=tmp,
                     XDG_DATA_HOME=tmp+"/data",XDG_CONFIG_HOME=tmp+"/config",XDG_CACHE_HOME=tmp+"/cache",
                     XDG_CURRENT_DESKTOP="Hexface:XFCE",LP_NUM_THREADS="2")
            sp.run(["xvfb-run","-a","-s","-screen 0 1280x800x24 -nolisten tcp","dbus-run-session",
                    "--",sys.executable,__file__,f.EXE,"--private",tmp],env=env,timeout=85,check=True)
        return
    f.bus=Gio.bus_get_sync(Gio.BusType.SESSION)
    if sys.argv[2]=="--private":
        assert sys.argv[3]==os.environ["HOME"]==os.environ["XDG_RUNTIME_DIR"] and "WAYLAND_DISPLAY" not in os.environ
        x11(False)
        return
    assert home.name.startswith("hextk-private-wayland-") and "DISPLAY" not in os.environ and os.environ["HEXTK_WAYLAND_PRIVATE"]=="1"
    executable=next(Path("/usr/lib").glob("*/xfce4/xfconf/xfconfd"))
    with f.child([executable]):
        f.wait_for(lambda:f.owns("org.xfce.Xfconf"))
        if sys.argv[2]=="--xwayland":
            x11(True)
        else:
            assert sys.argv[2]=="--wayland"
            native()


if __name__=="__main__":
    main()
