#!/usr/bin/env python3
# Module: hexface.tools.build
# Purpose: Build all desktop application code against the installed development package offline.
# Created: 2026-12-06
# Architecture: Cargo directory-source metadata verifies SDK/dependency provenance before building.

import argparse
import hashlib
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parent.parent
APPLICATION = ROOT / "apps/hexface"
VENDOR = Path("/usr/share/hextk/rust-vendor").resolve()
SDK_MANIFEST = VENDOR / "hex-toolkit-0.5.0/Cargo.toml"
BINARIES = ("hextk-desktop-session", "hextk-display-scaling", "hexface-session-logout", "hexface-session-settings", "hex-desktop", "hex-desktop-settings", "hex-appfinder", "hexface-notifications", "hexface-notifications-settings", "hexconf", "hexconfd", "hexface-kiosk-query", "hex-power-manager", "hex-screensaver", "hex-screensaver-command", "hex-power-manager-settings", "hex-screensaver-settings", "hexface-thunar", "hexface-platform")


def metadata():
    result = subprocess.run(["cargo", "metadata", "--offline", "--locked", "--format-version", "1"],
                            cwd=APPLICATION, check=True, capture_output=True, text=True)
    data = json.loads(result.stdout)
    sdk = [package for package in data["packages"] if package["name"] == "hex-toolkit"]
    if len(sdk) != 1 or Path(sdk[0]["manifest_path"]).resolve() != SDK_MANIFEST:
        raise SystemExit("Hexface must resolve hex-toolkit from the installed libhextk-dev package")
    local = {
        "hexface": APPLICATION / "Cargo.toml",
        "hexface-core": ROOT / "hexface-core/Cargo.toml",
        "hex-power_management": ROOT / "hex-power_management/Cargo.toml",
        "hexface-thunar": ROOT / "hexface-Thunar/Cargo.toml",
    }
    for package in data["packages"]:
        path = Path(package["manifest_path"]).resolve()
        if local.get(package["name"]) != path and not path.is_relative_to(VENDOR):
            raise SystemExit(f"dependency outside installed development package: {path}")
    return data


def sdk_inputs():
    return {"manifest": hashlib.sha256(SDK_MANIFEST.read_bytes()).hexdigest(),
            "checksums": hashlib.sha256((SDK_MANIFEST.parent / ".cargo-checksum.json").read_bytes()).hexdigest()}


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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", action="store_true")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    data = metadata()
    inputs = prepare_sdk_cache(data)
    command = ["cargo", "check" if args.check else "build", "--offline", "--locked", "--workspace", "--lib", "--bins"]
    if args.release:
        command.append("--release")
    print("Building against the installed HexTk SDK. After an SDK update, the first build can take several minutes; later launches reuse it.", flush=True)
    subprocess.run(command, cwd=APPLICATION, check=True)
    if sdk_inputs() != inputs:
        raise SystemExit("Installed SDK changed during the build; rebuild before using the result")
    if not args.check:
        directory = Path(data["target_directory"]) / ("release" if args.release else "debug")
        receipt = {"version": 2, "sdk_manifest": str(SDK_MANIFEST),
                   "sdk_checksum_manifest": str(SDK_MANIFEST.parent / ".cargo-checksum.json"),
                   "sdk_checksum_manifest_sha256": hashlib.sha256((SDK_MANIFEST.parent / ".cargo-checksum.json").read_bytes()).hexdigest(),
                   "sdk_manifest_sha256": hashlib.sha256(SDK_MANIFEST.read_bytes()).hexdigest(),
                   "cargo_lock_sha256": hashlib.sha256((Path(data["workspace_root"]) / "Cargo.lock").read_bytes()).hexdigest(),
                   "binaries": {name: hashlib.sha256((directory / name).read_bytes()).hexdigest() for name in BINARIES}}
        (directory / "hexface-build.json").write_text(json.dumps(receipt, indent=2) + "\n")
    print(f"Hexface SDK: {SDK_MANIFEST}")


if __name__ == "__main__":
    main()
