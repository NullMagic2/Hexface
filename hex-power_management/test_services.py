#!/usr/bin/python3
"""PM01–PM24 against private session/system buses. No host actions or settings."""
from pathlib import Path
import os
import pwd
import subprocess as sp
import sys
import tempfile
import threading
import time
import xml.etree.ElementTree as ET
from gi.repository import Gio, GLib

V = GLib.Variant
BIN = Path(sys.argv[1] if len(sys.argv)>1 else "target/debug").resolve()
DB = "org.freedesktop.DBus"
PROPS = DB+".Properties"
PM = "org.xfce.PowerManager"
FDO = "org.freedesktop.PowerManagement"
INHIBIT = FDO+".Inhibit"
XFCONF = "org.xfce.Xfconf"
LOGIN = "org.freedesktop.login1"
SESSION = "org.xfce.SessionManager"
UP = "org.freedesktop.UPower"
PP = "net.hadess.PowerProfiles"
NOTIFY = "org.freedesktop.Notifications"
ROOT = "/org/freedesktop/UPower"
PATHS = {PM:"/org/xfce/PowerManager",FDO:"/org/freedesktop/PowerManagement",
         INHIBIT:"/org/freedesktop/PowerManagement/Inhibit",XFCONF:"/org/xfce/Xfconf",
         SESSION:"/org/xfce/SessionManager",LOGIN:"/org/freedesktop/login1",
         DB:"/org/freedesktop/DBus",NOTIFY:"/org/freedesktop/Notifications",PP:"/net/hadess/PowerProfiles"}
INTERFACES = {PM:"org.xfce.Power.Manager",SESSION:"org.xfce.Session.Manager",LOGIN:LOGIN+".Manager"}
STATUS="org.hexface.Power.Status"
PWR="xfce4-power-manager"
PREFIX="/"+PWR+"/"
SAVER="xfce4-screensaver"


def connect(address):
    flags=Gio.DBusConnectionFlags
    bus=Gio.DBusConnection.new_for_address_sync(address,flags.AUTHENTICATION_CLIENT|flags.MESSAGE_BUS_CONNECTION)
    bus.set_exit_on_close(False)
    return bus


def call(bus,name,member,sig="",*args,interface=None):
    return bus.call_sync(FDO if name==INHIBIT else name,PATHS[name],interface or INTERFACES.get(name,name),
                         member,V("("+sig+")",args),None,Gio.DBusCallFlags.NO_AUTO_START,5000).unpack()


def failed(fn):
    try:
        fn()
    except GLib.Error as e:
        return Gio.DBusError.get_remote_error(e)
    raise AssertionError("call unexpectedly succeeded")


def owner(bus,name):
    try:
        return call(bus,DB,"GetNameOwner","s",name)[0]
    except GLib.Error as e:
        if Gio.DBusError.get_remote_error(e)==DB+".Error.NameHasNoOwner":
            return None
        raise


def claim(bus,name):
    assert call(bus,DB,"RequestName","su",name,4)==(1,)


def wait(fn,seconds=6):
    end=time.monotonic()+seconds
    while time.monotonic()<end:
        try:
            value=fn()
            if value:
                return value
        except GLib.Error:
            pass
        time.sleep(.03)
    raise AssertionError("timeout: "+str(fn.__code__.co_firstlineno))


def stop(p):
    if p.poll() is None:
        p.terminate()
        try:
            p.wait(5)
        except sp.TimeoutExpired:
            p.kill()
            p.wait()


class Buses:
    def __init__(self,root):
        self.root=root
        self.children=[]
        self.env=dict(HOME=str(root),XDG_CONFIG_HOME=str(root/"user"),XDG_CONFIG_DIRS=str(root/"system"),
                      HEXFACE_POWER_SYSFS=str(root/"sys"),PATH="/usr/bin:/bin",XDG_RUNTIME_DIR=str(root),LC_ALL="C.UTF-8")
        self.session=self.start_bus("session")
        self.system=self.start_bus("system")
        self.env.update(DBUS_SESSION_BUS_ADDRESS=self.session,DBUS_SYSTEM_BUS_ADDRESS=self.system)

    def start_bus(self,name):
        address="unix:path="+str(self.root/(name+".sock"))
        cfg=self.root/(name+".conf")
        cfg.write_text(f"""<busconfig><type>session</type><listen>{address}</listen><auth>EXTERNAL</auth>
         <policy context="default"><allow own="*"/><allow send_destination="*"/><allow receive_sender="*"/></policy></busconfig>""")
        p=sp.Popen(["dbus-daemon","--config-file="+str(cfg),"--nofork","--print-address=1"],env=self.env,
                   stdout=sp.PIPE,text=True)
        self.children.append(p)
        assert p.stdout.readline().startswith(address)
        if name=="system":
            self.system_bus=p
        return address

    def launch(self,cmd,*args):
        p=sp.Popen([BIN/cmd,*args],env=self.env)
        self.children.append(p)
        return p

    def close(self):
        for child in self.children[::-1]:
            stop(child)


