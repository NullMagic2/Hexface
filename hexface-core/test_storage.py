#!/usr/bin/python3
"""Compare the XML service to xfconfd using disposable profiles only."""
from contextlib import contextmanager
import os
from pathlib import Path
import pwd
import shutil
import subprocess as sp
import tempfile
import time
import xml.etree.ElementTree as ET

from test_service import DAEMON, SERVICE, Gio, V, call, error, owner

STEM = Path("xfce4/xfconf/xfce-perchannel-xml")
UPSTREAM = Path(os.environ.get("XFCONFD", "/usr/lib/x86_64-linux-gnu/xfce4/xfconf/xfconfd"))
USER = pwd.getpwuid(os.getuid()).pw_name


def profile(tmp):
    return dict(HOME=str(tmp), PATH="/usr/bin:/bin", LC_ALL="C.UTF-8",
                XDG_RUNTIME_DIR=str(tmp), XDG_CONFIG_HOME=str(tmp / "user"),
                XDG_CONFIG_DIRS=f"{tmp}/high:{tmp}/low",
                XDG_CACHE_HOME=str(tmp / "cache"), XDG_DATA_HOME=str(tmp / "data"))


@contextmanager
def session(tmp, provider=DAEMON, *args, stop_signal=None):
    env = profile(tmp)
    daemon = sp.Popen(["dbus-daemon", "--session", "--nofork", "--print-address=1",
                       f"--address=unix:path={tmp}/bus"], env=env, stdout=sp.PIPE, text=True)
    process = None
    try:
        addr = env["DBUS_SESSION_BUS_ADDRESS"] = daemon.stdout.readline().strip()
        assert addr.startswith(f"unix:path={tmp}/bus")
        flags = Gio.DBusConnectionFlags
        bus = Gio.DBusConnection.new_for_address_sync(
            addr, flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION)
        bus.set_exit_on_close(False)
        process = sp.Popen([provider, *args], env=env)
        for _ in range(300):
            if owner(bus) == process.pid:
                break
            assert process.poll() is None, provider
            time.sleep(.01)
        assert owner(bus) == process.pid
        yield bus
        assert owner(bus) == process.pid
        if stop_signal:
            process.send_signal(stop_signal)
            process.send_signal(stop_signal)
            assert process.wait(4) == 0
            assert owner(bus) is None
    finally:
        daemon.terminate()
        daemon.wait(4)
        if process:
            try:
                status = process.wait(4)
                if provider == DAEMON:
                    assert status == 0, status
            except sp.TimeoutExpired:
                process.kill()
                process.wait()
                raise


def put(tmp, root, name, contents, policy=""):
    path = tmp / root / STEM / (name + ".xml")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f'<channel name="{name}" version="1.0" {policy}>{contents}</channel>')
    return path


def get(bus, name, key):
    return call(bus, "GetProperty", "ss", name, key).unpack()[0]


def locked(bus, name, key):
    return call(bus, "IsPropertyLocked", "ss", name, key).unpack()[0]


def set_value(bus, name, key, text):
    call(bus, "SetProperty", "ssv", name, key, V("s", text))


def refused(bus, name, key):
    assert error(bus, "SetProperty", "ssv", name, key, V("s", "bad")) == SERVICE + ".Error.PermissionDenied"


def startup(tmp):
    for args in (["-b", "missing"], ["--backends"], ["-b", "memory", "-b", "other"],
                 ["--memory", "-b", "xfce-perchannel-xml"]):
        result = sp.run([DAEMON, *args], env=profile(tmp), capture_output=True, timeout=4)
        assert result.returncode != 0 and b"backend" in result.stderr, result
    (tmp / "user").write_text("not a directory")
    result = sp.run([DAEMON], env=profile(tmp), capture_output=True, timeout=4)
    assert result.returncode != 0 and b"directory" in result.stderr, result


def defaults(tmp, provider):
    put(tmp, "low", "only-low", '<property name="a" type="bool" value="true"/>')
    put(tmp, "low", "mixed", '<property name="key" type="int" value="1"/>'
        '<property name="sibling" type="string" value="low"/>')
    put(tmp, "high", "mixed", '<property name="key" type="int" value="2"/>'
        '<property name="nested" type="empty"><property name="&lt;Alt&gt;F1" '
        'type="string" value="&amp;&quot;&#xA;"/></property>'
        '<property name="array" type="array"><value type="string" value="hello"/>'
        '<value type="uint" value="42"/></property>')
    put(tmp, "high", "managed", '<property name="p" type="int" value="3"/>', f'locked="{USER}"')
    put(tmp, "high", "policy",
        f'<property name="leaf" type="string" value="admin" locked="{USER}"/>'
        f'<property name="open" type="string" value="open" locked="{USER}" unlocked="{USER}"/>'
        '<property name="star" type="string" value="plain" locked="*"/>'
        '<property name="deny" type="bool" value="true" unlocked="no-such-user-73"/>')
    # Use the distribution's real keyboard layout when available.
    keyboard = Path("/etc/xdg") / STEM / "xfce4-keyboard-shortcuts.xml"
    if keyboard.exists():
        shutil.copyfile(keyboard, tmp / "high" / STEM / keyboard.name)
    assert not (tmp / "user").exists()
    with session(tmp, provider) as bus:
        assert get(bus, "only-low", "/a") is True
        mixed = call(bus, "GetAllProperties", "ss", "mixed", "/").unpack()[0]
        assert mixed == {"/key": 2, "/sibling": "low", "/nested/<Alt>F1": '&"\n',
                         "/array": ["hello", 42]}, mixed
        assert locked(bus, "managed", "/missing")
        assert locked(bus, "policy", "/leaf") and locked(bus, "policy", "/deny")
        assert not locked(bus, "policy", "/open") and not locked(bus, "policy", "/star")
        refused(bus, "policy", "/leaf")
        if keyboard.exists():
            keys = call(bus, "GetAllProperties", "ss", keyboard.stem, "/").unpack()[0]
            assert keys
            return keys


