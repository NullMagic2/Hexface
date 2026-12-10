#!/usr/bin/env python3
"""Module: hex_toolkit.tools.run_wayland_fixture
Purpose: Execute qualification commands inside an explicitly private headless compositor.
Created: 2026-12-10
Architecture: Own Sway, Xfconf-independent session bus and disposable XDG roots; disable
XWayland and host display/service inheritance, and reap every owned child on exit.
"""
import argparse,json,os,shutil,subprocess,tempfile,time
from pathlib import Path


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--sway',type=Path,required=True)
    parser.add_argument('--library-dir',type=Path)
    parser.add_argument('--grim',type=Path)
    parser.add_argument('--evidence',type=Path)
    parser.add_argument('command',nargs=argparse.REMAINDER)
    args=parser.parse_args();command=args.command
    if command[:1]==['--']:command=command[1:]
    if not command:parser.error('A qualification command is required')
    with tempfile.TemporaryDirectory(prefix='hextk-private-wayland-')as directory:
        root=Path(directory);runtime=root/'runtime';runtime.mkdir(mode=0o700)
        for name in ['config','data','cache','state','empty']:(root/name).mkdir()
        env={'PATH':'/usr/bin:/bin','HOME':str(root),'XDG_RUNTIME_DIR':str(runtime),'XDG_SESSION_TYPE':'wayland',
             'XDG_CONFIG_HOME':str(root/'config'),'XDG_CONFIG_DIRS':str(root/'empty'),'XDG_DATA_HOME':str(root/'data'),'XDG_DATA_DIRS':str(root/'empty'),'XDG_CACHE_HOME':str(root/'cache'),'XDG_STATE_HOME':str(root/'state'),
             'WLR_BACKENDS':'headless','WLR_HEADLESS_OUTPUTS':'2','WLR_RENDERER':'pixman','WLR_LIBINPUT_NO_DEVICES':'1',
             'DBUS_SYSTEM_BUS_ADDRESS':'unix:path=/nonexistent-private-wayland-system-bus','HEXTK_WAYLAND_PRIVATE':'1','HEXTK_SWAYMSG':str(args.sway.resolve().with_name('swaymsg'))}
        if args.library_dir:env['LD_LIBRARY_PATH']=str(args.library_dir.resolve())
        if args.grim:env['HEXTK_GRIM']=str(args.grim.resolve())
        if args.evidence:env['HEXTK_WAYLAND_EVIDENCE']=str(args.evidence.resolve())
        config=root/'sway.conf';config.write_text('xwayland disable\noutput HEADLESS-1 mode 640x320 scale 1 position 0 0\noutput HEADLESS-2 mode 800x600 scale 1.5 position 640 0\n')
        bus_config=root/'bus.conf';bus_config.write_text(f'<busconfig><type>session</type><listen>unix:tmpdir={root}</listen><auth>EXTERNAL</auth><apparmor mode="disabled"/><policy context="default"><allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/></policy></busconfig>')
        bus=subprocess.Popen(['dbus-daemon','--nofork','--print-address=1',f'--config-file={bus_config}'],env=env,stdout=subprocess.PIPE,text=True)
        sway=None
        try:
            env['DBUS_SESSION_BUS_ADDRESS']=bus.stdout.readline().strip()
            with (root/'sway.log').open('w')as log:
                sway=subprocess.Popen([str(args.sway.resolve()),'--unsupported-gpu','-d','-c',str(config)],env=env,stdout=log,stderr=log)
                until=time.monotonic()+10
                while True:
                    sockets=[p for p in runtime.glob('wayland-*')if not p.name.endswith('.lock')]
                    ipc=list(runtime.glob('sway-ipc.*.sock'))
                    if sockets and ipc:break
                    if sway.poll()is not None or time.monotonic()>until:raise RuntimeError('Private compositor failed: '+(root/'sway.log').read_text())
                    time.sleep(.02)
                env['WAYLAND_DISPLAY']=str(sockets[0]);env['SWAYSOCK']=str(ipc[0])
                if args.evidence:args.evidence.mkdir(parents=True,exist_ok=True)
                completed=subprocess.run(command,env=env)
                if args.evidence:
                    args.evidence.mkdir(parents=True,exist_ok=True)
                    shutil.copy2(root/'sway.log',args.evidence/'sway.log')
                    (args.evidence/'fixture.json').write_text(json.dumps({'isolation':'headless Sway, no DISPLAY or XWayland, private bus/XDG/runtime','command':command,'returncode':completed.returncode},indent=2)+'\n')
                return completed.returncode
        finally:
            for child in [sway,bus]:
                if child is None:continue
                if child.poll()is None:child.terminate()
                try:child.wait(timeout=3)
                except subprocess.TimeoutExpired:child.kill();child.wait()


if __name__=='__main__':
    raise SystemExit(main())
