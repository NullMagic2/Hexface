#!/usr/bin/python3
"""HC13–HC18. All services, profiles and subscriptions are private to the test."""
from pathlib import Path
import signal
import tempfile
import time
import xml.etree.ElementTree as ET

from gi.repository import GLib
from test_service import SERVICE, PATH, Gio, V, call, error
from test_storage import DAEMON, UPSTREAM, USER, STEM, get, put, session, set_value


def tree(bus, name, base="/"):
    return call(bus, "GetAllProperties", "ss", name, base).unpack()[0]


def reset(bus, name, path, recursive=True):
    call(bus, "ResetProperty", "ssb", name, path, recursive)


def queries(tmp, provider):
    put(tmp, "high", "sample", '<property name="empty" type="empty"/>'
        '<property name="a" type="int" value="2"><property name="child" type="bool" value="true"/></property>'
        '<property name="ab" type="string" value="other"/>')
    put(tmp, "low", "sample", '<property name="extra" type="uint" value="9"/>')
    put(tmp, "user", "sample", '<property name="a" type="int" value="3"/>')
    with session(tmp, provider) as bus:
        assert call(bus, "ListChannels").unpack()[0].count("sample") == 1
        assert tree(bus, "sample", "/empty") == {}
        assert tree(bus, "sample", "") == tree(bus, "sample")
        assert tree(bus, "sample", "/a") == {"/a": 3, "/a/child": True}
        assert error(bus, "GetAllProperties", "ss", "sample", "/absent") == SERVICE + ".Error.PropertyNotFound"
        return tree(bus, "sample")


def resets(tmp):
    put(tmp, "high", "settings", '<property name="a" type="int" value="10">'
        f'<property name="fixed" type="int" value="1" locked="{USER}"/></property>')
    file = put(tmp, "user", "settings", '<property name="a" type="int" value="20">'
               '<property name="nested" type="empty"><property name="leaf" type="int" value="1"/></property>'
               '<property name="b" type="string" value="keep"/></property>'
               '<property name="ab" type="int" value="2"/>')
    with session(tmp) as bus:
        reset(bus, "settings", "/a", False)
        assert tree(bus, "settings") == {"/a": 10, "/a/fixed": 1, "/a/b": "keep",
                                         "/a/nested/leaf": 1, "/ab": 2}
        reset(bus, "settings", "/a/nested/leaf", False)
        assert error(bus, "GetAllProperties", "ss", "settings", "/a/nested") == SERVICE + ".Error.PropertyNotFound"
    saved = ET.parse(file)
    assert saved.find("./property[@name='a']").get("type") == "empty"
    assert saved.find(".//property[@name='nested']") is None
    assert saved.find(".//property[@name='fixed']") is None
    with session(tmp) as bus:
        reset(bus, "settings", "/a")
        assert tree(bus, "settings") == {"/a": 10, "/a/fixed": 1, "/ab": 2}
        reset(bus, "settings", "/")
        assert tree(bus, "settings") == {"/a": 10, "/a/fixed": 1}
        assert "settings" in call(bus, "ListChannels").unpack()[0]
        set_value(bus, "transient", "/new", "pending")
        assert "transient" in call(bus, "ListChannels").unpack()[0]
        reset(bus, "transient", "/")
        assert "transient" not in call(bus, "ListChannels").unpack()[0]
    assert not file.exists() and not (file.parent / "transient.xml").exists()


def notifications(tmp, provider):
    put(tmp, "high", "events", '<property name="a" type="string" value="default"/>')
    with session(tmp, provider) as bus:
        flags = Gio.DBusConnectionFlags
        other = Gio.DBusConnection.new_for_address_sync(
            f"unix:path={tmp}/bus", flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION)
        other.set_exit_on_close(False)
        logs = [[], []]
        def subscribe(conn, log):
            sub = conn.signal_subscribe(SERVICE, SERVICE, None, PATH, "events",
                                        Gio.DBusSignalFlags.NONE,
                                        lambda _, sender, path, iface, name, args: log.append((name, args.unpack()[1:])))
            call(conn, "ListChannels")
            return sub
        subs = [(conn, subscribe(conn, log)) for conn, log in zip((bus, other), logs)]
        try:
            for value in ("one", "one", "two"):
                set_value(bus, "events", "/a", value)
            set_value(other, "events", "/a/z", "first child")
            set_value(other, "events", "/a/child", "second child")
            set_value(bus, "events", "/a/z/leaf", "nested")
            reset(bus, "events", "/a")
            set_value(other, "events", "/end", "done")
            deadline = time.monotonic() + 3
            while time.monotonic() < deadline:
                GLib.MainContext.default().iteration(False)
                if all(log and log[-1][1][0] == "/end" for log in logs):
                    break
                time.sleep(.003)
            assert logs[0] == logs[1] and len(logs[0]) == 10, logs
            return logs[0]
        finally:
            for conn, sub in subs:
                conn.signal_unsubscribe(sub)
            other.close_sync()


