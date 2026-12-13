#!/usr/bin/python3
"""Run PM32–PM34 only on disposable displays. No production PAM helper."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sway", required=True)
    parser.add_argument("--library-dir")
    args = parser.parse_args()
    root = Path(__file__).resolve().parent.parent
    build = subprocess.check_output([
        "cargo", "test", "--offline", "--locked", "-p", "hex-power_management",
        "--lib", "--no-run", "--message-format=json",
    ], cwd=root, text=True)
    binary, = [artifact["executable"] for artifact in map(json.loads, build.splitlines())
               if artifact.get("executable") and artifact["profile"]["test"]]
    subprocess.run([
        "xvfb-run", "-a", "-s", "-screen 0 800x600x24 -extension GLX -nolisten tcp",
        binary, "--ignored", "--exact", "manager::saver::lock::x::private_x11_lock",
    ], env=dict(os.environ, HEXFACE_PRIVATE_X11="1"), check=True, timeout=30)
    fixture = [sys.executable, "-B", str(root / "tools/run_wayland_fixture.py"),
               "--sway", args.sway]
    if args.library_dir:
        fixture += ["--library-dir", args.library_dir]
    subprocess.run(fixture + [
        "--", binary, "--ignored", "--exact",
        "manager::saver::lock::wayland::private_wayland_lock",
    ], check=True, timeout=45)


if __name__ == "__main__":
    main()