def register(bus,path,interface,methods,handler):
    xml=f'<node><interface name="{interface}">'
    for name,inputs,outputs in methods:
        xml+=f'<method name="{name}">'
        for direction,types in [("in",inputs),("out",outputs)]:
            for sig in types:
                xml+=f'<arg direction="{direction}" type="{sig}"/>'
        xml+='</method>'
    info=Gio.DBusNodeInfo.new_for_xml(xml+"</interface></node>")
    def invoke(conn,sender,path,iface,method,args,request):
        try:
            result=handler(path,method,args.unpack())
            if isinstance(result,tuple):
                request.return_value_with_unix_fd_list(*result)
            else:
                request.return_value(result)
        except Exception as e:
            request.return_dbus_error(DB+".Error.Failed",str(e))
    bus.register_object(path,info.interfaces[0],invoke,None,None)


def battery(percent,kind=2,state=2):
    return {"Type":V("u",kind),"IsPresent":V("b",True),"PowerSupply":V("b",kind in (2,3)),
            "Percentage":V("d",percent),"State":V("u",state),"TimeToEmpty":V("x",3720),
            "TimeToFull":V("x",1500)}


class Fixtures:
    def __init__(self,buses):
        self.buses=buses
        self.actions=[]
        self.lid=False
        self.active=True
        self.leases=[]
        self.keyboard=0
        self.kmax=1
        self.allow=True
        self.permission="yes"
        self.revoke=False
        self.notices=[]
        self.closed=[]
        self.profile="balanced"
        self.offered=["balanced","power-saver","performance"]
        self.inhibited=""
        self.writes=[]
        self.deny=False
        self.ac=True
        self.bat=ROOT+"/devices/BAT0"
        self.other=ROOT+"/devices/BAT1"
        self.mouse=ROOT+"/devices/mouse1"
        self.devices={self.bat:battery(65)}
        self.race=False
        self.connections=[]
        self.session=connect(buses.session)
        self.connections.append(self.session)
        for name in [SESSION,NOTIFY]:
            claim(self.session,name)
        methods=[("Can"+op,[],["b"]) for op in ["Shutdown","Restart","Suspend","Hibernate","HybridSleep"]]
        methods+=[(op,["b"] if op in ["Shutdown","Restart"] else [],[]) for op in ["Shutdown","Restart","Suspend","Hibernate","HybridSleep"]]
        register(self.session,PATHS[SESSION],INTERFACES[SESSION],methods,self.session_call)
        register(self.session,PATHS[NOTIFY],NOTIFY,[("Notify",["s","u","s","s","s","as","a{sv}","i"],["u"]),
                 ("CloseNotification",["u"],[])],self.notification)
        self.system()

    def system(self):
        self.login=connect(self.buses.system)
        self.connections.append(self.login)
        register(self.login,PATHS[LOGIN],INTERFACES[LOGIN],
                 [("Can"+op,[],["s"]) for op in ["Suspend","Hibernate","HybridSleep","PowerOff","Reboot"]]+[("Inhibit",["s"]*4,["h"])],
                 self.authority)
        register(self.login,PATHS[LOGIN]+"/session/auto",PROPS,[("Get",["s","s"],["v"])],
                 lambda *_:V("(v)",(V("b",self.active),)))
        claim(self.login,LOGIN)
        self.upower()
        self.profiles()

    def authority(self,path,method,args):
        if method!="Inhibit":
            return V("(s)",(self.permission,))
        assert args[3]==("delay" if args[0]=="sleep" else "block")
        reader,writer=os.pipe2(os.O_NONBLOCK)
        self.leases.append((args[0],reader))
        fds=Gio.UnixFDList.new()
        fds.append(writer)
        os.close(writer)
        return V("(h)",(0,)),fds

    def light(self,path,method,args):
        if method=="GetMaxBrightness":
            return V("(i)",(self.kmax,))
        if method=="GetBrightness":
            return V("(i)",(self.keyboard,))
        assert 0<=args[0]<=self.kmax
        self.keyboard=args[0]
        return V("()",())

    def upower(self):
        self.up=connect(self.buses.system)
        self.connections.append(self.up)
        register(self.up,ROOT,UP,[("EnumerateDevices",[],["ao"])],self.enumerate)
        for path in [ROOT,self.bat,self.other,self.mouse]:
            register(self.up,path,PROPS,[("GetAll",["s"],["a{sv}"])],self.properties)
        register(self.up,ROOT+"/KbdBacklight",UP+".KbdBacklight",
                 [("GetBrightness",[],["i"]),("GetMaxBrightness",[],["i"]),("SetBrightness",["i"],[])],self.light)
        claim(self.up,UP)

    def profiles(self):
        self.pp=connect(self.buses.system)
        self.connections.append(self.pp)
        register(self.pp,PATHS[PP],PROPS,[("GetAll",["s"],["a{sv}"]),("Set",["s","s","v"],[])],self.profile_call)
        claim(self.pp,PP)

    def enumerate(self,*_):
        paths=list(self.devices)
        if self.race:
            self.race=False
            self.devices.pop(self.other,None)
            self.changed()
        return V("(ao)",(paths+paths[:1],))

    def properties(self,path,member,args):
        if path==ROOT:
            return V("(a{sv})",({"OnBattery":V("b",not self.ac),"LidIsPresent":V("b",True),"LidIsClosed":V("b",self.lid)},))
        return V("(a{sv})",(self.devices[path],))

    def profile_call(self,path,member,args):
        if member=="GetAll":
            profiles=[{"Profile":V("s",name)} for name in self.offered]
            return V("(a{sv})",({"Profiles":V("aa{sv}",profiles),"ActiveProfile":V("s",self.profile),
                                "PerformanceInhibited":V("s",self.inhibited)},))
        assert args[:2]==(PP,"ActiveProfile")
        self.writes.append(args[2])
        if self.deny:
            raise ValueError("denied")
        self.profile=args[2]
        self.profiles_changed()
        return V("()",())

    def locker(self):
        self.lock_mode="confirmed"
        self.locks=0
        self.locker_bus=connect(self.buses.session)
        self.connections.append(self.locker_bus)
        name="org.xfce.ScreenSaver"
        path="/org/xfce/ScreenSaver"
        def lock(*_):
            self.locks+=1
            if self.lock_mode=="delay":
                time.sleep(1.1)
            if self.lock_mode=="deny":
                raise ValueError("rejected")
            if self.lock_mode=="replace":
                call(self.locker_bus,DB,"ReleaseName","s",name)
                claim(self.session,name)
            return V("()",())
        register(self.locker_bus,path,name,[("Lock",[],[]),("GetActive",[],["b"])],
                 lambda p,m,a: lock() if m=="Lock" else V("(b)",(True,)))
        register(self.locker_bus,path,"org.hexface.ScreenSaver.Status",[("GetStatus",[],["a{sv}"])],
                 lambda *_:V("(a{sv})",({"Locked":V("b",self.lock_mode=="confirmed"),
                   "LockState":V("s",self.lock_mode)},)))
        claim(self.locker_bus,name)

    def prepare(self,value):
        self.login.emit_signal(None,PATHS[LOGIN],INTERFACES[LOGIN],"PrepareForSleep",V("(b)",(value,)))

    def session_call(self,path,method,args):
        if method.startswith("Can"):
            if self.revoke:
                self.permission="no"
            return V("(b)",(self.allow,))
        self.actions.append(method)
        if method in ("Suspend","HybridSleep","Hibernate") and getattr(self,"auto_resume",True):
            self.prepare(True)
            self.prepare(False)
        return V("()",())

    def notification(self,path,method,args):
        if method=="Notify":
            self.notices.append(args)
            return V("(u)",(args[1] or len(self.notices),))
        self.closed.append(args[0])
        return V("()",())

    def changed(self):
        self.up.emit_signal(None,ROOT,PROPS,"PropertiesChanged",V("(sa{sv}as)",(UP,{},["OnBattery"])))

    def profiles_changed(self):
        self.pp.emit_signal(None,PATHS[PP],PROPS,"PropertiesChanged",V("(sa{sv}as)",(PP,{},["Profiles"])))

    def close(self):
        for _,fd in self.leases:
            os.close(fd)
        for bus in self.connections:
            if not bus.is_closed():
                bus.close_sync(None)


