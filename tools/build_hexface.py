#!/usr/bin/env python3
# Module: hexface.tools.build
# Purpose: Build all desktop application code against the installed development package offline.
# Created: 2026-12-06
# Architecture: Cargo dependency graph verifies SDK/dependency provenance before building.

import argparse
import hashlib
import json
import os
import re
import tempfile
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parent.parent
APPLICATION = ROOT / "apps/hexface"
VENDOR = Path("/usr/share/hextk/rust-vendor").resolve()
WAYLAND = ROOT / "hexface-wayland"
WAYLAND_SDK = VENDOR / "hextk-wayland-0.6.0"
SDK_MANIFEST = Path("/usr/lib/x86_64-linux-gnu/hextk/Cargo.toml")
SDK_PACKAGE = "libhextk-dev"
CORE_BINARIES = ("hexconf", "hexconfd", "hexface-kiosk-query")
BINARIES = ("hextk-desktop-session", "hextk-display-scaling", "hexface-session-logout", "hexface-session-settings", "hex-desktop", "hex-desktop-settings", "hex-appfinder", "hexface-notifications", "hexface-notifications-settings", "hexconf", "hexconfd", "hexface-kiosk-query", "hex-power-manager", "hex-screensaver", "hex-screensaver-command", "hex-power-manager-settings", "hex-screensaver-settings", "hexface-thunar", "hexface-platform")


def wayland_inputs():
    package = "libhextk-wayland-dev"
    query = subprocess.run(["dpkg-query", "-W", "-f=${Status} ${Version}", package],
                           capture_output=True, text=True)
    if query.returncode or not query.stdout.startswith("install ok installed "):
        raise SystemExit(
            "Wayland requested but libhextk-wayland-dev is not installed. "
            "Install libhextk-wayland-dev 0.6.0 alongside libhextk-dev "
            "or run ./build.sh --x11-only for an X11-only bundle."
        )
    files = subprocess.check_output(["dpkg-query", "-L", package], text=True).splitlines()
    manifest = WAYLAND_SDK / "Cargo.toml"
    if str(manifest) not in files or manifest.resolve() != manifest:
        raise SystemExit("Wayland manifest must belong to the installed development package")
    checksum = WAYLAND_SDK / ".cargo-checksum.json"
    recorded = json.loads(checksum.read_text())["files"]
    expected = {"Cargo.toml"} | {p.relative_to(WAYLAND_SDK).as_posix()
                              for p in (WAYLAND_SDK / "src").rglob("*") if p.is_file()}
    if not expected <= set(recorded) or "src/lib.rs" not in recorded:
        raise SystemExit("Incomplete Wayland package manifest")
    for name, digest in recorded.items():
        path = WAYLAND_SDK / name
        if (str(path) not in files or not path.is_relative_to(WAYLAND_SDK) or
                path.resolve() != path or hashlib.sha256(path.read_bytes()).hexdigest() != digest):
            raise SystemExit(f"Wayland package verification failed for {name}")
    return {"package": package, "version": query.stdout.split()[-1], "manifest": str(manifest),
            "source": hashlib.sha256(checksum.read_bytes()).hexdigest()}


