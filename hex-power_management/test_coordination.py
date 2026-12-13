#!/usr/bin/python3
"""PM55–60. Private buses, recording login1, synthetic keys and temporary sysfs."""
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import threading
import time
from test_services import (Buses,Fixtures,connect,wait,call,owner,set_value,failed,stop,
    INHIBIT,XFCONF,PM,GLib,SAVER,BIN,V,LOGIN,PROPS,SESSION,DB,PATHS,INTERFACES,
    FDO,register,claim,policy)
from test_controls import backlights,controls
from test_saver import status,SERVICE

CURRENT=PATHS[LOGIN]+"/session/_31"
AUTH="org.hexface.Wayland.Sleep"

class Login(Fixtures):
    blocked=""
    refuse=False
    ambiguous=False
    hints=None

    def system(self):
        self.replace()
        self.upower()
        self.profiles()

    def replace(self):
        if hasattr(self,"login"):
            call(self.login,DB,"ReleaseName","s",LOGIN)
        self.login=connect(self.buses.system)
        self.connections.append(self.login)
        self.hints=[]
        ops=["Suspend","Hibernate","HybridSleep"]
        register(self.login,PATHS[LOGIN],INTERFACES[LOGIN],
            [("Can"+op,[],["s"]) for op in ops+["PowerOff","Reboot"]]+
            [(op,["b"],[]) for op in ops]+[("Inhibit",["s"]*4,["h"]),("GetSessionByPID",["u"],["o"])],
            self.authority)
        register(self.login,PATHS[LOGIN],PROPS,[("Get",["s","s"],["v"])],
                 lambda *_:V("(v)",(V("s",self.blocked),)))
        register(self.login,PATHS[LOGIN]+"/session/auto",PROPS,[("Get",["s","s"],["v"])],
                 lambda *_:V("(v)",(V("b",self.active),)))
        register(self.login,CURRENT,LOGIN+".Session",[("SetLockedHint",["b"],[])],
                 lambda p,m,a:self.hints.append(a[0]) or V("()",()))
        claim(self.login,LOGIN)

    def authority(self,path,method,args):
        if method=="GetSessionByPID":
            return V("(o)",(CURRENT,))
        if method in ["Suspend","Hibernate","HybridSleep"]:
            assert args==(False,)
            self.actions.append(method)
            if self.ambiguous:
                raise ValueError("lost acknowledgement")
            self.prepare(True)
            self.prepare(False)
            return V("()",())
        if method=="Inhibit" and args[0]!="sleep" and self.refuse:
            raise ValueError("not delegated")
        return super().authority(path,method,args)

    def delays(self):
        count=0
        for key,fd in self.leases:
            if key=="sleep":
                try:
                    assert os.read(fd,1)==b""
                except BlockingIOError:
                    count+=1
        assert count<=1,count
        return count

def external(b,bus,f):
    saver=b.launch("hex-screensaver")
    wait(lambda:owner(bus,SERVICE) and status(bus)["SleepDelay"] and f.delays()==1)
    def signal(sender,path=CURRENT,member="Lock"):
        sender.emit_signal(None,path,LOGIN+".Session",member,V("()",()))
    signal(f.up)
    signal(f.login,CURRENT+"2")
    signal(f.login,member="Unlock")
    time.sleep(.3)
    assert status(bus)["SessionLockRequests"]==0
    signal(f.login)
    wait(lambda:status(bus)["SessionLockRequests"]==1)
    assert not status(bus)["Locked"] and not f.hints
    old=f.login
    f.replace()
    wait(lambda:len([1 for key,_ in f.leases if key=="sleep"])>=2 and f.delays()==1)
    signal(old)
    signal(f.login)
    wait(lambda:status(bus)["SessionLockRequests"]==2)
    manager=b.launch("hex-power-manager")
    wait(lambda:owner(bus,PM) and policy(bus)["Available"])
    assert f.delays()==1
    for n in (3,4):
        f.prepare(True)
        f.prepare(True)
        if n==3:
            manager.kill()
            manager.wait(3)
        wait(lambda:not f.delays() and status(bus)["SessionLockRequests"]==n)
        assert status(bus)["SleepLockFailed"] and not status(bus)["Locked"]
        f.prepare(False)
        f.prepare(False)
        wait(lambda:f.delays()==1)
        assert status(bus)["SessionLockRequests"]==n
    stop(saver)
    wait(lambda:not f.delays())
    print("Independent lock, stale signallers, manager exit, duplicate sleep and resume passed.",flush=True)