def policy(bus):
    return call(bus,PM,"GetPolicy",interface=STATUS)[0]


def devices(bus):
    return call(bus,PM,"GetDevices",interface=STATUS)[0]


def set_value(bus,key,kind,value,channel=PWR):
    call(bus,XFCONF,"SetProperty","ssv",channel,(PREFIX if channel==PWR else "")+key,V(kind,value))


def contracts(bus):
    for service,expected in [(PM,{"GetInfo":"sss","GetConfig":"a{ss}","Quit":"","Restart":""}),
                            (INHIBIT,{"Inhibit":"u","UnInhibit":"","HasInhibit":"b","GetInhibitors":"as"}),
                            (FDO,{"GetOnBattery":"b","GetLowBattery":"b",**{
                                prefix+op:("b" if prefix else "") for prefix in ("","Can")
                                for op in ("Shutdown","Reboot","Suspend","Hibernate","HybridSleep")}})]:
        xml=ET.fromstring(call(bus,service,"Introspect",interface=DB+".Introspectable")[0])
        iface=xml.find("./interface[@name='"+INTERFACES.get(service,service)+"']")
        assert {m.get("name"):"".join(a.get("type") for a in m.findall("./arg[@direction='out']"))
                for m in iface.findall("method")}==expected
    assert call(bus,PM,"GetInfo")==("hex-power_management","0.5.0","Hexface")
    result=call(bus,PM,"GetConfig")[0]
    assert len(result)==14 and set(result.values())=={"TRUE","FALSE"}
    assert result["has-battery"]==result["has-lid"]==result["auth-suspend"]=="TRUE"
    assert failed(lambda:call(bus,PM,"Quit","s","wrong"))==DB+".Error.InvalidArgs"
    assert failed(lambda:call(bus,PM,"Unknown"))==DB+".Error.UnknownMethod"


