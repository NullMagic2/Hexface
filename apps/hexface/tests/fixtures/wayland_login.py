"""Module: hexface.tests.wayland_login
Purpose: Exercise a dedicated compositor login and an independent optional XWayland guest.
Created: 2026-12-12
Architecture: The private Sway harness supplies disposable user roots and a session bus.
Only children started by this test and files in those roots can be changed.
"""
import json
import os
from pathlib import Path
import select
import socket
import struct
import subprocess
import sys
import time
from contextlib import contextmanager

def until(sample, process):
    end = time.monotonic() + 15
    while time.monotonic() < end:
        result = sample()
        if result:
            return result
        assert process.poll() is None, (process.args, process.returncode)
        time.sleep(.05)
    raise TimeoutError(process.args)

@contextmanager
def owned(args, **kwargs):
    process = subprocess.Popen(args, **kwargs)
    try:
        yield process
    finally:
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()

def main():
    runtime = Path(os.environ['XDG_RUNTIME_DIR']).resolve()
    home = Path(os.environ['HOME']).resolve()
    assert runtime.parent == home and home.name.startswith('hextk-private-wayland-')
    assert os.environ.get('HEXTK_WAYLAND_PRIVATE') == '1' and 'DISPLAY' not in os.environ
    assert os.environ['WLR_BACKENDS'] == 'headless'
    assert all(Path(os.environ[k]).resolve().is_relative_to(home) for k in ['XDG_CONFIG_HOME','XDG_DATA_HOME'])
    prefix = home / 'prefix with space'
    config = home / 'config' / 'scales.json'
    status = home / 'status.json'
    tool = Path(sys.argv[1]).resolve()
    subprocess.run([tool, '--install','--prefix',prefix,'--config',config],check=True)
    if '--power' in sys.argv:
        subprocess.run([tool.with_name('hex-power-manager'), '--stage', prefix],check=True)
    manager = prefix / 'bin' / tool.name
    entry = home / 'data/wayland-sessions/hexface.desktop'
    assert '--start-wayland-session' in entry.read_text()
    # A socket and even a valid registry roundtrip cannot stand in for required globals.
    missing = runtime / 'missing-compositor'
    with socket.socket(socket.AF_UNIX) as server:
        server.bind(str(missing))
        server.listen(1)
        server.settimeout(5)
        with owned([manager,'--session','--backend','wayland','--status-file',status],
                   env=dict(os.environ,WAYLAND_DISPLAY=str(missing),DISPLAY=':9999'),
                   stderr=subprocess.PIPE) as rejected:
            with server.accept()[0] as connection:
                connection.settimeout(5)
                # Registry and sync requests can arrive in separate reads.
                requests = bytearray()
                while len(requests)<24:
                    chunk = connection.recv(24-len(requests))
                    assert chunk, "Wayland client disconnected before sync"
                    requests.extend(chunk)
                callback=struct.unpack_from('=I',requests,20)[0]
                connection.sendall(struct.pack('=III',callback,12<<16,1))
                assert rejected.wait(5)!=0
                assert b'protocol missing: wl_compositor' in rejected.stderr.read()
                assert not status.exists()
    print('Incomplete compositor refused before desktop startup even with DISPLAY set',flush=True)
    env = dict(os.environ, HEXFACE_SWAY=str(Path(os.environ['HEXTK_SWAYMSG']).with_name('sway')))
    for key in ['WAYLAND_DISPLAY','SWAYSOCK','XAUTHORITY','DBUS_SESSION_BUS_ADDRESS']:
        env.pop(key,None)
    def state():
        return json.loads(status.read_text()) if status.exists() else {}
    with owned([manager,'--start-wayland-session','--duration','30','--status-file',status],env=env) as session:
        until(lambda: state().get('managed_session',{}).get('ready'),session)
        value=state()
        assert value['managed_session']['compositor']=='owned-sway'
        assert not value['display_dependency'] and len(value['surfaces'])==2
        assert value['capability_manifest']['xwayland']['native_backend'] is False
        assert not value['color']['unified_available']
        assert subprocess.run([manager,'--select-desktop-platform','x11']).returncode != 0
        child = value['process_id']
        child_env = (Path('/proc') / str(child) / 'environ').read_bytes().split(b'\0')
        assert not any(k.startswith((b'DISPLAY=',b'XAUTHORITY=')) for k in child_env)
        guest = {**env, **{os.fsdecode(k):os.fsdecode(v) for k,v in (pair.split(b'=',1) for pair in child_env if b'=' in pair) if k in (b'WAYLAND_DISPLAY',b'SWAYSOCK',b'DBUS_SESSION_BUS_ADDRESS')}}
        endpoint=Path(guest['WAYLAND_DISPLAY'])
        assert endpoint.exists() and endpoint.parent.parent==runtime
        if '--power' in sys.argv:
            for role in ['org.xfce.PowerManager', 'org.freedesktop.PowerManagement', 'org.xfce.ScreenSaver']:
                def owned_role():
                    return b'(true,)' in subprocess.check_output(['/usr/bin/gdbus','call','--session',
                        '--dest','org.freedesktop.DBus','--object-path','/org/freedesktop/DBus',
                        '--method','org.freedesktop.DBus.NameHasOwner',role],env=guest)
                until(owned_role,session)
            def power_slot():
                for path in runtime.glob("hf-panel-*"):
                    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as client:
                        client.connect(str(path))
                        return True
                return False
            until(power_slot,session)
            print('Both power providers and the native power panel joined the private Wayland login',flush=True)
        def bar():
            output=subprocess.check_output([os.environ['HEXTK_SWAYMSG'],'-r','-t','get_bar_config'],env=guest)
            return json.loads(output)
        bar_id=until(bar,session)[0]
        bar_config=json.loads(subprocess.check_output([os.environ['HEXTK_SWAYMSG'],'-r','-t','get_bar_config',bar_id],env=guest))
        assert bar_config['position']=='bottom'
        def reserved():
            workspaces=json.loads(subprocess.check_output([os.environ['HEXTK_SWAYMSG'],'-r','-t','get_workspaces'],env=guest))
            outputs=json.loads(subprocess.check_output([os.environ['HEXTK_SWAYMSG'],'-r','-t','get_outputs'],env=guest))
            heights={o['name']:o['rect']['height'] for o in outputs}
            return len(workspaces)==2 and all(w['rect']['y']==0 and heights[w['output']]-w['rect']['height']==36 for w in workspaces)
        until(reserved,session)
        assert value['capability_manifest']['managed_wayland_session']['available'] is True
        print('Dedicated Sway login presented two native outputs, acquired leases and configured the bottom bar',flush=True)
        if '--xwayland' in sys.argv:
            with owned(['/usr/bin/Xwayland','-displayfd','1','-geometry','320x180','-nolisten','tcp','-noreset'],env=guest,stdout=subprocess.PIPE) as xserver:
                assert select.select([xserver.stdout],[],[],10)[0]
                number=xserver.stdout.readline().strip()
                assert number.isdigit()
                xenv=dict(guest,DISPLAY=':'+number.decode())
                with owned(['/usr/bin/xmessage','-title','Hexface guest','-buttons','OK','Private XWayland guest'],env=xenv) as guest_app:
                    until(lambda:b'Hexface guest' in subprocess.check_output(['/usr/bin/xwininfo','-root','-tree'],env=xenv),guest_app)
                    until(lambda:b'Xwayland' in subprocess.check_output([os.environ['HEXTK_SWAYMSG'],'-r','-t','get_tree'],env=guest),xserver)
                    assert state()['process_id']==child and state()['managed_session']['ready']
                    print('Independent rootful XWayland guest mapped an X client alongside the unchanged native desktop',flush=True)
        subprocess.run([prefix/'bin/hex-desktop','--quit'],env=guest,check=True)
        assert session.wait(10)==0
        assert state()['phase']=='stopped' and not endpoint.exists()
    subprocess.run([manager,'--uninstall','--prefix',prefix,'--config',config],check=True)
    assert not entry.exists()
    print('Clean shutdown and owned login-entry removal passed')

if __name__ == '__main__':
    main()