def overrides(tmp):
    path = put(tmp, "user", "policy",
               '<property name="leaf" type="string" value="bypass" unlocked="*"/>'
               f'<property name="open" type="string" value="user" locked="{USER}"/>',
               f'locked="{USER}"')
    with session(tmp) as bus:
        assert get(bus, "policy", "/leaf") == "admin"
        assert get(bus, "policy", "/open") == "user"
        assert not locked(bus, "policy", "/open")
        refused(bus, "managed", "/missing")
        assert error(bus, "ResetProperty", "ssb", "policy", "/leaf", False) == SERVICE + ".Error.PermissionDenied"
        set_value(bus, "policy", "/open", "edited")
        set_value(bus, "mixed", "/sibling", "user & < >\n\t")
    assert not any("locked" in attr for el in ET.parse(path).iter() for attr in el.attrib)
    saved = ET.parse(tmp / "user" / STEM / "mixed.xml")
    assert [p.get("name") for p in saved.iter("property")] == ["sibling"]
    put(tmp, "low", "mixed", '<property name="sibling" type="string" value="updated"/>')
    with session(tmp) as bus:
        assert get(bus, "mixed", "/sibling") == "user & < >\n\t"
        assert get(bus, "policy", "/open") == "edited"
        assert get(bus, "policy", "/leaf") == "admin"
        call(bus, "ResetProperty", "ssb", "mixed", "/sibling", False)
        assert get(bus, "mixed", "/sibling") == "updated"
    with session(tmp, UPSTREAM) as bus:
        assert get(bus, "mixed", "/sibling") == "updated"
        assert get(bus, "policy", "/open") == "edited"


def ordered(tmp):
    path = tmp / "user" / STEM / "policy.xml"
    before = path.read_bytes()
    with session(tmp, DAEMON, "-b", "memory", "--backends=xfce-perchannel-xml") as bus:
        assert get(bus, "policy", "/open") == "edited"
        set_value(bus, "policy", "/open", "temporary")
        assert get(bus, "policy", "/open") == "temporary"
        refused(bus, "policy", "/leaf")
        refused(bus, "managed", "/missing")
        assert locked(bus, "managed", "/missing")
    assert path.read_bytes() == before


def branch_reset(tmp):
    put(tmp, "high", "branch", '<property name="group" type="empty">'
        f'<property name="fixed" type="string" value="fixed" locked="{USER}"/>'
        '<property name="free" type="string" value="initial"/></property>')
    put(tmp, "user", "branch", '<property name="group" type="empty">'
        '<property name="fixed" type="string" value="shadow"/>'
        '<property name="free" type="string" value="changed"/></property>'
        '<property name="group2" type="string" value="keep"/>')
    with session(tmp) as bus:
        call(bus, "ResetProperty", "ssb", "branch", "/group", True)
        assert get(bus, "branch", "/group/free") == "initial"
        assert get(bus, "branch", "/group/fixed") == "fixed"
        assert get(bus, "branch", "/group2") == "keep"
    with session(tmp) as bus:
        assert locked(bus, "branch", "/group/fixed")
        assert get(bus, "branch", "/group/free") == "initial"
        assert get(bus, "branch", "/group2") == "keep"


def damaged(tmp):
    with session(tmp) as bus:
        assert get(bus, "only-low", "/a")
        for i, raw in enumerate(('<channel name="bad"', '<channel name="bad" version="2.0"/>',
                                 '<channel name="bad" version="1.0"><value type="int" value="2"/></channel>')):
            name = f"bad{i}"
            raw = raw.replace('"bad"', f'"{name}"')
            file = tmp / "user" / STEM / (name + ".xml")
            file.write_text(raw)
            assert error(bus, "SetProperty", "ssv", name, "/new", V("s", "no")) == SERVICE + ".Error.ReadFailure"
            assert file.read_text() == raw
            assert get(bus, "only-low", "/a")
        file = tmp / "user" / STEM / "only-low.xml"
        file.write_text("<broken")
        assert error(bus, "SetProperty", "ssv", "only-low", "/a", V("s", "no")) == SERVICE + ".Error.WriteFailure"
        assert file.read_text() == "<broken"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        startup(Path(tmp))
    with tempfile.TemporaryDirectory() as tmp:
        expected = defaults(Path(tmp), UPSTREAM)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        assert defaults(root, DAEMON) == expected
        overrides(root)
        ordered(root)
        branch_reset(root)
        damaged(root)
    print("HC07–HC12 passed, including provider order, XML, policy, restarts and malformed input.")