def ownership(buses,bus):
    peer=connect(buses.session)
    claim(peer,FDO)
    loser=buses.launch("hex-power-manager")
    assert loser.wait(4)!=0 and owner(bus,PM) is None
    assert owner(bus,FDO)==peer.get_unique_name()
    peer.close_sync(None)
    wait(lambda:not owner(bus,FDO))
    daemon=buses.launch("hex-power-manager","--daemon")
    first=wait(lambda:owner(bus,PM))
    assert first==owner(bus,FDO)
    assert buses.launch("hex-power-manager").wait(4)!=0
    assert owner(bus,FDO)==first
    contracts(bus)
    call(bus,PM,"Restart")
    wait(lambda:owner(bus,PM) not in (None,first))
    assert owner(bus,PM)==owner(bus,FDO)
    return daemon


def inhibitors(buses,bus,signals):
    peer=connect(buses.session)
    def acquire(c,name):
        return call(c,INHIBIT,"Inhibit","ss",name,"testing")[0]
    a=acquire(bus,"player")
    b=acquire(peer,"backup")
    c=acquire(peer,"copy")
    assert len({a,b,c})==3 and call(bus,INHIBIT,"HasInhibit")== (True,)
    assert failed(lambda:call(bus,INHIBIT,"UnInhibit","u",b))==DB+".Error.InvalidArgs"
    assert call(bus,INHIBIT,"GetInhibitors")[0]==["player","backup","copy"]
    peer.close_sync(None)
    wait(lambda:call(bus,INHIBIT,"GetInhibitors")[0]==["player"])
    call(bus,INHIBIT,"UnInhibit","u",a)
    assert failed(lambda:call(bus,INHIBIT,"UnInhibit","u",a))==DB+".Error.InvalidArgs"
    wait(lambda:signals["HasInhibitChanged"]==[True,False])


def authorization(bus,f):
    for method in ("Reboot","Shutdown","Hibernate","Suspend","HybridSleep"):
        assert call(bus,FDO,"Can"+method)==(True,)
    f.permission="no"
    assert call(bus,FDO,"CanSuspend")== (False,)
    assert failed(lambda:call(bus,FDO,"Suspend"))==DB+".Error.AccessDenied"
    f.permission="yes"
    f.allow=False
    assert failed(lambda:call(bus,FDO,"Reboot"))==DB+".Error.AccessDenied"
    f.allow=True
    f.revoke=True
    assert failed(lambda:call(bus,FDO,"Suspend"))==DB+".Error.AccessDenied"
    assert not f.actions
    f.revoke=False
    f.permission="challenge"
    call(bus,FDO,"Suspend")
    assert f.actions==["Suspend"]
    f.actions.clear()
    f.permission="yes"


