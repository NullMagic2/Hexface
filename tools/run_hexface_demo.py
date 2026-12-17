#!/usr/bin/env python3
# Module: hexface.tools.development_demo
# Purpose: Run the built Rust desktop in a temporary nested or headless X11 session.
# Created: 2026-12-08
# Architecture: Xwayland/Xephyr/Xvfb and dbus-run-session own isolated display/bus resources;
# the Rust WM, desktop and panel use private XDG roots, with no installation/login changes.
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import select
import signal
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / "target/debug"
PROGRAM = BUILD / "hextk-desktop-session"
SERVER_WAIT = 10
EXIT_GRACE = 10
MAX_DURATION = 3600
LOG_TAIL = 2000


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def verify_build():
    from build_hexface import sdk_inputs, sdk_receipt
    receipt = json.loads((BUILD / "hexface-build.json").read_text())
    if "wayland" in receipt:
        from build_hexface import wayland_inputs, WAYLAND
        if (wayland_inputs() != receipt["wayland"]
                or digest(WAYLAND / "Cargo.lock") != receipt.get("wayland_lock_sha256")):
            raise RuntimeError("Wayland dependencies changed. Rebuild with ./build.sh --wayland")
    if any(receipt.get(k) != v for k, v in sdk_receipt(sdk_inputs()).items()):
        raise RuntimeError("Installed HexTk libraries differ from the build receipt. Rebuild with tools/build_hexface.py")
    checked = {}
    for name, expected in receipt["binaries"].items():
        binary = BUILD / name
        st = binary.stat()
        key = st.st_dev, st.st_ino
        if key not in checked:
            checked[key] = digest(binary)
        if checked[key] != expected:
            raise RuntimeError("Binaries changed; rebuild with tools/build_hexface.py")
    if digest(ROOT / "Cargo.lock") != receipt["cargo_lock_sha256"]:
        raise RuntimeError("Build dependencies changed; rebuild with tools/build_hexface.py")


def stop_group(process):
    if process.poll() is None:
        os.killpg(process.pid, signal.SIGTERM)
        try:
            process.wait(timeout=EXIT_GRACE)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()


def private_display(root, args):
    if args.headless:
        candidates = [["/usr/bin/Xvfb", "-screen", "0", "1280x800x24"]]
    else:
        candidates = []
        xwayland = Path("/usr/bin/Xwayland")
        if (not args.xephyr and not args.software and os.environ.get("WAYLAND_DISPLAY")
                and xwayland.is_file()):
            help_text = subprocess.run([xwayland, "-help"], stdout=subprocess.PIPE,
                                       stderr=subprocess.STDOUT, text=True).stdout
            if all(flag in help_text for flag in ("-decorate", "-hidpi", "-geometry")):
                candidates.append([str(xwayland), "-noreset", "-decorate", "-hidpi", "-geometry", "1280x800"])
        if os.environ.get("DISPLAY"):
            candidates.append(["/usr/bin/Xephyr", "-screen", "1280x800", "-resizeable",
                               "-title", "Hexface development demo"])
    if not candidates:
        raise RuntimeError("No nested display available. Use --headless for Xvfb")
    for command in candidates:
        name = Path(command[0]).name
        read_fd, write_fd = os.pipe()
        server = None
        try:
            with open(root / "display.log", "w") as log:
                server = subprocess.Popen(command + ["-displayfd", str(write_fd), "-nolisten", "tcp"],
                                          pass_fds=(write_fd,), stdout=log,
                                          stderr=subprocess.STDOUT, start_new_session=True)
            os.close(write_fd)
            write_fd = None
            if select.select([read_fd], [], [], SERVER_WAIT)[0]:
                number = os.read(read_fd, 64).decode().strip()
                if number.isdecimal():
                    return server, ":" + number, name
            raise RuntimeError((root / "display.log").read_text()[-LOG_TAIL:] or "Display timed out")
        except (RuntimeError, OSError) as error:
            if server is not None:
                stop_group(server)
            if command == candidates[-1]:
                raise
            print(f"{name} failed ({error}). Trying Xephyr.", file=sys.stderr)
        finally:
            if write_fd is not None:
                os.close(write_fd)
            os.close(read_fd)


