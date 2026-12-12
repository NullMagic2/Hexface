#!/usr/bin/python3
"""Exercise HC01–HC06 with separate temporary profiles and private bus daemons."""
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import time
import xml.etree.ElementTree as ET

from gi.repository import Gio, GLib

BIN = Path(sys.argv[1] if len(sys.argv) > 1 else 'target/debug').resolve()
DAEMON = BIN / 'hexconfd'
CLIENT = BIN / 'hexconf'
SERVICE = 'org.xfce.Xfconf'
PATH = '/org/xfce/Xfconf'
DBUS = 'org.freedesktop.DBus'
V = GLib.Variant
CHANNEL = 'hexface-test'


def headless():
    for command in (DAEMON, CLIENT):
        for flag in ('--help', '-h', '-V', '--version', '--invalid'):
            p = sp.run([command, flag], env={}, capture_output=True, timeout=3)
            assert (p.returncode == 0) == (flag != '--invalid'), p
            assert command.name.encode() in (p.stdout + p.stderr)


def call(bus, method, signature='', *args, interface=SERVICE):
    return bus.call_sync(SERVICE, PATH, interface, method, V('(' + signature + ')', args),
                         None, Gio.DBusCallFlags.NO_AUTO_START, 3000)


def error(bus, *args):
    try:
        call(bus, *args)
    except GLib.Error as exc:
        name = Gio.DBusError.get_remote_error(exc)
        assert name, exc
        return name
    raise AssertionError(args)


def owner(bus):
    try:
        return bus.call_sync(DBUS, '/org/freedesktop/DBus', DBUS, 'GetConnectionUnixProcessID',
                             V('(s)', (SERVICE,)), None, 0, 1000).unpack()[0]
    except GLib.Error as exc:
        if Gio.DBusError.get_remote_error(exc) != DBUS + '.Error.NameHasNoOwner':
            raise
        return None


def contract(bus):
    xml = call(bus, 'Introspect', interface=DBUS + '.Introspectable').unpack()[0]
    iface = ET.fromstring(xml).find(f"./interface[@name='{SERVICE}']")
    wire = {(m.tag, m.get('name')): [(a.get('direction'), a.get('name'), a.get('type'))
                                     for a in m.findall('arg')] for m in iface}
    assert len(wire) == 9
    errors = [error(bus, 'UnknownMethod'), error(bus, 'SetProperty', 'sss', CHANNEL, '/a', 'bad'),
              error(bus, 'GetProperty', 'ss', CHANNEL, '/missing'),
              error(bus, 'ResetProperty', 'ssb', CHANNEL, '/', False)]
    for channel, key in [('', '/p'), ('bad/name', '/p'), ('a<b', '/p'), (CHANNEL, ''),
                         (CHANNEL, '/'), (CHANNEL, 'p'), (CHANNEL, '//p'), (CHANNEL, '/p//q'),
                         (CHANNEL, '/p/'), (CHANNEL, '/é'), (CHANNEL, '/a b')]:
        errors.append(error(bus, 'GetProperty', 'ss', channel, key))
    assert not call(bus, 'PropertyExists', 'ss', 'a-_{x}|,[y].:', '/<x>/a-_{x}|,[y].:').unpack()[0]
    for base in ('', '/'):
        assert call(bus, 'GetAllProperties', 'ss', CHANNEL, base).unpack() == ({},)
    return wire, errors


def read(bus, path):
    return call(bus, 'GetProperty', 'ss', CHANNEL, path).get_child_value(0).get_variant()


def values(bus, env):
    basic = [V('y', 255), V('b', False), V('i', 0), V('d', -0.125), V('s', ''), V('s', 'Olá 🌎')]
    for sig, bits in [('n', 16), ('i', 32), ('x', 64)]:
        basic.extend([V(sig, -(1 << (bits-1))), V(sig, (1 << (bits-1))-1)])
    for sig, bits in [('q', 16), ('u', 32), ('t', 64)]:
        basic.append(V(sig, (1 << bits)-1))
    for val in basic + [V('av', []), V('av', basic), V('as', []), V('as', ['a', 'b'])]:
        call(bus, 'SetProperty', 'ssv', CHANNEL, '/typed', val)
        result = read(bus, '/typed')
        assert result.equal(val), (val, result)
        if val.get_type_string() != 'as':
            sp.run([CLIENT, '-c', CHANNEL, '-p', '/typed'], env=env, timeout=4,
                   check=True, stdout=sp.DEVNULL)
    saved = read(bus, '/typed')
    for bad in [V('d', float('inf')), V('s', 'x' * 65536), V('av', [V('av', [])]),
                V('av', [V('y', 1)] * 4096), V('v', V('s', 'invalid')), V('(ii)', (1, 2))]:
        assert error(bus, 'SetProperty', 'ssv', CHANNEL, '/typed', bad) == DBUS + '.Error.InvalidArgs'
        assert read(bus, '/typed').equal(saved)