def settings(buses,bus,conf):
    assert policy(bus)["CriticalLevel"]==10
    set_value(bus,"critical-power-level","u",15)
    set_value(bus,"/lock/sleep-activation","b",False,SAVER)
    set_value(bus,"future-setting","s","keep")
    wait(lambda:policy(bus)["CriticalLevel"]==15 and not policy(bus)["SaverLock"])
    assert policy(bus)["PowerLock"]
    assert failed(lambda:set_value(bus,"presentation-mode","b",True)).endswith("PermissionDenied")
    set_value(bus,"critical-power-level","u",95)
    wait(lambda:not policy(bus)["SettingsCurrent"])
    assert policy(bus)["CriticalLevel"]==15
    call(bus,XFCONF,"ResetProperty","ssb",PWR,PREFIX+"critical-power-level",False)
    wait(lambda:policy(bus)["CriticalLevel"]==10 and policy(bus)["SettingsCurrent"])
    stop(conf)
    wait(lambda:not policy(bus)["SettingsCurrent"])
    buses.launch("hexconfd")
    wait(lambda:policy(bus)["SettingsCurrent"])
    assert call(bus,XFCONF,"GetProperty","ss",PWR,PREFIX+"future-setting")==("keep",)
    assert not policy(bus)["SaverLock"]


def sources(bus,f,signals):
    assert call(bus,FDO,"GetOnBattery")== (False,)
    assert "1 h 2 min" in devices(bus)[0]["Description"]
    f.devices[f.bat]=battery(42,state=1)
    f.devices[f.mouse]=battery(63,5)
    f.changed()
    wait(lambda:len(devices(bus))==2)
    bat=next(d for d in devices(bus) if d["Type"]==2)
    assert bat["Seconds"]==1500 and "charging" in bat["Icon"]
    f.devices[f.other]=battery(82)
    f.race=True
    f.changed()
    wait(lambda:not f.race)
    wait(lambda:len(devices(bus))==2)
    f.devices[f.bat]=battery(46)
    f.ac=False
    for _ in range(4):
        f.changed()
    wait(lambda:call(bus,FDO,"GetOnBattery")[0])
    wait(lambda:signals["OnBatteryChanged"]==[True])
    f.devices[f.bat]=battery(19)
    f.changed()
    wait(lambda:len(f.notices)==1)
    f.devices[f.bat]=battery(18)
    f.changed()
    time.sleep(.3)
    assert len(f.notices)==1 and call(bus,FDO,"GetLowBattery")== (False,)
    f.devices[f.mouse]=battery(4,5)
    f.changed()
    wait(lambda:len(f.notices)==2)
    assert "Mouse" in f.notices[-1][4] and not f.actions
    set_value(bus,"general-notification","b",False)
    wait(lambda:not policy(bus)["Notifications"])
    f.devices={f.bat:battery(80)}
    f.changed()
    wait(lambda:len(devices(bus))==1)
    f.devices[f.bat]=battery(15)
    f.changed()
    wait(lambda:devices(bus)[0]["Percentage"]==15)
    assert len(f.notices)==2 and not f.actions
    set_value(bus,"general-notification","b",True)
    f.devices.clear()
    f.changed()
    wait(lambda:not devices(bus))
    assert call(bus,PM,"GetConfig")[0]["has-battery"]=="FALSE"