def match_output_scale(env):
    # Rootful Xwayland reports physical pixels for the requested logical size.
    # Only seed the temporary demo config, never the host's display settings.
    if not Path("/usr/bin/xrandr").is_file():
        return
    outputs = subprocess.run(["/usr/bin/xrandr", "--current"], env=env,
                             text=True, capture_output=True).stdout
    for name, w, h in re.findall(r"^(\S+) connected (?:primary )?(\d+)x(\d+)\+", outputs, re.M):
        factor = min(4, round(min(int(w) / 1280, int(h) / 800)))
        if factor > 1:
            subprocess.run([BUILD / "hextk-display-scaling", "--config", env["HEXTK_DESKTOP_SCALE_CONFIG"],
                            "--set", name, str(100 * factor)], env=env, check=True, stdout=subprocess.DEVNULL)


def report_renderers(root, duration):
    deadline = time.monotonic() + min(5, duration)
    pending = {"session.json": "desktop", "session.panel-status.json": "panel"}
    while pending and time.monotonic() < deadline:
        for filename, role in list(pending.items()):
            try:
                status = json.loads((root / filename).read_bytes())["components"]
            except (FileNotFoundError, json.JSONDecodeError):
                continue
            if not status or not status[0].get(role):
                continue
            gpu = status[0][role].get("gpu")
            renderer = "CPU" if not gpu else f"{gpu['backend']} ({gpu['device']}, hardware={gpu['hardware']})"
            print(f"Hexface {role} renderer: {renderer}", flush=True)
            del pending[filename]
        if pending:
            time.sleep(.1)


def worker(root, display, duration):
    os.environ["DBUS_SYSTEM_BUS_ADDRESS"] = os.environ["DBUS_SESSION_BUS_ADDRESS"]
    children = []
    try:
        for role in ["window-manager", "session"]:
            log = open(root / f"{role}.log", "w")
            command = [str(PROGRAM), f"--{role}", "--display", display,
                       "--config", str(root / "scales.json"),
                       "--desktop-dir", str(root / "Desktop"),
                       "--duration", str(duration),
                       "--status-file", str(root / f"{role}.json")]
            try:
                child = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT)
            except BaseException:
                log.close()
                raise
            children.append((role, child, log))
        report_renderers(root, duration)
        result = 0
        for role, child, log in reversed(children):
            code = child.wait(timeout=duration + EXIT_GRACE)
            log.close()
            print(f"Rust {role}: exit {code}", flush=True)
            output = (root / f"{role}.log").read_text()
            if output:
                print(output[-LOG_TAIL:], file=sys.stderr, flush=True)
            if code:
                result = 1
        return result
    finally:
        for _, child, log in children:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=EXIT_GRACE)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()
            log.close()