def metadata(wayland=False):
    result = subprocess.run(["cargo", "metadata", "--offline", "--locked", "--format-version", "1"],
                            cwd=WAYLAND if wayland else APPLICATION, check=True, stdout=subprocess.PIPE, text=True)
    data = json.loads(result.stdout)
    sdk = [package for package in data["packages"] if package["name"] == "hex-toolkit"]
    if len(sdk) != 1 or Path(sdk[0]["manifest_path"]).resolve() != SDK_MANIFEST:
        raise SystemExit("Hexface must resolve hex-toolkit from the installed libhextk-dev package")
    local = {
        "hexface": APPLICATION / "Cargo.toml",
        "hexface-core": ROOT / "hexface-core/Cargo.toml",
        "hex-power_management": ROOT / "hex-power_management/Cargo.toml",
        "hexface-thunar": ROOT / "hexface-thunar/Cargo.toml",
        "hexface-display": ROOT / "hexface-display/Cargo.toml",
        "hexface-wayland": WAYLAND / "Cargo.toml",
        "hexface-wm": ROOT / "hexface-wm/Cargo.toml",
    }
    if wayland:
        local.update({"hexface": WAYLAND / "desktop/Cargo.toml", "hex-power_management": WAYLAND / "power/Cargo.toml"})
    # Every dependency reachable from HexTk must come from its system package.
    # Only the application's independent crates may use Cargo's locked registry.
    graph = {node["id"]: node["dependencies"] for node in data["resolve"]["nodes"]}
    pending = [sdk[0]["id"]]
    addon = [p for p in data["packages"] if p["name"] == "hextk-wayland"]
    if wayland:
        if len(addon) != 1 or Path(addon[0]["manifest_path"]).resolve() != WAYLAND_SDK / "Cargo.toml":
            raise SystemExit("Expected the installed Wayland add-on")
        pending.append(addon[0]["id"])
    elif addon:
        raise SystemExit("The base workspace cannot depend on the Wayland add-on")
    for package in data["packages"]:
        if package["name"] in local or package["name"] == "hextk-wayland":
            if sdk[0]["id"] not in graph[package["id"]]:
                raise SystemExit(f"{package['name']} must depend on the installed HexTk adapter")
    system = set()
    while pending:
        key = pending.pop()
        if key not in system:
            system.add(key)
            pending.extend(graph[key])
    for package in data["packages"]:
        path = Path(package["manifest_path"]).resolve()
        if package["id"] in system or package["name"].startswith("hextk-"):
            if path != SDK_MANIFEST and not path.is_relative_to(VENDOR):
                raise SystemExit(f"Expected system toolkit dependency: {path}")
        elif local.get(package["name"]) != path and package["source"] != "registry+https://github.com/rust-lang/crates.io-index":
            raise SystemExit(f"Unexpected application dependency: {path}")
    return data


def installed_sdk(paths):
    status = subprocess.check_output(
        ["dpkg-query", "-W", "-f=${db:Status-Status} ${Version}", SDK_PACKAGE], text=True)
    files = set(subprocess.check_output(["dpkg-query", "-L", SDK_PACKAGE], text=True).splitlines())
    if not status.startswith("installed "):
        raise SystemExit(f"Install the prebuilt {SDK_PACKAGE} package")
    for path in paths:
        if str(path) not in files or path.resolve() != path or not path.is_file():
            raise SystemExit(f"Expected a system {SDK_PACKAGE} file: {path}")
    return status.split()[-1]


def sdk_inputs():
    root = SDK_MANIFEST.parent
    archive = root / "libhex_toolkit.rlib"
    paths = [archive, root / "build.rs", root / "lib.rs", root / "rustc.txt"]
    paths.extend(sorted((root / "deps").iterdir()))
    version = installed_sdk([SDK_MANIFEST, *paths])
    # The installed adapter re-exports this archive. Never fall back to the
    # vendor sources or let rustc choose a shared HexTk library instead.
    if any(root.glob("libhex_toolkit*.so*")) or any((root / "deps").glob("libhex_toolkit*")):
        raise SystemExit("Ambiguous system HexTk library selection")
    with archive.open("rb") as stream:
        if stream.read(8) != b"!<arch>\n":
            raise SystemExit(f"Expected a prebuilt Rust archive: {archive}")
    inputs = hashlib.sha256()
    for path in paths:
        with path.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256")
        if path == archive:
            archive_hash = digest.hexdigest()
        inputs.update(path.relative_to(root).as_posix().encode() + b"\0")
        inputs.update(digest.digest())
    return {"package": SDK_PACKAGE, "version": version, "linkage": "static",
            "archive": str(archive), "archive_sha256": archive_hash,
            "manifest": hashlib.sha256(SDK_MANIFEST.read_bytes()).hexdigest(),
            "source": inputs.hexdigest()}


def sdk_receipt(inputs):
    return {"sdk_manifest": str(SDK_MANIFEST), "sdk_manifest_sha256": inputs["manifest"],
            "sdk_source_sha256": inputs["source"], "sdk_linkage": inputs["linkage"],
            "sdk_package": inputs["package"], "sdk_version": inputs["version"],
            "sdk_archive": inputs["archive"], "sdk_archive_sha256": inputs["archive_sha256"]}


def verify_static_hextk(binary):
    # Other system libraries (libc, PAM, etc.) may legitimately be dynamic.
    elf = subprocess.check_output(["readelf", "-Wd", binary], text=True,
                                  env=dict(os.environ, LC_ALL="C"))
    for name in re.findall(r"\(NEEDED\).*?\[([^]]+)\]", elf):
        if re.search(r"hex[-_]?(?:tk|toolkit)", name, re.I):
            raise RuntimeError(f"{binary} dynamically links HexTk: {name}")


