#!/usr/bin/env python3
"""Exercise the bundle launchers and managed installation under a disposable home."""
import os
from pathlib import Path
import subprocess
import tempfile

from build_hexface import BINARIES, metadata

HOST = "hextk-desktop-session"


def smoke_test(directory, commands=BINARIES):
    with tempfile.TemporaryDirectory(prefix="hexface-bundle-") as tmp:
        home = Path(tmp)
        env = dict(HOME=tmp, PATH="/usr/bin:/bin", XDG_CONFIG_HOME=str(home / "config"),
                   XDG_DATA_HOME=str(home / "data"), XDG_RUNTIME_DIR=tmp,
                   XDG_CACHE_HOME=str(home / "cache"), LANG="C.UTF-8")

        # Allow a compatibility build to exercise its target libxml2 in isolation.
        if library_path := os.environ.get("HEXFACE_TEST_LIBRARY_PATH"):
            env["LD_LIBRARY_PATH"] = library_path

        def run(name, *args):
            return subprocess.run([directory / name, *args], cwd=home, env=env, check=True,
                                  capture_output=True, timeout=25).stdout

        descriptions = {
            HOST: "Hexface desktop",
            "hextk-display-scaling": "HexTk display scale controller",
            "hex-desktop-settings": "Hex-desktop Settings",
            "hexface-session-settings": "Hexface session preferences",
            "hexface-session-logout": "Hexface session logout",
        }
        for name in commands:
            help_text = run(name, "--help").decode().splitlines()[0]
            if descriptions.get(name, name).lower() not in help_text.lower():
                raise RuntimeError(f"Unexpected dispatch for {name}: {help_text}")
        print(f"Verified {len(commands)} command entry points")
        if b"folder" not in run("hexface-thunar", "--list", tmp):
            raise RuntimeError("File browser did not list the temporary home")
        prefix = home / "prefix"
        args = ["--prefix", str(prefix), "--config", str(home / "config/scales.json")]
        for _ in range(2):
            run(HOST, "--install", *args)
            programs = list((prefix / "bin").iterdir())
            installed = prefix / "bin" / HOST
            if not programs or not all(installed.samefile(p) for p in programs) or installed.samefile(directory / HOST):
                raise RuntimeError("Managed install failed to preserve a private shared image")
        run(HOST, "--uninstall", *args)
        # The companion controller has a separate receipt and removal command.
        if [p.name for p in programs if p.exists()] != ["hextk-display-scaling"]:
            raise RuntimeError("Unexpected files after session uninstall")
        run("hextk-display-scaling", "--uninstall", *args, "--applications-dir", home / "data/applications")
        if any(p.exists() for p in programs):
            raise RuntimeError("Controller removal left installed commands")
        print("Managed install, upgrade, shared image and removal passed")


if __name__ == "__main__":
    try:
        smoke_test((Path(metadata()["target_directory"]) / "bundle/current").resolve(strict=True))
    except subprocess.CalledProcessError as error:
        raise SystemExit(f"{error}\n{error.stderr.decode(errors='replace')}")
