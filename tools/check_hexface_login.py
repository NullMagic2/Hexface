#!/usr/bin/env python3
"""Use a disposable home, session bus, Xvfb and optional headless Sway to exercise managed login."""
import argparse
import json
import os
import signal
from pathlib import Path
import subprocess
import tempfile
import time

from stage_hexface_login import ROOT, stage, validate_entry


def wait_for(condition, process):
    until = time.monotonic() + 14
    while not condition():
        if process.poll() is not None or time.monotonic() > until:
            raise RuntimeError("Session exited or timed out before readiness")
        time.sleep(.1)


def mapped():
    tree = subprocess.check_output(["xwininfo", "-root", "-tree"], text=True)
    return all(name in tree for name in
               ("Hexface Panel —", "Hexface Window Manager", '"Hex-desktop"'))


def packaged_login(home):
    # Exercise the actual greeter entry with an existing Xfce profile.
    xfce = home / ".config/xfce4/xfconf/xfce-perchannel-xml/xfce4-session.xml"
    xfce.parent.mkdir(parents=True)
    original = b'<channel name="xfce4-session" version="1.0"/>\n'
    xfce.write_bytes(original)
    entry = home / "stage/usr/share/xsessions/hexface-x11.desktop"
    command = next(line[5:] for line in entry.read_text().splitlines() if line.startswith("Exec="))
    assert command == "/usr/lib/hexface/hexface-login x11"
    login = subprocess.Popen([home / "stage/usr/lib/hexface/hexface-login", "x11"],
                             stdout=subprocess.DEVNULL, start_new_session=True)
    try:
        wait_for(mapped, login)
        profile = home / ".config/hexface/display-scales.session-manager.json"
        assert json.loads(profile.read_bytes())["settings_channel"] == "hexface-session"
        assert xfce.read_bytes() == original
        assert not (home / ".config/autostart/xfce4-panel.desktop").exists()
        print("Packaged X11 login alongside Xfce passed", flush=True)
    finally:
        if login.poll() is None:
            os.killpg(login.pid, signal.SIGTERM)
            login.wait(timeout=5)


