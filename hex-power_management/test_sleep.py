#!/usr/bin/python3
"""PM43–48. Only temporary buses, images, settings and simulated hardware."""
from pathlib import Path
import os
import shutil
import subprocess
import socket
import struct
import tempfile
import threading
import time
from test_controls import backlights, controls
from test_services import (BIN, Buses, Fixtures, GLib, FDO, DB, PM, XFCONF, LOGIN, INHIBIT,
                           PATHS, INTERFACES, V, connect, call, owner, wait, policy,
                           claim, failed, set_value, stop)

SAVER = "org.xfce.ScreenSaver"
PATHS[SAVER] = "/org/xfce/ScreenSaver"


class Power(Fixtures):
    hook = None
    refuse = False

    def session_call(self, path, method, args):
        if self.hook and method.startswith("Can"):
            hook, self.hook = self.hook, None
            hook()
        if self.refuse and not method.startswith("Can"):
            raise ValueError("session refused")
        return super().session_call(path, method, args)


def transitions(buses, bus, f):
    daemon = buses.launch("hex-power-manager")
    wait(lambda: owner(bus, PM) and policy(bus)["Available"])
    reject = lambda: failed(lambda: call(bus, FDO, "Suspend"))
    assert reject()
    f.locker()
    for state in ["deny", "saver", "delegated", "pending", "delay", "replace"]:
        f.lock_mode = state
        assert reject(), state
        assert not f.actions
    call(f.session, DB, "ReleaseName", "s", SAVER)
    claim(f.locker_bus, SAVER)
    f.lock_mode = "confirmed"
    f.refuse = True
    assert reject() and not f.actions
    f.refuse = False
    f.auto_resume = False
    for i, method in enumerate(("Suspend", "Hibernate", "HybridSleep")):
        call(bus, FDO, method)
        assert policy(bus)["SleepPending"] and len(f.actions) == i+1
        assert reject() and f.actions[-1] == method
        before = f.locks
        f.prepare(True)
        wait(lambda: f.locks > before)
        f.up.emit_signal(None, PATHS[LOGIN], INTERFACES[LOGIN], "PrepareForSleep", V("(b)", (False,)))
        time.sleep(.18)
        assert policy(bus)["SleepPending"]
        f.ac = not f.ac
        f.prepare(False)
        f.prepare(False)
        wait(lambda: policy(bus)["ResumeCount"] == i+1 and policy(bus)["OnBattery"] != f.ac)
        assert not policy(bus)["SleepPending"] and len(f.actions) == i+1
    f.actions.clear()
    # Replace logind after the power capability check. Never redirect a call.
    fake = connect(buses.system)
    def replace():
        call(f.login, DB, "ReleaseName", "s", LOGIN)
        claim(fake, LOGIN)
    f.hook = replace
    assert reject() and not f.actions
    fake.close_sync(None)
    claim(f.login, LOGIN)
    f.ac = True
    f.auto_resume = True
    stop(daemon)
    print("Lock failures, replacement, refusal, all sleep modes, busy and qualified resume passed.", flush=True)


def idle(buses, bus, f):
    # A small protocol peer can deliver an exact idle/resume edge mid-call.
    def uint(n):
        return struct.pack("=I", n)
    def packet(obj, op, payload=b""):
        return uint(obj)+uint(((len(payload)+8)<<16)|op)+payload
    def announce(i, kind):
        raw = kind.encode()+bytes(1)
        return packet(2, 0, uint(i)+uint(len(raw))+raw+bytes(-len(raw)%4)+uint(1))
    def alarm(threshold):
        while True:
            header = peer.recv(8, socket.MSG_WAITALL)
            obj, code = struct.unpack("=II", header)
            data = peer.recv((code>>16)-8, socket.MSG_WAITALL) if code>>16 > 8 else b""
            if obj == 4 and code & 65535 == 1:
                alarm_id, ms, seat = struct.unpack("=III", data)
                if ms == threshold:
                    return alarm_id
    level, _ = backlights(buses)
    for source, minutes, mode in [("ac", 1, 1), ("battery", 2, 2)]:
        set_value(bus, "inactivity-on-"+source, "u", minutes)
        set_value(bus, "inactivity-sleep-mode-on-"+source, "u", mode)
        set_value(bus, "brightness-on-"+source, "u", 10)
        set_value(bus, "brightness-level-on-"+source, "u", 30)
    buses.env["WAYLAND_DISPLAY"] = str(buses.root/"idle-socket")
    with socket.socket(socket.AF_UNIX) as server:
        server.bind(buses.env["WAYLAND_DISPLAY"])
        server.listen()
        server.settimeout(5)
        daemon = buses.launch("hex-power-manager")
        peer, _ = server.accept()
        with peer:
            peer.settimeout(5)
            assert peer.recv(12, socket.MSG_WAITALL) == packet(1, 1, uint(2))
            peer.sendall(announce(10, "wl_seat")+announce(11, "ext_idle_notifier_v1")+announce(12, "wl_output"))
            ac = alarm(60000)
            wait(lambda: controls(bus)["IdleSupported"])
            f.hook = lambda: peer.sendall(packet(ac, 1))
            peer.sendall(packet(ac, 0))
            wait(lambda: f.hook is None)
            wait(lambda: controls(bus)["IdleThreshold"] == 0)
            assert not f.actions
            # The inhibitor arrives while CanSuspend is being handled.
            peer_bus = connect(buses.session)
            def inhibit():
                thread = threading.Thread(target=lambda: call(peer_bus, INHIBIT, "Inhibit", "ss", "player", "video"))
                thread.start()
                time.sleep(.12)
            f.hook = inhibit
            peer.sendall(packet(ac, 0))
            wait(lambda: call(bus, INHIBIT, "HasInhibit")[0])
            assert not f.actions
            peer_bus.close_sync(None)
            ac = alarm(60000)
            f.hook = lambda: setattr(f, "ac", False)
            peer.sendall(packet(ac, 0))
            wait(lambda: f.hook is None)
            f.changed()
            dim = alarm(10000)
            battery = alarm(120000)
            assert not f.actions
            peer.sendall(packet(ac, 0)+packet(dim, 0))
            wait(lambda: level.read_text().strip() == "30")
            f.auto_resume = False
            peer.sendall(packet(battery, 0))
            wait(lambda: f.actions == ["Hibernate"])
            f.prepare(True)
            peer.sendall(announce(13, "wl_output"))
            f.ac = True
            f.prepare(False)
            f.prepare(False)
            wait(lambda: policy(bus)["ResumeCount"] == 1)
            wait(lambda: len(controls(bus)["Outputs"]) == 2 and level.read_text().strip() == "90")
            assert controls(bus)["IdleThreshold"] == 0 and not policy(bus)["OnBattery"]
            assert f.actions == ["Hibernate"]
            stop(daemon)
    del buses.env["WAYLAND_DISPLAY"]
    f.locker_bus.close_sync(None)
    print("Idle cancellation, source change, hotplug, brightness and rearming passed.", flush=True)