def clean_sdk_crate(project, package):
    # Cargo defaults to the debug profile even with -p. The bundle can
    # otherwise keep linking a previous Debian revision of the same crate.
    for flags in ([], ["--release"]):
        subprocess.run(["cargo", "clean", "--offline", "-p", package, *flags],
                       cwd=project, check=True)


def prepare_sdk_cache(data):
    inputs = sdk_inputs()
    marker = Path(data["target_directory"]) / "hexface-installed-sdk.json"
    try:
        previous = json.loads(marker.read_text())
    except (OSError, ValueError):
        previous = None
    if previous != inputs:
        print("Installed SDK changed. Refreshing the Cargo adapter.", flush=True)
        clean_sdk_crate(Path(data["workspace_root"]), "hex-toolkit")
        marker.parent.mkdir(parents=True, exist_ok=True)
        temporary = marker.with_suffix(".tmp")
        temporary.write_text(json.dumps(inputs) + "\n")
        temporary.replace(marker)
    return inputs


def retain_core_library(directory, variant):
    # Cargo reuses the top-level rlib name when the feature set changes.
    # Keep the selected artifact available without duplicating its bytes.
    name = f"libhexface_core_{variant}.rlib"
    with tempfile.TemporaryDirectory(dir=directory) as scratch:
        link = Path(scratch) / name
        link.hardlink_to(directory / "libhexface_core.rlib")
        link.replace(directory / name)
    return name


def prepare_wayland_cache(data, addon):
    if addon:
        marker = Path(data["target_directory"]) / "hexface-wayland-sdk.json"
        stamp = json.dumps({"profiles": ["debug", "release"], "addon": addon}, sort_keys=True)
        if not marker.exists() or marker.read_text() != stamp:
            clean_sdk_crate(WAYLAND, "hextk-wayland")
            marker.write_text(stamp)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", action="store_true")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--wayland", action="store_true",
                       help="build native Wayland roles using libhextk-wayland-dev")
    modes.add_argument("--x11", action="store_true",
                       help="build desktop controls and the standalone X11 window manager")
    modes.add_argument("--core", action="store_true",
                       help="build configuration commands and the Thunar library independently")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    addon = wayland_inputs() if args.wayland else None
    data = metadata(args.wayland)
    inputs = prepare_sdk_cache(data)
    command = ["cargo", "check" if args.check else "build", "--offline", "--locked", "--lib"]
    command.extend(["--bin", "hexface-wm", "--bin", "hexface-display"] if args.x11 else ["--bins"])
    if args.core:
        command.extend(["-p", "hexface-core", "-p", "hexface-thunar", "--no-default-features"])
    elif args.x11:
        command.extend(["-p", "hexface-core", "-p", "hexface-wm", "-p", "hexface-display"])
    elif args.wayland:
        command.extend(["-p", "hexface-wayland"])
    else:
        command.append("--workspace")
    if args.release:
        command.append("--release")
    print("Linking the prebuilt system HexTk library.", flush=True)
    project = WAYLAND if args.wayland else APPLICATION
    prepare_wayland_cache(data, addon)
    subprocess.run(command, cwd=project, check=True)
    if addon and wayland_inputs() != addon:
        raise SystemExit("Wayland package changed during the build")
    if sdk_inputs() != inputs:
        raise SystemExit("Installed SDK changed during the build; rebuild before using the result")
    if not args.check:
        directory = Path(data["target_directory"]) / ("release" if args.release else "debug")
        if args.core:
            names = (*CORE_BINARIES, "libhexface_thunar.rlib", retain_core_library(directory, "config"))
        elif args.x11:
            names = ("hexface-display", "libhexface_display.rlib", "hexface-wm", "libhexface_wm.rlib", retain_core_library(directory, "ui"))
        elif args.wayland:
            names = ("hexface-wayland", "libhexface_wayland.rlib")
        else:
            names = BINARIES
        for name in names:
            if not name.endswith(".rlib"):
                verify_static_hextk(directory / name)
        receipt = {"version": 4, **sdk_receipt(inputs),
                   "cargo_lock_sha256": hashlib.sha256((Path(data["workspace_root"]) / "Cargo.lock").read_bytes()).hexdigest(),
                   "binaries": {name: hashlib.sha256((directory / name).read_bytes()).hexdigest() for name in names}}
        scope = "-core" if args.core else "-x11" if args.x11 else ""
        if addon:
            receipt["wayland"] = addon
            scope = "-wayland"
        (directory / f"hexface{scope}-build.json").write_text(json.dumps(receipt, indent=2) + "\n")
    print(f"Hexface SDK: {SDK_MANIFEST}")


if __name__ == "__main__":
    main()
