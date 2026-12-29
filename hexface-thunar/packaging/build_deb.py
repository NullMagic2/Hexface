#!/usr/bin/env python3
"""Stage the Hexface desktop or standalone file manager for the specified Debian-family ABI."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
VERSION = tomllib.loads((HERE.parent / "Cargo.toml").read_text())["package"]["version"]
sys.path.insert(0, str(ROOT / "tools"))
from build_bundle import HOST, SEPARATE, dependencies as bundle_inputs, digest, verify
from build_hexface import SDK_MANIFEST, VENDOR, metadata, sdk_inputs, sdk_receipt, verify_static_hextk
from stage_hexface_login import stage, validate_entry

THUNAR = "hexface-thunar"
TARGETS = {
    "ubuntu24.04": None,
    "ubuntu26.04": None,
    "mint22": None,
    "debian13": None,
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
    "libgio-2.0.so.0": "libglib2.0-0t64",
    "libglib-2.0.so.0": "libglib2.0-0t64",
    "libgobject-2.0.so.0": "libglib2.0-0t64",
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
    required = TARGETS[target]
    if required and required not in names:
        raise SystemExit(f"Build on a system with {required} for {target}")
    return sorted({LIBRARIES[name] for name in names} | {"dbus-session-bus", "libglib2.0-bin"})


def notices(dest):
    # The prebuilt adapter has no Cargo dependencies. Its vendor tree
    # supplies a separate lockfile and the original license notices.
    sources = {(p["name"], p["version"]): Path(p["manifest_path"]).parent
               for p in metadata(True)["packages"]
               if p["source"] or p["name"] == "hextk-wayland"}
    sdk_version = tomllib.loads(SDK_MANIFEST.read_text())["package"]["version"]
    sdk_lock = VENDOR / f"hex-toolkit-{sdk_version}" / "Cargo.lock"
    for p in tomllib.loads(sdk_lock.read_text())["package"]:
        candidate = VENDOR / (p["name"] + "-" + p["version"])
        if (candidate / "Cargo.toml").is_file():
            sources[p["name"], p["version"]] = candidate
    for (name, version), source in sorted(sources.items()):
        package = tomllib.loads((source / "Cargo.toml").read_text())["package"]
        crate = name + "-" + version
        folder = dest / crate
        folder.mkdir(parents=True)
        for item in source.iterdir():
            if item.is_file() and item.name.lower().startswith(("license", "copying", "notice", "copyright")):
                shutil.copyfile(item, folder / item.name)
        if package["name"] == "hex-toolkit" and (source / "reference").is_dir():
            shutil.copytree(source / "reference", folder / "reference")
        if not any(folder.iterdir()):
            if "Apache-2.0" in package.get("license", "").split(" OR "):
                license_file = "/usr/share/common-licenses/Apache-2.0"
            elif package["name"] == "hextk-wayland":
                license_file = ROOT / "hextk-wayland/COPYING"
            else:
                raise SystemExit(f"Missing notices for {crate}")
            shutil.copyfile(license_file, folder / "LICENSE")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=TARGETS)
    parser.add_argument("--bundle", type=Path, default=ROOT / "target/bundle/current")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--desktop", action="store_true", help="Include all desktop commands and login entries")
    mode.add_argument("--binary", type=Path, help="File manager executable with an adjacent Hexface build receipt")
    parser.add_argument("--output", type=Path, default=ROOT / "target/packages")
    parser.add_argument("--runtime", type=Path, help="Target library directory with its dynamic loader")
    args = parser.parse_args()
    directory = (args.binary.parent if args.binary else args.bundle).resolve(strict=True)
    manifest = directory / "hexface-build.json"
    receipt = json.loads(manifest.read_bytes())
    expected = bundle_inputs(True) | sdk_receipt(sdk_inputs())
    if any(receipt.get(k) != v for k, v in expected.items()):
        raise SystemExit("Rebuild the dual-backend bundle against the current system SDK")
    if not args.binary:
        args.bundle = directory
        if digest(manifest) != directory.name:
            raise SystemExit("Invalid bundle receipt")
        if not args.desktop:
            verify(directory, receipt)
    name = "hexface" if args.desktop else THUNAR
    version = VERSION + "-1." + args.target
    run = []
    if args.runtime:
        lib = args.runtime.resolve(strict=True)
        run = [lib / "ld-linux-x86-64.so.2", "--inhibit-cache", "--library-path", lib]
    with tempfile.TemporaryDirectory() as tmp:
        tree = Path(tmp) / "root"
        if args.desktop:
            stage(args.bundle, tree)
            directory = tree / "usr/lib/hexface"
            programs = [directory / command for command in (HOST, *SEPARATE)]
            program = directory / THUNAR
            description = "Hexface desktop with X11 and Wayland sessions"
            details = "Includes the window manager, panel, desktop, file manager and session services."
        else:
            program = tree / "usr/bin" / THUNAR
            program.parent.mkdir(parents=True)
            shutil.copyfile(args.binary or args.bundle / THUNAR, program)
            program.chmod(0o755)
            if args.binary:
                if digest(program) != receipt["binaries"].get(THUNAR):
                    raise SystemExit("Executable does not match its Hexface build receipt")
                subprocess.run(["strip", "--strip-unneeded", program], check=True)
            programs = [program]
            desktop = tree / "usr/share/applications/org.hexface.Thunar.desktop"
            desktop.parent.mkdir(parents=True)
            shutil.copyfile(HERE / desktop.name, desktop)
            description = "Hexface file manager for X11 and Wayland"
            details = "Browse local and network folders, preview images and recover files from Trash."
        deps = set()
        for binary in programs:
            verify_static_hextk(binary)
            deps.update(dependencies(binary, args.target))
            if run:
                for line in output(*run, "--list", binary).splitlines():
                    if " => " in line and not line.split(" => ", 1)[1].startswith(str(lib) + "/"):
                        raise SystemExit(f"Missing target dependency: {line}")
            output(*run, binary, "--help")
        for desktop in (tree / "usr/share").glob("*/*.desktop"):
            validate_entry(desktop)
        if output(*run, program, "--version").strip() != f"{THUNAR} {VERSION}":
            raise SystemExit("Unexpected executable version")
        sample = Path(tmp) / "Sample files"
        sample.mkdir()
        (sample / "Document.txt").touch()
        if json.loads(output(*run, program, "--list", sample))["items"][0]["name"] != "Document.txt":
            raise SystemExit("File listing check failed")
        doc = tree / "usr/share/doc" / name
        notices(doc / "licenses")
        if args.desktop:
            for notice in (ROOT / "hexface-snappy/assets").glob("*-license.txt"):
                shutil.copyfile(notice, doc / "licenses" / notice.name)
        shutil.copyfile((ROOT if args.desktop else HERE.parent) / "README.md", doc / "README.md")
        shutil.copyfile(HERE / "README.md", doc / "INSTALL.md")
        shutil.copyfile(ROOT / "COPYING", doc / "COPYING.LGPL-2")
        (doc / "copyright").write_text("""Hexface
