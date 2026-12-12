#!/usr/bin/python3
"""Private GSettings fixture for tests/gsettings.rs. Never install a module."""
from pathlib import Path
import os
import shlex
import subprocess as sp
import sys
import tempfile
import time

from test_service import DAEMON, Gio, GLib, call
from test_storage import UPSTREAM, profile, put, session

SCHEMA = """<schemalist>
  <schema id="org.hexface.Check" path="/org/hexface/check/">
    <key name="enabled" type="b"><default>false</default></key>
    <key name="position" type="(ii)"><default>(0,0)</default></key>
    <key name="locked" type="i"><default>1</default></key>
    <key name="label" type="s"><default>'original'</default></key>
  </schema>
</schemalist>"""


def module(tmp):
    repo = Path(__file__).resolve().parent.parent
    source = next(p / "xfconf-4.20.0" for p in
                  (repo / "reference/upstream", repo / "work/xfce-native/upstream")
                  if (p / "xfconf-4.20.0/gsettings-backend").is_dir())
    (tmp / "check.gschema.xml").write_text(SCHEMA)
    sp.run(["glib-compile-schemas", "--strict", tmp], check=True)
    flags = shlex.split(sp.check_output(["pkg-config", "--libs", "--cflags", "gio-2.0"],
                                       text=True))
    sp.run(["cc", "-shared", "-fPIC", "-DXFCONF_EXPORT=", "-include", "xfconf/xfconf.h",
            "-DHAVE_STRING_H", "-DHAVE_STDLIB_H", "-DHAVE_ERRNO_H", "-I", source,
            source / "gsettings-backend/xfconf-giomodule.c",
            source / "gsettings-backend/xfconf-gsettings-backend.c",
            source / "common/xfconf-gvaluefuncs.c", "-o", tmp / "libxfconf-gsettings.so",
            *flags, "-l:libxfconf-0.so.3", "-Wl,-z,defs"], check=True)


def native():
    settings = Gio.Settings.new("org.hexface.Check")
    assert not settings.is_writable("locked") and settings.get_int("locked") == 7
    assert settings.is_writable("enabled")
    assert not settings.get_boolean("enabled")
    settings.delay()
    assert settings.set_boolean("enabled", True)
    assert settings.set_value("position", GLib.Variant("(ii)", (3, 5)))
    settings.apply()
    Gio.Settings.sync()
    seen = []
    subscription = settings.connect("changed::label",
                                    lambda obj, key: seen.append(obj.get_string(key)))
    assert settings.get_string("label") == "original"
    print("ready", flush=True)
    end = time.monotonic() + 12
    while not seen and time.monotonic() < end:
        GLib.MainContext.default().iteration(False)
        time.sleep(.005)
    assert seen == ["from Rust"], seen
    settings.disconnect(subscription)
    assert not settings.get_boolean("enabled")
    assert settings.get_value("position").unpack() == (8, 13)
    print("received", flush=True)
    assert sys.stdin.readline().strip() == "finish"
    end = time.monotonic() + 2
    while settings.get_string("label") != "original" and time.monotonic() < end:
        GLib.MainContext.default().iteration(False)
        time.sleep(.005)
    assert settings.get_string("label") == "original" and seen == ["from Rust"]


def exercise(tmp, provider, binary, modules):
    put(tmp, "high", "gsettings",
        '<property name="org" type="empty"><property name="hexface" type="empty">'
        '<property name="check" type="empty">'
        '<property name="locked" type="int" value="7" unlocked="no-such-user-73"/>'
        '</property></property></property>')
    env = dict(profile(tmp), DBUS_SESSION_BUS_ADDRESS=f"unix:path={tmp}/bus",
               GIO_USE_VFS="local", GIO_EXTRA_MODULES=str(modules), GSETTINGS_BACKEND="xfconf",
               GSETTINGS_SCHEMA_DIR=str(modules), HEXFACE_GIO_FIXTURE=str(tmp))
    with session(tmp, provider) as bus:
        args = [sys.executable, "-B", __file__, DAEMON.parent, "--native"]
        with sp.Popen(args, env=env, stdout=sp.PIPE, stdin=sp.PIPE, text=True) as gio:
            try:
                assert gio.stdout.readline().strip() == "ready"
                # Both values must exist on the actual bus, even if a fallback
                # backend was available to GIO.
                def read(key):
                    return call(bus, "GetProperty", "ss", "gsettings",
                                "/org/hexface/check/" + key).unpack()[0]
                assert read("enabled") is True and read("position") == "(3, 5)"
                sp.run([binary, "--exact", "gsettings_clients", "--nocapture"], env=env,
                       check=True, timeout=10)
                assert gio.stdout.readline().strip() == "received"
                sp.run(["xfconf-query", "-c", "gsettings", "-p", "/org/hexface/check/label",
                        "-r"], env=env, check=True, timeout=4)
                gio.stdin.write("finish\n")
                gio.stdin.flush()
                assert gio.wait(4) == 0
            finally:
                if gio.poll() is None:
                    gio.kill()
        print(provider.name, "native and Rust GSettings clients passed", flush=True)


if __name__ == "__main__":
    if sys.argv[2] == "--native":
        assert os.environ["HEXFACE_GIO_FIXTURE"] == os.environ["HOME"]
        native()
    else:
        with tempfile.TemporaryDirectory() as directory:
            modules = Path(directory)
            module(modules)
            for provider in (DAEMON, UPSTREAM):
                with tempfile.TemporaryDirectory() as tmp:
                    exercise(Path(tmp), provider, sys.argv[2], modules)
