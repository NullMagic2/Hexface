#!/usr/bin/env python3
"""Stage the standalone file manager for the specified Debian-family ABI."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import tomllib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
VERSION = tomllib.loads((HERE.parent / "Cargo.toml").read_text())["package"]["version"]
NAME = "hexface-thunar"
TARGETS = {
    "ubuntu24.04": "libxml2.so.2",
    "ubuntu26.04": "libxml2.so.16",
    "mint22": "libxml2.so.2",
    "debian13": "libxml2.so.2",
}
LIBRARIES = {
    "libc.so.6": "libc6 (>= 2.39)",
    "ld-linux-x86-64.so.2": "libc6 (>= 2.39)",
    "libm.so.6": "libc6 (>= 2.39)",
    "libcrypto.so.3": "libssl3t64",
    "libsqlite3.so.0": "libsqlite3-0",
    "libsystemd.so.0": "libsystemd0",
    "libxkbcommon.so.0": "libxkbcommon0",
    "libxkbcommon-x11.so.0": "libxkbcommon-x11-0",
    "libpam.so.0": "libpam0g",
    "libxcb.so.1": "libxcb1",
    "libglib-2.0.so.0": "libglib2.0-0t64",
    "libgobject-2.0.so.0": "libglib2.0-0t64",
    "libxml2.so.16": "libxml2-16",
    "libxml2.so.2": "libxml2",
    "libgcc_s.so.1": "libgcc-s1",
}


def output(*args):
    return subprocess.check_output(args, text=True, env=dict(os.environ, LC_ALL="C"))


def dependencies(program, target):
    elf = output("readelf", "-h", "-d", "-V", program)
    if "Advanced Micro Devices X86-64" not in elf or "(RUNPATH)" in elf or "(RPATH)" in elf:
        raise SystemExit("Expected an amd64 executable with system library lookup")
    symbols = re.findall(r"Name: GLIBC_([0-9.]+)", elf)
    if not symbols or max(tuple(map(int, version.split("."))) for version in symbols) > (2, 39):
        raise SystemExit("The binary needs a newer glibc than the release baseline")
    names = set(re.findall(r"Shared library: \[([^]]+)\]", elf))
    if names - LIBRARIES.keys():
        raise SystemExit(f"Unmapped library dependencies: {names - LIBRARIES.keys()}")
    if names & set(TARGETS.values()) != {TARGETS[target]}:
        raise SystemExit(f"Build on a system with {TARGETS[target]} for {target}")
    return sorted({LIBRARIES[name] for name in names} | {"dbus-session-bus", "libglib2.0-bin"})


def notices(vendor, dest):
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text())
    for package in lock["package"]:
        if "source" not in package:
            continue
        crate = package["name"] + "-" + package["version"]
        source = vendor / crate
        license_id = tomllib.loads((source / "Cargo.toml").read_text())["package"]["license"]
        folder = dest / crate
        folder.mkdir(parents=True)
        for item in source.iterdir():
            if item.is_file() and item.name.lower().startswith(("license", "copying", "notice", "copyright")):
                shutil.copyfile(item, folder / item.name)
        if not any(folder.iterdir()):
            if license_id not in {"Apache-2.0", "CC0-1.0"}:
                raise SystemExit(f"Missing notices for {crate}")
            shutil.copyfile(Path("/usr/share/common-licenses") / license_id, folder / "LICENSE")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=TARGETS)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/release" / NAME)
    parser.add_argument("--output", type=Path, default=ROOT / "target/packages")
    parser.add_argument("--vendor", type=Path, default=Path("/usr/share/hextk/rust-vendor"),
                        help="Matching installed source directory for license collection")
    parser.add_argument("--runtime", type=Path, help="Target library directory with its dynamic loader")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    version = VERSION + "-1." + args.target
    deps = dependencies(binary, args.target)
    run = []
    if args.runtime:
        lib = args.runtime.resolve(strict=True)
        run = [lib / "ld-linux-x86-64.so.2", "--inhibit-cache", "--library-path", lib]
        for line in output(*run, "--list", binary).splitlines():
            if " => " in line and not line.split(" => ", 1)[1].startswith(str(lib) + "/"):
                raise SystemExit(f"Missing target dependency: {line}")
    with tempfile.TemporaryDirectory() as tmp:
        tree = Path(tmp) / "root"
        program = tree / "usr/bin" / NAME
        program.parent.mkdir(parents=True)
        shutil.copyfile(binary, program)
        program.chmod(0o755)
        subprocess.run(["strip", "--strip-unneeded", program], check=True)
        if output(*run, program, "--version").strip() != f"{NAME} {VERSION}":
            raise SystemExit("Unexpected executable version")
        sample = Path(tmp) / "Sample files"
        sample.mkdir()
        (sample / "Document.txt").touch()
        if json.loads(output(*run, program, "--list", sample))["items"][0]["name"] != "Document.txt":
            raise SystemExit("File listing check failed")
        desktop = tree / "usr/share/applications/org.hexface.Thunar.desktop"
        desktop.parent.mkdir(parents=True)
        shutil.copyfile(HERE / desktop.name, desktop)
        subprocess.run(["desktop-file-validate", desktop], check=True)
        doc = tree / "usr/share/doc" / NAME
        notices(args.vendor, doc / "licenses")
        shutil.copyfile(HERE.parent / "README.md", doc / "README.md")
        shutil.copyfile(HERE / "README.md", doc / "INSTALL.md")
        shutil.copyfile(ROOT / "COPYING", doc / "COPYING.LGPL-2")
        (doc / "copyright").write_text("""Hexface Thunar
Copyright Hexface contributors
Source https://github.com/NullMagic2/Hexface

The file manager source is GPL-2.0-or-later. The combined executable is
distributed under GPL version 3. See /usr/share/common-licenses/GPL-3.
See COPYING.LGPL-2 for the toolkit license and licenses/ for third-party
notices. The release includes corresponding source and build instructions.
""")
        control = tree / "DEBIAN/control"
        control.parent.mkdir()
        control.write_text(f"""Package: {NAME}
Version: {version}
Section: utils
Priority: optional
Architecture: amd64
Maintainer: Hexface contributors <NullMagic2@users.noreply.github.com>
Homepage: https://github.com/NullMagic2/Hexface
Depends: {', '.join(deps)}
Recommends: xfconf, gvfs-backends, udisks2, adwaita-icon-theme, shared-mime-info
Description: Hexface file manager for X11 and Wayland
 Browse folders and network locations, manage files in split panes,
 preview images and recover deleted files from Trash.
""")
        args.output.mkdir(parents=True, exist_ok=True)
        dest = args.output / f"{NAME}_{version}_amd64.deb"
        subprocess.run(["dpkg-deb", "--root-owner-group", "-Zxz", "-z4", "--build", tree, dest], check=True)


if __name__ == "__main__":
    main()
