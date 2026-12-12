#!/usr/bin/python3
"""Exercise the managed activation tree with copied, disposable Xfconf channels."""
import os
from pathlib import Path
import shutil
import subprocess as sp
import tempfile
import time

from test_storage import (DAEMON, UPSTREAM, USER, STEM, profile, put, session,
                          get, locked, refused, set_value)
from test_service import Gio, owner, SERVICE

CHANNELS = ("xfce4-session", "xfce4-panel", "xfce4-desktop", "xfce4-appfinder",
            "xfce4-notifyd", "xfce4-keyboard-shortcuts", "xfwm4", "xsettings",
            "displays", "pointers", "keyboards", "xfce4-power-manager", "foreign")
SHORTCUT = "/commands/custom/<Super>f"


def client(root, provider, previous, new):
    flags = Gio.DBusConnectionFlags
    bus = Gio.DBusConnection.new_for_address_sync(
        os.environ["DBUS_SESSION_BUS_ADDRESS"], flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION)
    bus.set_exit_on_close(False)
    prefix = [DAEMON, "--profile", root]
    pid = owner(bus)
    assert pid and Path(f"/proc/{pid}/exe").samefile(provider)
    sp.run(prefix + ["verify"], check=True, timeout=5)
    assert sp.run(prefix + ["rollback"], capture_output=True, timeout=4).returncode
    # An independent C client must observe exactly the same provider and settings.
    assert sp.check_output(["xfconf-query", "-c", "xfce4-keyboard-shortcuts", "-p", SHORTCUT],
                           text=True, timeout=5).strip() == "hex-appfinder"
    for channel in CHANNELS:
        assert get(bus, channel, "/future") == "retain & restore", channel
        assert get(bus, channel, "/mode") == previous, channel
        assert get(bus, channel, "/policy") == "fixed"
        assert locked(bus, channel, "/policy")
        refused(bus, channel, "/policy")
        if new != "-":
            set_value(bus, channel, "/mode", new)
    assert owner(bus) == pid
    return pid


def race(provider):
    # All callers hit the same, initially unowned service on a fresh bus.
    calls = [sp.Popen(["gdbus", "call", "--session", "--dest", "org.freedesktop.DBus",
                       "--object-path", "/org/freedesktop/DBus", "--method",
                       "org.freedesktop.DBus.StartServiceByName", SERVICE, "0"],
                      stdout=sp.PIPE, text=True) for _ in range(8)]
    for call in calls:
        output, _ = call.communicate(timeout=5)
        assert call.returncode == 0 and output in ("(uint32 1,)\n", "(uint32 2,)\n"), output
    flags = Gio.DBusConnectionFlags
    bus = Gio.DBusConnection.new_for_address_sync(
        os.environ["DBUS_SESSION_BUS_ADDRESS"], flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION)
    bus.set_exit_on_close(False)
    pid = owner(bus)
    assert pid and Path(f"/proc/{pid}/exe").samefile(provider)
    queued = sp.check_output(["gdbus", "call", "--session", "--dest", "org.freedesktop.DBus",
                             "--object-path", "/org/freedesktop/DBus", "--method",
                             "org.freedesktop.DBus.ListQueuedOwners", SERVICE], text=True, timeout=5)
    assert queued.count("':") == 1 and owner(bus) == pid, queued


def exercise(tmp):
    env = profile(tmp)
    root = tmp / "managed settings"
    prefix = [DAEMON, "--profile", root]
    active = root / "current"

    def invoke(*args, fail=False, environment=env):
        p = sp.run([*prefix, *args], env=environment, text=True, capture_output=True, timeout=20)
        assert (p.returncode != 0) == fail, (args, p.stdout, p.stderr)
        return p

    def run(provider, before, after):
        out = invoke("run", "/usr/bin/python3", "-B", Path(__file__).resolve(), DAEMON.parent,
                     "client", root, provider, before, after)
        pid = int(out.stdout.strip().splitlines()[-1])
        for _ in range(300):
            if not Path(f"/proc/{pid}/exe").exists():
                return
            time.sleep(.01)
        raise AssertionError("provider still running")

    for channel in CHANNELS:
        put(tmp, "high", channel, f'<property name="policy" type="string" value="fixed" locked="{USER}"/>'
            '<property name="mode" type="string" value="default"/>')
        extra = ('<property name="commands" type="empty"><property name="custom" type="empty">'
                 '<property name="&lt;Super&gt;f" type="string" value="hex-appfinder"/>'
                 '</property></property>') if channel == "xfce4-keyboard-shortcuts" else ""
        put(tmp, "original", channel, '<property name="future" type="string" value="retain &amp; restore"/>'
            '<property name="mode" type="string" value="local"/>' + extra)
    shutil.copytree(tmp / "original", tmp / "user")
    readonly = put(tmp, "user", "unchanged", '<property name="value" type="uint" value="9"/>')
    readonly.chmod(0o400)
    initial = readonly.read_bytes()
    invoke("select-xfce", UPSTREAM)
    original = active.resolve()
    run(UPSTREAM, "local", "xfce")
    invoke("select-core", "--user-unit")
    core = active.resolve()
    assert (core / "config/systemd/user/hexface-xfconf.service").read_text().count("BusName=" + SERVICE) == 1
    services = core / "share/dbus-1/services"
    assert [f.name for f in services.iterdir()] == [SERVICE + ".service"]
    sp.run(["dbus-run-session", f"--config-file={core}/session.conf", "--",
            "/usr/bin/python3", "-B", Path(__file__).resolve(), DAEMON.parent, "race", DAEMON],
           check=True, env=env, timeout=12)
    run(DAEMON, "xfce", "core")

    # A competing provider is never displaced by the read-only verification command.
    with session(tmp, UPSTREAM) as bus:
        addr = "unix:path=" + str(tmp / "bus")
        before = owner(bus)
        invoke("verify", environment=dict(env, DBUS_SESSION_BUS_ADDRESS=addr), fail=True)
        assert before == owner(bus)

    (root / "provider-123").mkdir()  # aborted staging, never selected
    (root / ".next-interrupted").symlink_to("provider-123")
    invoke("select-xfce", tmp / "missing", fail=True)
    assert active.resolve() == core
    duplicate = services / "duplicate.service"
    duplicate.write_bytes((services / (SERVICE + ".service")).read_bytes())
    invoke("run", "/usr/bin/true", fail=True)
    duplicate.unlink()
    broken = put(tmp, "user", "damaged", "<invalid>")
    data = broken.read_bytes()
    assert "damaged.xml" in invoke("select-core", fail=True).stderr
    assert broken.read_bytes() == data and active.resolve() == core
    broken.rename(broken.with_suffix(".recover"))
    invoke("rollback")
    assert active.resolve() == original
    run(UPSTREAM, "core", "restored")
    invoke("select-core")
    run(DAEMON, "restored", "-")
    assert readonly.read_bytes() == initial and readonly.stat().st_mode & 0o777 == 0o400
    assert broken.with_suffix(".recover").read_bytes() == data
    print("Managed Core / Xfconf selection, owner, rollback and 13 copied channels passed.")


if __name__ == "__main__":
    import sys
    if len(sys.argv) > 2 and sys.argv[2] == "race":
        race(sys.argv[3])
    elif len(sys.argv) > 2 and sys.argv[2] == "client":
        print(client(*sys.argv[3:]))
    else:
        with tempfile.TemporaryDirectory() as scratch:
            exercise(Path(scratch))