Copyright Hexface contributors
Source https://github.com/NullMagic2/Hexface

The file manager source is GPL-2.0-or-later. The combined executable is
distributed under GPL version 3. See /usr/share/common-licenses/GPL-3.
See COPYING.LGPL-2 for the toolkit license and licenses/ for third-party
notices. Source and build instructions are available at the homepage above.
""")
        control = tree / "DEBIAN/control"
        control.parent.mkdir()
        if args.desktop and (tree / "etc/pam.d/hexface-screensaver").is_file():
            (tree / "DEBIAN/conffiles").write_text("/etc/pam.d/hexface-screensaver\n")
        recommends = ["gvfs-backends", "udisks2", "adwaita-icon-theme", "shared-mime-info", "xdg-utils"]
        if args.desktop:
            # The Wayland login entry starts Sway, so it must be installed with the package.
            deps.update(["xfconf", "dbus-bin", "libwayland-client0", "libx11-6", "sway"])
            recommends.extend(["xserver-xorg", "x11-xserver-utils"])
            # Screen sharing, recording and text recognition of the capture tools.
            recommends.extend(["xdg-desktop-portal", "xdg-desktop-portal-gtk", "pipewire", "ffmpeg"])
            recommends.extend(["gstreamer1.0-tools", "gstreamer1.0-pipewire"])
            recommends.extend(["gstreamer1.0-plugins-good", "gstreamer1.0-plugins-bad", "gstreamer1.0-libav"])
            recommends.extend(["tesseract-ocr", "curl"])
        else:
            recommends.append("xfconf")
        control.write_text(f"""Package: {name}
Version: {version}
Section: utils
Priority: optional
Architecture: amd64
Maintainer: Hexface contributors <NullMagic2@users.noreply.github.com>
Homepage: https://github.com/NullMagic2/Hexface
Depends: {', '.join(sorted(deps))}
Recommends: {', '.join(recommends)}
Description: {description}
 {details}
""")
        for item in tree.rglob("*"):
            item.chmod(0o755 if item.is_dir() or item.stat().st_mode & 0o111 else 0o644)
        args.output.mkdir(parents=True, exist_ok=True)
        dest = args.output / f"{name}_{version}_amd64.deb"
        subprocess.run(["dpkg-deb", "--root-owner-group", "-Zxz", "-z4", "--build", tree, dest], check=True)


if __name__ == "__main__":
    main()