def worker(kind, turn):
    home = Path.home()
    if os.environ.get("HEXFACE_PRIVATE_TEST") != str(home):
        raise SystemExit("Run the private fixture without --worker")
    if kind == "package":
        return packaged_login(home)
    prefix = home / "prefix"
    host = prefix / "bin/hextk-desktop-session"
    source = home / "stage/usr/lib/hexface/hextk-desktop-session"
    config = home / "scales.json"
    if turn == 1:
        connector = "HEADLESS-1" if kind == "wayland" else "screen"
        config.write_text(json.dumps({"version": 1, "outputs": [
            {"name": connector, "scale": {"numerator": 3, "denominator": 2}}
        ]}))
        subprocess.run([source, "--install", "--prefix", prefix, "--config", config], check=True)
    if kind == "x11":
        subprocess.run([host.with_name("hextk-display-scaling"), "--config", config,
                        "--set", "screen", "150"], check=True)
        command = [host, "--start-session", "--session-backend", "native"]
    else:
        subprocess.run(["xfconf-query", "-c", "xfce4-session", "-p", "/general/SaveOnExit",
                        "-s", "true"], check=True)
        report = home / f"status-{turn}.json"
        command = [host, "--start-wayland-session", "--status-file", report]
    login = subprocess.Popen([*command, "--config", config, "--duration", "18"], stdout=subprocess.DEVNULL)
    clients = []
    try:
        if kind == "x11":
            wait_for(mapped, login)

            def scaled(dpi):
                resources = subprocess.check_output(["xrdb", "-query"], text=True)
                return any(line.split() == ["Xft.dpi:", str(dpi)] for line in resources.splitlines())

            wait_for(lambda: scaled(144), login)
            subprocess.run([host.with_name("hextk-display-scaling"), "--config", config,
                            "--set", "screen", "200"], check=True)
            wait_for(lambda: scaled(192), login)
        else:
            def ready():
                return report.exists() and json.loads(report.read_bytes())["managed_session"]["ready"]
            wait_for(ready, login)
            data = json.loads(report.read_bytes())
            assert data["display_dependency"] is False
            assert data["managed_session"]["x11_roles_started"] is False
            runtime = home / "run"
            ipc, = runtime.glob("hexface-wl-*/sway-ipc.*.sock")
            socket, = [s for s in ipc.parent.glob("wayland-*") if s.is_socket()]
            env = dict(os.environ, SWAYSOCK=str(ipc), WAYLAND_DISPLAY=str(socket),
                       HEXFACE_WAYLAND_WINDOWS=str(ipc.parent))
            outputs = json.loads(subprocess.check_output(
                [os.environ["HEXFACE_SWAY"] + "msg", "-t", "get_outputs", "-r"], env=env, timeout=3))
            assert any(o["name"] == "HEADLESS-1" and o["scale"] == 1.5 for o in outputs)
            if turn == 1:
                folder = home / "Documents"
                folder.mkdir()
                clients.append(subprocess.Popen([host, "--files", folder.as_uri()], env=env))
                clients.append(subprocess.Popen([host, "--applications", "--disable-server"], env=env))
            else:
                assert data["managed_session"]["restored_clients"] == 2

            def restored():
                tree = subprocess.check_output([os.environ["HEXFACE_SWAY"] + "msg", "-t", "get_tree", "-r"],
                                               env=env, text=True, timeout=3)
                return ("Documents — Hexface Thunar" in tree and "org.hexface.Thunar" in tree
                        and "org.hexface.Appfinder" in tree)
            wait_for(restored, login)
        status = login.wait(timeout=28)
        if status != 0:
            raise RuntimeError(f"{kind} session exited with {status}")
        for client in clients:
            if client.wait(timeout=5) != 0:
                raise RuntimeError(f"{client.args} failed to close cleanly")
        print(f"Managed {kind} login {turn} passed", flush=True)
    finally:
        for proc in [*clients, login]:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=6)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sway", type=Path, help="also verify native restore across two private Sway logins")
    parser.add_argument("--worker", choices=["package", "x11", "wayland"], help=argparse.SUPPRESS)
    parser.add_argument("--turn", type=int, default=1, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.worker:
        return worker(args.worker, args.turn)
    for kind in ["package", "x11"] + (["wayland"] if args.sway else []):
        with tempfile.TemporaryDirectory() as temp:
            home = Path(temp)
            (home / "run").mkdir(mode=0o700)
            (home / "empty").mkdir()
            stage(ROOT / "target/bundle/current", home / "stage")
            entry = "xsessions/hexface-x11" if kind != "wayland" else "wayland-sessions/hexface"
            validate_entry(home / f"stage/usr/share/{entry}.desktop")
            env = dict(HOME=temp, HEXFACE_PRIVATE_TEST=temp, PATH="/usr/bin:/bin", LANG="C.UTF-8",
                       XDG_RUNTIME_DIR=temp + "/run", XDG_SESSION_TYPE="x11" if kind == "package" else kind, XDG_DATA_DIRS=temp + "/empty",
                       XDG_CONFIG_DIRS=temp + "/empty", DBUS_SYSTEM_BUS_ADDRESS="unix:path=/nonexistent-test-bus")
            command = ["dbus-run-session", "--", "python3", "-B", __file__, "--worker", kind]
            if kind != "wayland":
                # Reproduce Mesa's inherited platform override on Wayland hosts.
                env["EGL_PLATFORM"] = "wayland"
                command = ["xvfb-run", "-a", "-s", "-noreset -screen 0 1920x1080x24", *command]
            else:
                env.update(HEXFACE_SWAY=str(args.sway.resolve()), WLR_BACKENDS="headless",
                           WLR_HEADLESS_OUTPUTS="1", WLR_RENDERER="pixman", WLR_LIBINPUT_NO_DEVICES="1")
            for turn in ([1, 2] if kind == "wayland" else [1]):
                subprocess.run([*command, "--turn", str(turn)], cwd=home, env=env, check=True, timeout=50)


if __name__ == "__main__":
    main()
