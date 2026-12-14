#!/usr/bin/env python3
# Module: hexface.tools.build
# Purpose: Build all desktop application code against the installed development package offline.
# Created: 2026-12-06
# Architecture: Cargo dependency graph verifies SDK/dependency provenance before building.

import argparse
import hashlib
import json
import tempfile
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parent.parent
APPLICATION = ROOT / "apps/hexface"
VENDOR = Path("/usr/share/hextk/rust-vendor").resolve()
SDK_MANIFEST = VENDOR / "hex-toolkit-0.5.0/Cargo.toml"
CORE_BINARIES = ("hexconf", "hexconfd", "hexface-kiosk-query")
BINARIES = ("hextk-desktop-session", "hextk-display-scaling", "hexface-session-logout", "hexface-session-settings", "hex-desktop", "hex-desktop-settings", "hex-appfinder", "hexface-notifications", "hexface-notifications-settings", "hexconf", "hexconfd", "hexface-kiosk-query", "hex-power-manager", "hex-screensaver", "hex-screensaver-command", "hex-power-manager-settings", "hex-screensaver-settings", "hexface-thunar", "hexface-platform")


def metadata():
    result = subprocess.run(["cargo", "metadata", "--offline", "--locked", "--format-version", "1"],
                            cwd=APPLICATION, check=True, stdout=subprocess.PIPE, text=True)
    data = json.loads(result.stdout)
    sdk = [package for package in data["packages"] if package["name"] == "hex-toolkit"]
    if len(sdk) != 1 or Path(sdk[0]["manifest_path"]).resolve() != SDK_MANIFEST:
        raise SystemExit("Hexface must resolve hex-toolkit from the installed libhextk-dev package")
    local = {
        "hexface": APPLICATION / "Cargo.toml",
        "hexface-core": ROOT / "hexface-core/Cargo.toml",
        "hex-power_management": ROOT / "hex-power_management/Cargo.toml",
        "hexface-thunar": ROOT / "hexface-thunar/Cargo.toml",
        "hexface-wm": ROOT / "hexface-wm/Cargo.toml",
    }
    # Every dependency reachable from HexTk must come from its system package.
    # Only the application's independent crates may use Cargo's locked registry.
    graph = {node["id"]: node["dependencies"] for node in data["resolve"]["nodes"]}
    pending = [sdk[0]["id"]]
    system = set()
    while pending:
        key = pending.pop()
        if key not in system:
            system.add(key)
            pending.extend(graph[key])
    for package in data["packages"]:
        path = Path(package["manifest_path"]).resolve()
        if package["id"] in system or package["name"].startswith("hextk-"):
            if not path.is_relative_to(VENDOR):
                raise SystemExit(f"Expected system toolkit dependency: {path}")
        elif local.get(package["name"]) != path and package["source"] != "registry+https://github.com/rust-lang/crates.io-index":
            raise SystemExit(f"Unexpected application dependency: {path}")
    return data


def sdk_inputs():
    root = SDK_MANIFEST.parent
    # Some Debian packages ship an empty Cargo file list and preserve mtimes.
    # Include file names and content even when the version stays the same.
    source = hashlib.sha256()
    for path in sorted((root / "src").rglob("*")):
        if path.is_file():
            source.update(path.relative_to(root).as_posix().encode() + b"\0")
            source.update(hashlib.sha256(path.read_bytes()).digest())
    return {"manifest": hashlib.sha256(SDK_MANIFEST.read_bytes()).hexdigest(),
            "source": source.hexdigest(),
            "checksums": hashlib.sha256((root / ".cargo-checksum.json").read_bytes()).hexdigest()}


def prepare_sdk_cache(data):
    inputs = sdk_inputs()
    marker = Path(data["target_directory"]) / "hexface-installed-sdk.json"
    try:
        previous = json.loads(marker.read_text())
    except (OSError, ValueError):
        previous = None
    if previous != inputs:
        print("Installed SDK source changed; invalidating its Cargo artifacts.", flush=True)
        subprocess.run(["cargo", "clean", "-p", "hex-toolkit"], cwd=APPLICATION, check=True)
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", action="store_true")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--x11", action="store_true",
                       help="build desktop controls and the standalone X11 window manager")
    modes.add_argument("--core", action="store_true",
                       help="build configuration commands and the Thunar library independently")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    data = metadata()
    inputs = prepare_sdk_cache(data)
    command = ["cargo", "check" if args.check else "build", "--offline", "--locked", "--lib"]
    command.extend(["--bin", "hexface-wm"] if args.x11 else ["--bins"])
    if args.core:
        command.extend(["-p", "hexface-core", "-p", "hexface-thunar", "--no-default-features"])
    elif args.x11:
        command.extend(["-p", "hexface-core", "-p", "hexface-wm"])
    else:
        command.append("--workspace")
    if args.release:
        command.append("--release")
    print("Building against the installed HexTk SDK. After an SDK update, the first build can take several minutes; later launches reuse it.", flush=True)
    subprocess.run(command, cwd=APPLICATION, check=True)
    if sdk_inputs() != inputs:
        raise SystemExit("Installed SDK changed during the build; rebuild before using the result")
    if not args.check:
        directory = Path(data["target_directory"]) / ("release" if args.release else "debug")
        if args.core:
            names = (*CORE_BINARIES, "libhexface_thunar.rlib", retain_core_library(directory, "config"))
        elif args.x11:
            names = ("hexface-wm", "libhexface_wm.rlib", retain_core_library(directory, "ui"))
        else:
            names = BINARIES
        receipt = {"version": 3, "sdk_source_sha256": inputs["source"], "sdk_manifest": str(SDK_MANIFEST),
                   "sdk_checksum_manifest": str(SDK_MANIFEST.parent / ".cargo-checksum.json"),
                   "sdk_checksum_manifest_sha256": hashlib.sha256((SDK_MANIFEST.parent / ".cargo-checksum.json").read_bytes()).hexdigest(),
                   "sdk_manifest_sha256": hashlib.sha256(SDK_MANIFEST.read_bytes()).hexdigest(),
                   "cargo_lock_sha256": hashlib.sha256((Path(data["workspace_root"]) / "Cargo.lock").read_bytes()).hexdigest(),
                   "binaries": {name: hashlib.sha256((directory / name).read_bytes()).hexdigest() for name in names}}
        scope = "-core" if args.core else "-x11" if args.x11 else ""
        (directory / f"hexface{scope}-build.json").write_text(json.dumps(receipt, indent=2) + "\n")
    print(f"Hexface SDK: {SDK_MANIFEST}")


if __name__ == "__main__":
    main()
