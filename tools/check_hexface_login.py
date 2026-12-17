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


def wait_for(condition, process, timeout=14):
    until = time.monotonic() + timeout
    while not condition():
        if process.poll() is not None or time.monotonic() > until:
            raise RuntimeError("Session exited or timed out before readiness")
        time.sleep(.1)


def mapped():
    tree = subprocess.check_output(["xwininfo", "-root", "-tree"], text=True)
    return all(name in tree for name in
               ("Hexface Panel —", "Hexface Window Manager", '"Hex-desktop"'))


def idle_cpu(prefix, seconds):
    """Count one core as 100%, including CPU from reaped helper processes."""
    def sample():
        result = {}
        for proc in Path("/proc").glob("[0-9]*"):
            try:
                argv = (proc / "cmdline").read_bytes().split(b"\0")
                if not argv[0].startswith(os.fsencode(prefix) + b"/"):
                    continue
                # The comm field is parenthesized and can itself contain spaces.
                fields = (proc / "stat").read_text().rsplit(")", 1)[1].split()
                result[(proc.name, fields[19], argv[1])] = sum(map(int, fields[11:15]))
            except (OSError, IndexError):
                continue
        return result

    time.sleep(16)  # Let login, startup clients and initial preference sync settle.
    before = sample()
    start = time.monotonic()
    time.sleep(seconds)
    after = sample()
    elapsed = time.monotonic() - start
    # A transient helper may exist at just one endpoint. After it exits,
    # its time transfers to the parent's child counters. Reject restarts of
    # the core services instead of discarding samples for short-lived jobs.
    core = {b"--panel", b"--display", b"--settings-daemon", b"--window-manager",
            b"--notifications", b"--managed-prefix"}
    stable = {role for _, _, role in before.keys() & after.keys()}
    if core - stable:
        raise RuntimeError(f"Missing or restarted during measurement: {core - stable!r}")
    ticks = sum(after.values()) - sum(before.values())
    percent = 100 * ticks / os.sysconf("SC_CLK_TCK") / elapsed
    print(f"Idle Hexface on 4K Xvfb used {percent:.2f}% of one core over {elapsed:.1f}s "
          f"({len(before)} processes plus reaped children)", flush=True)


def packaged_login(home, idle_seconds):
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
        # Exercise the supervisor with a live, managed client. Restrict the
        # simulated failure to our disposable installation and login session.
        host = home / ".local/share/hexface/login/native/bin/hextk-desktop-session"

        if idle_seconds:
            idle_cpu(host.parent, idle_seconds)

        def panel_pid():
            for proc in Path("/proc").glob("[0-9]*"):
                pid = int(proc.name)
                try:
                    if os.getsid(pid) == login.pid and (proc / "cmdline").read_bytes().split(b"\0")[:2] == [
                        os.fsencode(host), b"--panel"
                    ]:
                        return pid
                except (ProcessLookupError, FileNotFoundError, PermissionError):
                    continue

        def manager(method, *args):
            return subprocess.check_output([
                "gdbus", "call", "--session", "--dest", "org.xfce.SessionManager",
                "--object-path", "/org/xfce/SessionManager",
                "--method", "org.xfce.Session.Manager." + method, *args,
            ], text=True, timeout=4).strip()

        wait_for(lambda: manager("GetState") == "(uint32 1,)", login, timeout=24)
        client = subprocess.Popen(["xmessage", "-title", "Recovery test", "Keep this window open"])
        try:
            def managed():
                return subprocess.check_output(["xprop", "-root", "_NET_CLIENT_LIST"], text=True)

            wait_for(lambda: "0x" in managed(), login)
            windows = managed()
            panel = panel_pid()
            assert panel is not None
            os.kill(panel, signal.SIGKILL)
            wait_for(lambda: panel_pid() not in (None, panel) and mapped(), login)
            assert client.poll() is None and windows == managed()
            print("Packaged panel recovery preserved open clients", flush=True)
            # Ordinary windows need not supply legacy restart metadata.
            # Verify that the session actually exits after admitting logout.
            window = windows.split("#")[-1].split(",")[0].strip()
            subprocess.run(["xprop", "-id", window, "-remove", "WM_COMMAND"], check=True)
            assert manager("Logout", "false", "true") == "()"
            assert login.wait(timeout=6) == 0
        finally:
            if client.poll() is None:
                client.terminate()
            client.wait(timeout=5)
        print("Packaged logout with a non-restartable window passed", flush=True)
        print("Packaged X11 login alongside Xfce passed", flush=True)
    finally:
        if login.poll() is None:
            os.killpg(login.pid, signal.SIGTERM)
            login.wait(timeout=5)


def worker(kind, turn, idle_seconds):
    home = Path.home()
    if os.environ.get("HEXFACE_PRIVATE_TEST") != str(home):
        raise SystemExit("Run the private fixture without --worker")
    if kind == "package":
        return packaged_login(home, idle_seconds)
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
    parser.add_argument("--idle-seconds", type=int, default=0,
                        help="also measure steady-state packaged X11 CPU on a private 4K display")
    args = parser.parse_args()
    if args.idle_seconds < 0:
        parser.error("--idle-seconds cannot be negative")
    if args.worker:
        return worker(args.worker, args.turn, args.idle_seconds)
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
            measure = args.idle_seconds if kind == "package" else 0
            if measure:
                command.extend(["--idle-seconds", str(measure)])
            if kind != "wayland":
                # Reproduce Mesa's inherited platform override on Wayland hosts.
                env["EGL_PLATFORM"] = "wayland"
                size = "3840x2160" if measure else "1920x1080"
                command = ["xvfb-run", "-a", "-s", f"-noreset -screen 0 {size}x24", *command]
            else:
                env.update(HEXFACE_SWAY=str(args.sway.resolve()), WLR_BACKENDS="headless",
                           WLR_HEADLESS_OUTPUTS="1", WLR_RENDERER="pixman", WLR_LIBINPUT_NO_DEVICES="1")
            for turn in ([1, 2] if kind == "wayland" else [1]):
                subprocess.run([*command, "--turn", str(turn)], cwd=home, env=env, check=True, timeout=50 + (16 + measure if measure else 0))


if __name__ == "__main__":
    main()
