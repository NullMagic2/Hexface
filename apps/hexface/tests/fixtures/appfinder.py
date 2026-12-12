#!/usr/bin/env python3
"""Module: hexface.tests.appfinder
Purpose: Check AF01–AF06 against real binaries in an isolated session.
Created: 2026-12-12
Architecture: Fresh Xvfb, session bus, XDG directories and temporary installation.
Only independently observed X windows and bus replies qualify service requests.
"""
import contextlib
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import time

NAME = "org.xfce.Appfinder"
OBJECT = "/org/xfce/Appfinder"
FINDER = Path(sys.argv[1]).resolve()
SESSION = Path(sys.argv[2]).resolve()


def run(*args, ok=True, **kwargs):
    result = sp.run(args, capture_output=True, text=True, timeout=12, **kwargs)
    assert (result.returncode == 0) == ok, (args, result.returncode, result.stdout, result.stderr)
    return result.stdout if ok else result.stderr


def wait_for(check, *children):
    deadline = time.monotonic() + 10
    while True:
        value = check()
        if value:
            return value
        for child in children:
            assert child.poll() is None, (child.args, child.returncode)
        if time.monotonic() >= deadline:
            raise AssertionError((check, run("xwininfo", "-root", "-tree")))
        time.sleep(.025)


@contextlib.contextmanager
def own(*args, **kwargs):
    child = sp.Popen(args, **kwargs)
    try:
        yield child
    finally:
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=3)
            except sp.TimeoutExpired:
                child.kill()
                child.wait()


def call(member, *params, ok=True, path=OBJECT, service=NAME):
    return run("gdbus", "call", "--session", "--dest", service,
               "--object-path", path, "--method", service + "." + member, *params, ok=ok)


def owner():
    return "true" in call("NameHasOwner", NAME, path="/org/freedesktop/DBus",
                          service="org.freedesktop.DBus")


def policy(key, value):
    run("xfconf-query", "-c", "xfce4-appfinder", "-p", "/" + key,
        "-n", "-t", "bool", "-s", str(value).lower())


def windows():
    # A window can disappear between XQueryTree and the title lookup.
    for _ in range(5):
        result = sp.run(["xwininfo", "-root", "-children"], capture_output=True, text=True, timeout=5)
        if result.returncode == 0:
            break
        assert "Bad Window" in result.stderr or "Bad Drawable" in result.stderr, result.stderr
        time.sleep(0.025)
    assert result.returncode == 0, result.stderr
    lines = result.stdout.splitlines()
    return {line.split()[0]: line for line in lines
            if '"Applications — ' in line or '"Run Program — ' in line}


def count(n, *children):
    wait_for(lambda: len(windows()) == n, *children)
    return windows()


def inspect_mode(pid, state, compact):
    def current():
        if not state.exists():
            return False
        snapshot = json.loads(state.read_text())
        ds = snapshot["dialogs"]
        return ds[0] if snapshot["pid"] == pid.pid and len(ds) == 1 else False
    dialog = wait_for(current, pid)
    controls = {w["name"] for w in dialog["widgets"]}
    assert "run-command" in controls and ("application-search" in controls) != compact, controls
    xid = hex(dialog["id"])
    title = run("xwininfo", "-id", xid)
    assert ('"Run Program' if compact else '"Applications') in title and "IsViewable" in title, title
    return xid