def main():
    global BUILD, PROGRAM
    parser = argparse.ArgumentParser(description="Run the Rust Hexface desktop in an isolated development display.")
    parser.add_argument("--duration", type=int, default=60, help="demo lifetime in seconds (default 60)")
    parser.add_argument("--verano", choices=("ocaso", "brisa", "mango"), default="ocaso",
                        help="Verano wallpaper and panel palette (default ocaso)")
    parser.add_argument("--software", action="store_true", help="render with Mesa Lavapipe in the isolated demo")
    parser.add_argument("--headless", action="store_true", help="use Xvfb without a visible window")
    parser.add_argument("--xephyr", action="store_true", help="use Xephyr even on Wayland hosts")
    parser.add_argument("--bundle", action="store_true", help="run the release published by build.sh")
    parser.add_argument("--worker-build", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--build", action="store_true", help="build against the installed SDK first")
    parser.add_argument("--worker-root", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--worker-display", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if not 1 <= args.duration <= MAX_DURATION:
        parser.error(f"duration must be 1–{MAX_DURATION} seconds")
    if args.worker_root is not None:
        if args.worker_build:
            BUILD = args.worker_build
            PROGRAM = BUILD / "hextk-desktop-session"
        return worker(args.worker_root, args.worker_display, args.duration)
    if args.bundle:
        if args.build:
            subprocess.run([str(ROOT / "build.sh")], cwd=ROOT, check=True)
        BUILD = (BUILD.parent / "bundle/current").resolve(strict=True)
        PROGRAM = BUILD / "hextk-desktop-session"
    elif args.build:
        build_env = dict(os.environ, PATH="/usr/bin:/bin")
        subprocess.run(["/usr/bin/python3", str(ROOT / "tools/build_hexface.py")],
                       cwd=ROOT, env=build_env, check=True)
    verify_build()
    lavapipe = Path("/usr/share/vulkan/icd.d/lvp_icd.json")
    if args.software and not lavapipe.is_file():
        parser.error("--software requires Mesa Lavapipe")
    with tempfile.TemporaryDirectory(prefix="hexface-demo-") as directory:
        root = Path(directory)
        for name in ["config", "system-config", "data", "cache", "state", "runtime",
                     "Desktop", "Documents", "Downloads", "Pictures"]:
            (root / name).mkdir()
        (root / "runtime").chmod(0o700)
        server, display, backend = private_display(root, args)
        session = None
        try:
            env = {"PATH": "/usr/bin:/bin", "HOME": str(root), "DISPLAY": display,
                   "EGL_PLATFORM": "x11", "XDG_SESSION_TYPE": "x11",
                   "XDG_CURRENT_DESKTOP": "Hexface:XFCE", "XDG_SESSION_DESKTOP": "Hexface",
                   "HEXFACE_VERANO": args.verano,
                   "XCURSOR_SIZE": "22", "XCURSOR_RESIZED": "1",
                   "HEXTK_DESKTOP_SCALE_CONFIG": str(root / "scales.json"),
                   "XDG_CONFIG_HOME": str(root / "config"), "XDG_CONFIG_DIRS": str(root / "system-config"),
                   "XDG_DATA_HOME": str(root / "data"), "XDG_CACHE_HOME": str(root / "cache"),
                   "XDG_STATE_HOME": str(root / "state"), "XDG_RUNTIME_DIR": str(root / "runtime"),
                   "XAUTHORITY": str(root / "no-authority")}
            if backend == "Xvfb":
                env["HEXTK_GPU"] = "cpu"
            elif "HEXTK_GPU" in os.environ:
                env["HEXTK_GPU"] = os.environ["HEXTK_GPU"]
            if args.software or (args.headless and lavapipe.is_file()):
                env.update(HEXTK_GPU="cpu", VK_DRIVER_FILES=str(lavapipe), VK_ICD_FILENAMES=str(lavapipe),
                           LIBGL_ALWAYS_SOFTWARE="1", LP_NUM_THREADS="4")
            if backend == "Xwayland":
                match_output_scale(env)
            if backend == "Xephyr":
                print("For Alt+Tab inside Hexface, focus the demo and press Ctrl+Shift to capture or release input.", flush=True)
            print(f"Running {PROGRAM} on private {display} ({backend}) for {args.duration}s", flush=True)
            session = subprocess.Popen(["/usr/bin/dbus-run-session", "--", "/usr/bin/python3", str(Path(__file__).resolve()),
                                        "--worker-root", str(root), "--worker-display", display,
                                        "--worker-build", str(BUILD),
                                        "--duration", str(args.duration)], env=env, start_new_session=True)
            return session.wait(timeout=args.duration + EXIT_GRACE * 3)
        finally:
            if session is not None:
                stop_group(session)
            stop_group(server)


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except KeyboardInterrupt:
        raise SystemExit(130)
    except (OSError, RuntimeError, ValueError, KeyError, subprocess.SubprocessError) as error:
        print(f"Hexface demo: {error}", file=sys.stderr)
        raise SystemExit(1)