def confirmation(b,bus,f):
    # Exercise the production observer with an isolated worker protocol peer.
    raw=sp.check_output(["cargo","test","--offline","--locked","-p","hex-power_management",
                         "--lib","--no-run","--message-format=json"],text=True)
    binary,=[a["executable"] for a in map(json.loads,raw.splitlines()) if a.get("executable") and a["profile"]["test"]]
    peer=sp.Popen([binary,"--ignored","--exact","manager::saver::lock::tests::private_login_receipts"],
                  stdin=sp.PIPE,env=dict(b.env,HEXFACE_PRIVATE_LOGIN=str(b.root)))
    b.children.append(peer)
    wait(lambda:owner(bus,SERVICE) and status(bus)["SleepDelay"])
    f.prepare(True)
    wait(lambda:status(bus)["SleepLockFailed"] and not f.delays())
    assert not f.hints
    f.prepare(False)
    wait(lambda:f.delays()==1)
    f.prepare(True)
    time.sleep(.15)
    assert f.delays()==1 and not f.hints
    peer.stdin.write(b"C")
    peer.stdin.flush()
    wait(lambda:f.hints==[True] and not f.delays())
    f.prepare(False)
    f.login.emit_signal(None,CURRENT,LOGIN+".Session","Unlock",V("()",()))
    wait(lambda:f.delays()==1)
    assert status(bus)["Locked"] and not status(bus)["SleepLockFailed"]
    peer.stdin.write(b"U")
    peer.stdin.close()
    assert peer.wait(5)==0 and f.hints==[True,False]
    print("Deadline, native receipt, locked hint and retained wake coverage passed.",flush=True)

def keys(b,bus,f,level,switch):
    root=Path(os.environ["XDG_RUNTIME_DIR"])/"key-peer"
    peer=sp.Popen(["/usr/bin/python3","apps/hexface/tests/fixtures/wayland_input_peer.py",root],
                  stdout=sp.PIPE,text=True)
    b.children.append(peer)
    assert peer.stdout.readline().strip()=="ready"
    def key(i):
        tmp=root/"key"
        tmp.write_text(json.dumps(dict(op="key",key=172+i,sequence=time.monotonic_ns())))
        tmp.replace(root/"command.json")
        time.sleep(.19)
    def start():
        daemon=b.launch("hex-power-manager")
        wait(lambda:owner(bus,PM) and policy(bus)["Available"])
        return daemon
    daemon=start()
    assert not controls(bus)["BrightnessKeys"]
    key(5)
    assert int(level.read_text())==90 and int(switch.read_text())==1
    stop(daemon)
    b.env["HEXFACE_POWER_SWAY_IPC"]=os.environ["SWAYSOCK"]
    for name in ("power","sleep","hibernate","battery"):
        set_value(bus,name+"-button-action","u",1)
    f.locker()
    f.refuse=True
    daemon=start()
    wait(lambda:controls(bus)["BrightnessKeys"])
    assert call(bus,PM,"GetConfig")[0]["sleep-button"]=="FALSE"
    key(1)
    assert not f.actions
    f.refuse=False
    wait(lambda:call(bus,PM,"GetConfig")[0]["sleep-button"]=="TRUE")
    assert int(switch.read_text())==0
    before=len(f.notices)
    for i,want in [(4,100),(4,100),(5,90),(6,1),(7,0),(8,1)]:
        key(i)
        assert (int(level.read_text()) if i<6 else f.keyboard)==want,(i,level.read_text(),f.keyboard)
    assert len(f.notices)==before+6
    level.write_text("80")
    key(5)
    assert int(level.read_text())==80
    for i in range(4):
        key(i)
        wait(lambda:len(f.actions)==i+1)
        wait(lambda:not policy(bus)["SleepPending"])
        time.sleep(.22)
    assert f.actions==["Suspend"]*4,f.actions
    f.active=False
    wait(lambda:not controls(bus)["BrightnessKeys"])
    key(5)
    key(1)
    assert int(level.read_text())==80 and len(f.actions)==4
    f.active=True
    wait(lambda:controls(bus)["BrightnessKeys"])
    sp.check_call([os.environ["HEXTK_SWAYMSG"],"reload"])
    wait(lambda:not controls(bus)["BrightnessKeys"])
    wait(lambda:controls(bus)["BrightnessKeys"])
    key(5)
    assert int(level.read_text())==70
    daemon.kill()
    daemon.wait(3)
    journal=b.root/"hexface-backlight.restore"
    assert int(switch.read_text())==0 and journal.exists()
    recovery=journal.read_bytes()
    b.env.pop("HEXFACE_POWER_SWAY_IPC")
    # A failed restore must survive until another process can verify it.
    switch.chmod(0o444)
    daemon=start()
    stop(daemon)
    assert int(switch.read_text())==0 and journal.exists()
    switch.chmod(0o600)
    for _ in range(2):
        daemon=start()
        wait(lambda:switch.read_text().strip()=="1")
        stop(daemon)
    assert not journal.exists()
    # Replay a stale record after a manual change, then replace the panel.
    journal.write_bytes(recovery)
    switch.write_text("Y")
    daemon=start()
    wait(lambda:not journal.exists())
    stop(daemon)
    assert switch.read_text()=="Y"
    journal.write_bytes(recovery)
    switch.write_text("0")
    old=level.parent.rename(b.root/"removed")
    level.parent.mkdir()
    for attr in ("type","brightness","max_brightness"):
        (level.parent/attr).write_bytes((old/attr).read_bytes())
    daemon=start()
    wait(lambda:not journal.exists())
    stop(daemon)
    assert int(switch.read_text())==0
    print("Compositor delegation, brightness feedback, four buttons, reload and crash recovery passed.",flush=True)