def deployment(buses, bus):
    prefix = buses.root/"managed"
    prefix.mkdir()
    def manage(action):
        return buses.launch("hex-power-manager", "--"+action, str(prefix))
    def change(action):
        assert manage(action).wait(8) == 0
    selection = prefix/".hexface-power/selection"
    set_value(bus, "future-setting", "s", "preserve")
    change("stage")
    first = selection.read_text().splitlines()[1]
    # An incomplete source directory must fail before publishing anything.
    incomplete = buses.root/"incomplete"
    incomplete.mkdir()
    image = incomplete/"hex-power-manager"
    shutil.copy2(BIN/"hex-power-manager", image)
    before = selection.read_bytes()
    assert subprocess.run([image, "--stage", prefix], env=buses.env).returncode != 0
    assert selection.read_bytes() == before
    change("stage")
    second = selection.read_text().splitlines()[1]
    assert first != second and selection.read_text().splitlines()[2] == first
    change("rollback")
    assert selection.read_text().splitlines()[1] == first
    change("rollback")
    # A partial image must never be paired with the previous generation.
    broken = selection.parent/second.split()[0]/"hex-screensaver"
    broken.rename(broken.with_suffix(".partial"))
    existing = buses.launch("hex-screensaver")
    old = wait(lambda: owner(bus, SAVER))
    supervisor = manage("supervise")
    power = wait(lambda: owner(bus, PM))
    assert owner(bus, SAVER) == old
    def generation(name):
        pid = call(bus, DB, "GetConnectionUnixProcessID", "s", name)[0]
        return os.readlink(f"/proc/{pid}/exe").split("/")[-2]
    assert generation(PM) == first.split()[0]
    stop(existing)
    wait(lambda: owner(bus, SAVER) not in (old, None))
    saver = owner(bus, SAVER)
    assert generation(SAVER) == generation(PM) and owner(bus, PM) == power
    call(bus, PM, "Quit")
    wait(lambda: owner(bus, PM) not in (power, None))
    assert owner(bus, SAVER) == saver and owner(bus, FDO) == owner(bus, PM)
    stop(supervisor)
    wait(lambda: not owner(bus, PM) and not owner(bus, SAVER))
    change("remove")
    assert manage("supervise").wait(5) == 0 and not owner(bus, PM)
    assert call(bus, XFCONF, "GetProperty", "ss", "xfce4-power-manager",
                "/xfce4-power-manager/future-setting") == ("preserve",)
    print("Independent owners, interrupted upgrade, fallback, rollback and removal passed.", flush=True)


if __name__ == "__main__":
    loop = GLib.MainLoop()
    thread = threading.Thread(target=loop.run, daemon=True)
    thread.start()
    with tempfile.TemporaryDirectory() as directory:
        buses = Buses(Path(directory))
        bus = connect(buses.session)
        f = Power(buses)
        try:
            buses.launch("hexconfd")
            wait(lambda: owner(bus, XFCONF))
            transitions(buses, bus, f)
            idle(buses, bus, f)
            deployment(buses, bus)
        finally:
            f.close()
            bus.close_sync(None)
            buses.close()
            loop.quit()
            thread.join(2)