def interoperability(bus, env):
    events = []
    sub = bus.signal_subscribe(SERVICE, SERVICE, None, PATH, CHANNEL, Gio.DBusSignalFlags.NONE,
                               lambda _, sender, path, iface, name, params: events.append((name, params)))
    try:
        sp.run(['xfconf-query', '-c', CHANNEL, '-p', '/key', '-n', '-t', 'string', '-s', 'Hexface'],
               env=env, check=True, timeout=5)
        assert sp.check_output([CLIENT, '-c', CHANNEL, '-p', '/key'], env=env, timeout=5) == b'Hexface\n'
        for path in ('/key', '/key/sub', '/keys'):
            call(bus, 'SetProperty', 'ssv', CHANNEL, path, V('s', 'Hexface'))
        assert call(bus, 'PropertyExists', 'ss', CHANNEL, '/key').unpack() == (True,)
        assert call(bus, 'PropertyExists', 'ss', CHANNEL, '/sibling').unpack() == (False,)
        assert call(bus, 'IsPropertyLocked', 'ss', CHANNEL, '/key').unpack() == (False,)
        assert call(bus, 'ListChannels').unpack() == ([CHANNEL],)
        assert call(bus, 'GetAllProperties', 'ss', CHANNEL, '/key').unpack() == (
            {'/key': 'Hexface', '/key/sub': 'Hexface'},)
        call(bus, 'ResetProperty', 'ssb', CHANNEL, '/key', True)
        assert read(bus, '/keys').unpack() == 'Hexface'
        assert error(bus, 'GetProperty', 'ss', CHANNEL, '/key/sub') == SERVICE + '.Error.PropertyNotFound'
        deadline = time.monotonic() + 2
        while len(events) < 5 and time.monotonic() < deadline:
            GLib.MainContext.default().iteration(False)
            time.sleep(.005)
        assert [(name, args.get_type_string(), args.unpack()[1]) for name, args in events] == [
            ('PropertyChanged', '(ssv)', '/key'), ('PropertyChanged', '(ssv)', '/key/sub'),
            ('PropertyChanged', '(ssv)', '/keys'), ('PropertyRemoved', '(ss)', '/key/sub'),
            ('PropertyRemoved', '(ss)', '/key')], events
    finally:
        bus.signal_unsubscribe(sub)


def session(provider, expected=None):
    with tempfile.TemporaryDirectory() as tmp:
        env = dict(HOME=tmp, PATH='/usr/bin:/bin', LC_ALL='C.UTF-8', XDG_RUNTIME_DIR=tmp,
                   XDG_CONFIG_HOME=tmp + '/config', XDG_CONFIG_DIRS=tmp + '/empty',
                   XDG_DATA_HOME=tmp + '/data', XDG_CACHE_HOME=tmp + '/cache')
        daemon = sp.Popen(['dbus-daemon', '--session', '--nofork', '--print-address=1',
                           '--address=unix:path=' + tmp + '/bus'], env=env, stdout=sp.PIPE, text=True)
        children = []
        try:
            addr = env['DBUS_SESSION_BUS_ADDRESS'] = daemon.stdout.readline().strip()
            assert addr.startswith('unix:path=' + tmp + '/bus')
            flags = Gio.DBusConnectionFlags
            bus = Gio.DBusConnection.new_for_address_sync(
                addr, flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION)
            bus.set_exit_on_close(False)
            for _ in range(2 if expected else 1):
                children.append(sp.Popen([provider, '--memory'] if expected else [provider], env=env, stderr=sp.PIPE, text=True))
            for _ in range(200):
                pid = owner(bus)
                if pid:
                    break
                time.sleep(.01)
            winner = next((p for p in children if p.pid == pid), None)
            assert winner, [(p.poll(), p.stderr.read() if p.poll() is not None else '') for p in children]
            if not expected:
                children.append(sp.Popen([DAEMON, '--memory'], env=env, stderr=sp.PIPE, text=True))
            loser = next(p for p in children if p != winner)
            assert loser.wait(3) != 0 and 'already has an owner' in loser.stderr.read()
            actual = contract(bus)
            if expected:
                assert actual == expected, (actual, expected)
                interoperability(bus, env)
                values(bus, env)
                call(bus, 'ResetProperty', 'ssb', CHANNEL, '/', True)
                assert call(bus, 'ListChannels').unpack() == ([],)
            assert owner(bus) == winner.pid
            daemon.terminate()
            daemon.wait(3)
            if expected:
                assert winner.wait(3) == 0, winner.stderr.read()
            return actual
        finally:
            for p in [daemon, *children]:
                if p.poll() is None:
                    p.kill()
                p.wait(3)


if __name__ == '__main__':
    headless()
    upstream = Path(os.environ.get('XFCONFD', '/usr/lib/x86_64-linux-gnu/xfce4/xfconf/xfconfd'))
    session(DAEMON, session(upstream))
    print('HC01–HC06 passed on isolated buses with xfconfd, xfconf-query and HexTk.')
