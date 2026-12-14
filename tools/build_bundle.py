"""Publish a complete Hexface command set with a single atomic directory switch."""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

from test_bundle import smoke_test
from build_hexface import (APPLICATION, BINARIES as BASE, SDK_MANIFEST, metadata, ROOT,
                           WAYLAND, wayland_inputs, prepare_wayland_cache,
                           prepare_sdk_cache, sdk_inputs)

BINARIES = (*BASE, "hexface-wm")
HOST = "hextk-desktop-session"
LINKS = ("hextk-display-scaling", "hexface-session-logout", "hexface-session-settings",
         "hex-desktop", "hex-desktop-settings", "hex-appfinder", "hexface-notifications",
         "hexface-notifications-settings", "hex-power-manager-settings",
         "hex-screensaver-settings", "hexface-thunar", "hexface-wm")
SEPARATE = tuple(b for b in BINARIES if b not in LINKS and b != HOST)


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def verify(directory, receipt):
    seen = {}
    if set(receipt["binaries"]) != set(BINARIES):
        raise RuntimeError("Incomplete command set")
    for name in BINARIES:
        file = directory / name
        if file.is_symlink() or not file.is_file() or not os.access(file, os.X_OK):
            raise RuntimeError(f"Expected a local executable for {name}")
        st = file.stat()
        key = st.st_dev, st.st_ino
        if key not in seen:
            seen[key] = digest(file)
        if seen[key] != receipt["binaries"][name]:
            raise RuntimeError(f"Changed program: {name}")
        if name in LINKS and not file.samefile(directory / HOST):
            raise RuntimeError(f"Incorrect link group: {name}")
    if len(seen) != 1 + len(SEPARATE):
        raise RuntimeError("Independent programs unexpectedly share an inode")


def dependencies(native):
    result = {"cargo_lock_sha256": digest(ROOT / "Cargo.lock")}
    if native:
        result.update(wayland=wayland_inputs(),
                      wayland_lock_sha256=digest(WAYLAND / "Cargo.lock"))
    return result


def publish(root, build, locks, inputs):
    # Only the copies inside this generation are linked. Cargo can safely relink its outputs.
    with tempfile.TemporaryDirectory(dir=root, prefix=".stage-") as temp:
        incoming = Path(temp) / "files"
        incoming.mkdir()
        hashes = {}
        for name in (HOST, *SEPARATE):
            target = incoming / name
            subprocess.run(["strip", "--strip-unneeded", "-o", target, build / name], check=True)
            hashes[name] = digest(target)
        for name in LINKS:
            os.link(incoming / HOST, incoming / name)
            hashes[name] = hashes[HOST]
        if inputs != sdk_inputs():
            raise RuntimeError("SDK changed during build")
        receipt = dict(version=4, sdk_source_sha256=inputs['source'], sdk_manifest=str(SDK_MANIFEST),
                       sdk_checksum_manifest=str(SDK_MANIFEST.parent / ".cargo-checksum.json"),
                       sdk_checksum_manifest_sha256=inputs["checksums"],
                       sdk_manifest_sha256=inputs["manifest"], **locks,
                       binaries=hashes)
        manifest = incoming / "hexface-build.json"
        manifest.write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n")
        verify(incoming, receipt)
        smoke_test(incoming, BINARIES)
        generation = root / digest(manifest)
        if not generation.exists():
            incoming.rename(generation)
        elif (generation.is_symlink() or
              digest(generation / manifest.name) != generation.name):
            raise RuntimeError("Unexpected existing release directory")
        verify(generation, receipt)
        # Readers resolve current once. Old generations stay usable by running sessions.
        link = Path(temp) / "current"
        link.symlink_to(generation.name, target_is_directory=True)
        current = root / "current"
        if current.exists() and not current.is_symlink():
            raise RuntimeError(f"Refusing to replace {current}")
        if inputs != sdk_inputs() or locks != dependencies("wayland" in locks):
            raise RuntimeError("Build inputs changed before publication")
        link.replace(current)
        size = sum((generation / b).stat().st_size for b in (HOST, *SEPARATE))
        print(f"{current}  {len(BINARIES)} commands, {1+len(SEPARATE)} executables, {size/2**20:.1f} MiB")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="verify the published bundle without rebuilding")
    parser.add_argument("--wayland", action="store_true", help="include native Wayland sessions alongside X11")
    parser.add_argument("--bundle-dir", type=Path, help="publish outside the Cargo cache")
    args = parser.parse_args()
    data = metadata(args.wayland)
    target = Path(data["target_directory"])
    root = (args.bundle_dir or Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "bundle").resolve()
    root.mkdir(parents=True, exist_ok=True)
    with (root / ".build.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if args.check:
            directory = (root / "current").resolve(strict=True)
            manifest = directory / "hexface-build.json"
            if directory.parent != root or digest(manifest) != directory.name:
                raise RuntimeError("Invalid release receipt")
            receipt = json.loads(manifest.read_text())
            verify(directory, receipt)
            if args.wayland and "wayland" not in receipt:
                raise RuntimeError("This is an X11-only bundle")
            locks = dependencies("wayland" in receipt)
            inputs = sdk_inputs()
            if (receipt.get("sdk_source_sha256") != inputs["source"]
                    or any(receipt.get(k) != v for k, v in locks.items())
                    or receipt["sdk_manifest_sha256"] != inputs["manifest"]
                    or receipt["sdk_checksum_manifest_sha256"] != inputs["checksums"]):
                raise RuntimeError("Build dependencies changed")
            print(f"Verified {len(BINARIES)} commands in {directory}")
            return
        locks = dependencies(args.wayland)
        inputs = prepare_sdk_cache(data)
        prepare_wayland_cache(data, locks.get("wayland"))
        cmd = ["cargo", "build", "--offline", "--locked", "--release", "--workspace"]
        for name in (HOST, *SEPARATE):
            cmd.extend(["--bin", name])
        subprocess.run(cmd, cwd=WAYLAND if args.wayland else APPLICATION, check=True)
        publish(root, target / "release", locks, inputs)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.CalledProcessError) as exc:
        raise SystemExit(f"Hexface bundle: {exc}")