def private():
    root = Path(os.environ["HOME"])
    assert root.name.startswith("hexface-af-") and os.environ["XDG_RUNTIME_DIR"] == str(root / "runtime")
    assert os.environ["DISPLAY"].startswith(":") and "DBUS_SESSION_BUS_ADDRESS" in os.environ
    prefix = root / "test prefix"
    config = root / "config" / "scales.json"
    status = root / "status.json"
    env = dict(os.environ, PATH=str(prefix / "bin") + ":/usr/bin:/bin")
    run(SESSION, "--install", "--prefix", prefix, "--config", config)
    assert not owner()
    run(FINDER, "--quit", ok=False)
    run(FINDER, "--daemon", "--disable-server")
    assert not owner()
    for i, name in enumerate(("xfce4-appfinder", "xfrun4")):
        for exe in (name, prefix / "bin" / name):
            with own(exe, "--disable-server", "--status-file", status, "--duration", "12", env=env) as child:
                xid = inspect_mode(child, status, bool(i))
                assert not owner()
                run("xdotool", "windowfocus", "--sync", xid, "key", "Escape")
                assert child.wait(timeout=5) == 0
                count(0)
    print("AF01: installed aliases, PATH and absolute paths in a spaced prefix", flush=True)
    offline = dict(env)
    for k in ["DISPLAY", "DBUS_SESSION_BUS_ADDRESS"]:
        offline.pop(k)
    assert "hex-appfinder" in run(FINDER, "--version", env=offline)
    assert "--toggle-window" in run(FINDER, "--help", env=offline)
    run(FINDER, "-Vq", env=offline)
    run(FINDER, "--bad-option", ok=False, env=offline)
    run(FINDER, "--duration", "bad", ok=False)
    run(FINDER, "-q", ok=False, env=offline)
    with own(SESSION, "--collapsed", "--status-file", status, "--duration", "12",
             env={**env, "DBUS_SESSION_BUS_ADDRESS": "unix:path=" + str(root / "missing")}) as child:
        xid = inspect_mode(child, status, True)
        run("xdotool", "windowfocus", "--sync", xid, "key", "Escape")
        assert child.wait(timeout=5) == 0
    print("AF02: option precedence, status codes and no-bus fallback", flush=True)
    with own(FINDER, "--daemon", "--duration", "80", "--status-file", status) as daemon:
        wait_for(owner, daemon)
        xml = run("gdbus", "introspect", "--session", "--dest", NAME, "--object-path", OBJECT, "--xml")
        assert all(s in xml for s in ["OpenWindow", "ToggleWindow", "Quit"])
        count(0, daemon)
        assert "InvalidArgs" in run("dbus-send", "--session", "--print-reply", "--dest=" + NAME,
            OBJECT, NAME + ".OpenWindow", "string:bad", ok=False)
        assert "UnknownMethod" in call("Missing", ok=False)
        assert "UnknownObject" in call("OpenWindow", "true", "bad", path=OBJECT + "/wrong", ok=False)
        count(0, daemon)
        call("OpenWindow", "false", "af01_TEST_TIME42")
        xid = inspect_mode(daemon, status, True)
        assert "af01_TEST_TIME42" in run("xprop", "-id", xid, "_NET_STARTUP_ID")
        assert xid in count(1, daemon)
        run(FINDER, "--replace", env={k: v for k, v in env.items() if k != "DISPLAY"})
        run(FINDER, "--daemon")
        assert xid in count(1, daemon)
        call("ToggleWindow", "true", "")
        count(0, daemon)
        run(FINDER, "--toggle-window", env={**env, "DESKTOP_STARTUP_ID": "client_TIME99"})
        xid = inspect_mode(daemon, status, False)
        assert "client_TIME99" in run("xprop", "-id", xid, "_NET_STARTUP_ID")
        print("AF03: typed calls, errors, startup context and replies", flush=True)
        with own(FINDER, "-ct", "--disable-server", "--duration", "2") as other:
            count(2, daemon, other)
            assert other.wait(timeout=6) == 0
            count(1, daemon)
        run(FINDER, "-t")
        count(0, daemon)
        assert owner()
        for enabled, single in [(True, False), (False, True), (False, False), (True, True)]:
            # A disabled idle daemon must exit. Set policy with a window open.
            run(FINDER, "-c")
            policy("enable-service", enabled)
            policy("single-window", single)
            run(FINDER)
            if enabled and single:
                assert len(count(1, daemon)) == 1
                run(FINDER, "-t")
            else:
                run(FINDER, "-t")
                wait_for(lambda: len(json.loads(status.read_text())["dialogs"]) == 3, daemon)
                policy("enable-service", True)
                for win in count(3, daemon):
                    run("xdotool", "windowfocus", "--sync", win, "key", "Escape")
            count(0, daemon)
        print("AF05: all service and single-window combinations", flush=True)
        run(FINDER)
        run(FINDER, "-qt")
        assert daemon.wait(timeout=6) == 0
        wait_for(lambda: not owner())
        count(0)
    with own(FINDER, "--duration", "20") as first, own(FINDER, "--duration", "20") as second:
        wait_for(lambda: first.poll() is not None or second.poll() is not None)
        loser, winner = (first, second) if first.poll() is not None else (second, first)
        assert loser.returncode == 0 and winner.poll() is None
        count(1, winner)
        run(FINDER, "--quit")
        assert winner.wait(timeout=6) == 0
    wait_for(lambda: not owner())
    print("AF04: simultaneous election, forwarding, standalone and restart", flush=True)
    with own(FINDER, "--daemon", "--duration", "20") as child:
        wait_for(owner, child)
        for _ in range(2):
            run(FINDER, "-t")
            count(1, child)
            run(FINDER, "-t")
            count(0, child)
        policy("enable-service", False)
        assert child.wait(timeout=6) == 0
    wait_for(lambda: not owner())
    with own(FINDER, "-c", "--duration", "20") as child:
        xid = next(iter(count(1, child)))
        run("xdotool", "windowfocus", "--sync", xid, "key", "Escape")
        assert child.wait(timeout=6) == 0
        assert not owner()
    # Exercise a disconnect without terminating the surrounding session bus.
    with own("dbus-daemon", "--session", "--nofork", "--print-address=1",
             stdout=sp.PIPE, text=True) as bus:
        address = bus.stdout.readline().strip()
        assert address.startswith("unix:")
        with own(FINDER, "--duration", "20", env={**env, "DBUS_SESSION_BUS_ADDRESS": address}) as child:
            count(1, child)
            bus.terminate()
            bus.wait(timeout=3)
            assert child.wait(timeout=6) == 1
            count(0)
    run(SESSION, "--uninstall", "--prefix", prefix, "--config", config)
    print("AF06: hidden startup, repeated reopen, quit and service retirement", flush=True)


def main():
    with tempfile.TemporaryDirectory(prefix="hexface-af-") as path:
        home = Path(path)
        env = {"HOME": path, "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "XDG_CURRENT_DESKTOP": "XFCE",
             "DBUS_SYSTEM_BUS_ADDRESS": "unix:path=" + str(home / "no-system-bus")}
        for key, folder in [("CONFIG_HOME", "config"), ("DATA_HOME", "data"), ("STATE_HOME", "state"),
                           ("CACHE_HOME", "cache"), ("RUNTIME_DIR", "runtime")]:
            (home / folder).mkdir(mode=0o700)
            env["XDG_" + key] = str(home / folder)
        sp.run(["dbus-run-session", "--", "xvfb-run", "-a", "-s", "-screen 0 1024x768x24 -nolisten tcp",
                sys.executable, Path(__file__).resolve(), FINDER, SESSION, "--private"], env=env, check=True, timeout=130)


if __name__ == "__main__":
    private() if sys.argv[3:] == ["--private"] else main()