def critical(bus,f):
    set_value(bus,"critical-power-action","u",1)
    wait(lambda:policy(bus)["CriticalAction"]=="Suspend")
    f.devices={f.bat:battery(6),f.other:battery(70)}
    f.changed()
    wait(lambda:len(devices(bus))==2)
    assert not call(bus,FDO,"GetLowBattery")[0]
    del f.devices[f.other]
    f.changed()
    wait(lambda:call(bus,FDO,"GetLowBattery")[0])
    f.ac=True
    f.changed()
    wait(lambda:not call(bus,FDO,"GetLowBattery")[0])
    time.sleep(2.2)
    assert not f.actions
    f.ac=False
    f.changed()
    wait(lambda:f.actions==["Suspend"])
    for _ in range(3):
        f.changed()
    time.sleep(2.2)
    assert f.actions==["Suspend"]
    f.devices[f.bat]=battery(90)
    f.changed()
    wait(lambda:not policy(bus)["LowBattery"])
    f.allow=False
    f.devices[f.bat]=battery(4)
    f.changed()
    wait(lambda:"unavailable" in f.notices[-1][4])
    assert f.actions==["Suspend"]
    f.allow=True
    notice=f.notices[-1][1] or len(f.notices)
    def activate(conn):
        conn.emit_signal(None,PATHS[NOTIFY],NOTIFY,"ActionInvoked",V("(us)",(notice,"hibernate")))
    activate(bus)
    time.sleep(.2)
    assert f.actions==["Suspend"]
    activate(f.session)
    wait(lambda:f.actions==["Suspend","Hibernate"])
    activate(f.session)
    time.sleep(.2)
    assert f.actions==["Suspend","Hibernate"]
    f.devices[f.bat]=battery(85)
    f.changed()
    wait(lambda:not policy(bus)["LowBattery"])


def profiles(bus,f):
    set_value(bus,"profile-on-battery","s","power-saver")
    wait(lambda:f.profile=="power-saver")
    f.changed()
    f.profiles_changed()
    time.sleep(.3)
    assert f.writes==["power-saver"]
    f.offered=["balanced"]
    f.profiles_changed()
    set_value(bus,"profile-on-battery","s","performance")
    wait(lambda:policy(bus)["PreferredProfile"]=="performance")
    assert f.writes==["power-saver"]
    f.inhibited="high-operating-temperature"
    f.offered.append("performance")
    f.profiles_changed()
    time.sleep(.4)
    assert f.writes==["power-saver"]
    f.inhibited=""
    f.deny=True
    f.profiles_changed()
    wait(lambda:f.writes[-1]=="performance")
    f.profiles_changed()
    time.sleep(.4)
    assert f.writes.count("performance")==1 and f.profile=="power-saver"
    f.deny=False
    f.pp.close_sync(None)
    wait(lambda:policy(bus)["ActiveProfile"]=="")
    f.profiles()
    wait(lambda:f.profile=="performance")
    f.ac=True
    f.changed()
    wait(lambda:f.profile=="balanced")


def recovery(buses,bus,f):
    f.up.close_sync(None)
    wait(lambda:not policy(bus)["Available"])
    assert devices(bus)==[]
    f.upower()
    wait(lambda:len(devices(bus))==1)
    stop(buses.system_bus)
    wait(lambda:not policy(bus)["Available"])
    assert call(bus,FDO,"CanSuspend")== (False,)
    buses.start_bus("system")
    f.system()
    wait(lambda:policy(bus)["Available"] and call(bus,FDO,"CanSuspend")[0],10)
    assert len(devices(bus))==1


def exercise(buses):
    cfg=buses.root/"system/xfce4/xfconf/xfce-perchannel-xml"
    cfg.mkdir(parents=True)
    user=pwd.getpwuid(os.getuid()).pw_name
    (cfg/(PWR+".xml")).write_text(f'<channel name="{PWR}" version="1.0"><property name="{PWR}" type="empty">'
        f'<property name="presentation-mode" type="bool" value="false" locked="{user}"/></property></channel>')
    bus=connect(buses.session)
    f=Fixtures(buses)
    conf=buses.launch("hexconfd")
    wait(lambda:owner(bus,XFCONF))
    f.locker()
    daemon=ownership(buses,bus)
    signals={name:[] for name in ("OnBatteryChanged","HasInhibitChanged","LowBatteryChanged")}
    def collect(c,s,p,i,m,args):
        signals[m].append(args.unpack()[0])
    for name in signals:
        bus.signal_subscribe(owner(bus,PM),None,name,None,None,Gio.DBusSignalFlags.NONE,collect)
    inhibitors(buses,bus,signals)
    authorization(bus,f)
    settings(buses,bus,conf)
    print("PM01–PM06 ownership, APIs, inhibition, authorization and settings passed.",flush=True)
    sources(bus,f,signals)
    critical(bus,f)
    profiles(bus,f)
    recovery(buses,bus,f)
    call(bus,PM,"Quit")
    assert daemon.wait(5)==0 and not owner(bus,PM) and not owner(bus,FDO)
    f.close()
    bus.close_sync(None)
    print("PM07–PM12 inventory, alerts, critical cancellation, profiles and bus recovery passed.")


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