def burst(tmp):
    data = tmp / "user" / STEM / "burst.xml"
    text = 'Olá & <> " \t\r\n'
    precise = 1.2345678901234567
    with session(tmp) as bus:
        started = time.monotonic()
        set_value(bus, "burst", "/old", "first")
        for i in range(20):
            call(bus, "SetProperty", "ssv", "burst", "/counter", V("i", i))
        call(bus, "SetProperty", "ssv", "burst", "/scale", V("d", precise))
        call(bus, "SetProperty", "ssv", "burst", "/items", V("av", [V("s", text), V("u", 27)]))
        assert get(bus, "burst", "/counter") == 19
        assert "burst" in call(bus, "ListChannels").unpack()[0]
        time.sleep(2)
        set_value(bus, "burst", "/old", "last")
        assert not data.exists()
        while not data.exists() and time.monotonic() - started < 6.8:
            time.sleep(.025)
        assert data.exists() and 4.95 <= time.monotonic() - started < 6.8
        inode = data.stat().st_ino
    assert data.stat().st_ino == inode
    with session(tmp, UPSTREAM) as bus:
        actual = tree(bus, "burst")
        assert actual == {"/old": "last", "/counter": 19, "/scale": precise, "/items": [text, 27]}, actual


def retry(tmp):
    original = put(tmp, "user", "retry", '<property name="value" type="string" value="previous"/>')
    before = original.read_bytes()
    with session(tmp) as bus:
        set_value(bus, "retry", "/value", "pending")
        set_value(bus, "independent", "/value", "saved")
        # Simulate a competing writer. The saved original and competing edit
        # must both survive while the daemon retains its pending value.
        backup = original.with_suffix(".backup")
        original.rename(backup)
        other = before.replace(b"previous", b"competing")
        original.write_bytes(other)
        other_file = original.parent / "independent.xml"
        deadline = time.monotonic() + 7
        while not other_file.exists() and time.monotonic() < deadline:
            time.sleep(.05)
        assert other_file.is_file()
        assert get(bus, "retry", "/value") == "pending"
        assert original.read_bytes() == other and backup.read_bytes() == before
        assert not list(original.parent.glob("*.tmp"))
        backup.replace(original)
        deadline = time.monotonic() + 7
        while original.read_bytes() == before and time.monotonic() < deadline:
            time.sleep(.05)
        assert ET.parse(original).find("./property").get("value") == "pending"
    with session(tmp) as bus:
        assert get(bus, "retry", "/value") == "pending"


def shutdown(tmp):
    for index, sig in enumerate((None, signal.SIGTERM, signal.SIGINT, signal.SIGHUP, signal.SIGQUIT)):
        with session(tmp, stop_signal=sig) as bus:
            set_value(bus, "shutdown", "/last", str(index))
        with session(tmp) as bus:
            assert get(bus, "shutdown", "/last") == str(index)


if __name__ == "__main__":
    for compare in (queries, notifications):
        with tempfile.TemporaryDirectory() as tmp:
            expected = compare(Path(tmp), UPSTREAM)
        with tempfile.TemporaryDirectory() as tmp:
            actual = compare(Path(tmp), DAEMON)
        assert actual == expected, (actual, expected)
    for check in (resets, burst, retry, shutdown):
        with tempfile.TemporaryDirectory() as tmp:
            check(Path(tmp))
    print("HC13–HC18 private-bus checks passed with two subscribers, XML readback and graceful shutdown.")