def managed(b,bus,f):
    # Launch the installed supervisor. Its only system bus is this test's recorder.
    call(f.session,DB,"ReleaseName","s",SESSION)
    f.actions.clear()
    prefix=b.root/"prefix"
    env=dict(os.environ,**b.env)
    env.pop("WAYLAND_DISPLAY",None)
    env.pop("SWAYSOCK",None)
    env.update(HEXFACE_SWAY=str(Path(os.environ["HEXTK_SWAYMSG"]).with_name("sway")))
    tool="hextk-desktop-session"
    sp.check_call([BIN/tool,"--install","--prefix",prefix,"--config",b.root/"user/scales.json"],env=env)
    sp.check_call([BIN/"hex-power-manager","--stage",prefix],env=env)
    login=sp.Popen([prefix/"bin"/tool,"--start-wayland-session","--duration","40"],env=env)
    b.children.append(login)
    wait(lambda:owner(bus,PM) and owner(bus,AUTH) and policy(bus)["Available"],14)
    def reject():
        assert failed(lambda:call(bus,FDO,"Suspend"))
    f.permission="no"
    reject()
    f.permission="yes"
    f.blocked="sleep"
    reject()
    f.blocked=""
    f.lock_mode="deny"
    reject()
    f.lock_mode="confirmed"
    cookie=call(bus,INHIBIT,"Inhibit","ss","fixture","pause")[0]
    reject()
    call(bus,INHIBIT,"UnInhibit","u",cookie)
    assert not f.actions
    for op in ["Suspend","Hibernate"]:
        call(bus,FDO,op)
        wait(lambda:not policy(bus)["SleepPending"])
    assert f.actions==["Suspend","Hibernate"]
    f.ambiguous=True
    reject()
    reject()
    assert f.actions==["Suspend","Hibernate","Suspend"]
    stop(login)
    wait(lambda:not owner(bus,AUTH) and not owner(bus,PM))
    b.env["HEXFACE_MANAGED_WAYLAND"]="1"
    daemon=b.launch("hex-power-manager")
    wait(lambda:owner(bus,PM) and policy(bus)["Available"])
    reject()
    assert len(f.actions)==3
    stop(daemon)
    print("Managed login, denial, inhibition, lock failure, authority loss and ambiguous reply passed.",flush=True)

def main():
    wl="--wayland" in sys.argv
    loop=GLib.MainLoop()
    threading.Thread(target=loop.run,daemon=True).start()
    with tempfile.TemporaryDirectory() as d:
        b=Buses(Path(d))
        bus=connect(b.session)
        f=Login(b)
        level,switch=backlights(b)
        if wl:
            assert os.environ.get("HEXTK_WAYLAND_PRIVATE")=="1" and os.environ["WLR_BACKENDS"]=="headless"
            b.env.update(WAYLAND_DISPLAY=os.environ["WAYLAND_DISPLAY"],XDG_SESSION_TYPE="wayland")
        else:
            x=sp.Popen(["Xvfb","-displayfd","1","-screen","0","800x600x24","-noreset","-nolisten","tcp","-extension","GLX"],stdout=sp.PIPE,text=True,env=b.env)
            b.children.append(x)
            n=x.stdout.readline().strip()
            assert n.isdecimal()
            b.env["DISPLAY"]=":"+n
        try:
            b.launch("hexconfd")
            wait(lambda:owner(bus,XFCONF))
            external(b,bus,f)
            confirmation(b,bus,f)
            if wl:
                keys(b,bus,f,level,switch)
                managed(b,bus,f)
        finally:
            b.close()
            loop.quit()
if __name__=="__main__":
    main()
