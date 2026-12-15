#!/usr/bin/env python3
"""Module: hexface.tools.fetch_references
Purpose: Restore exact upstream source data used by the offline behavior reports.
Created: 2026-12-09
Architecture: HTTPS downloads are hash-checked and extracted as regular data files;
references are ignored by Git and never compiled or executed by the workspace.
"""
from pathlib import Path, PurePosixPath
import hashlib
import json
import os
import tarfile
import tempfile
import urllib.request
from urllib.parse import urlparse

ROOT = Path(__file__).resolve().parents[1]
MAX_ARCHIVE_BYTES = 32 * 1024 * 1024
MAX_MEMBER_BYTES = 32 * 1024 * 1024
MAX_TOTAL_BYTES = 128 * 1024 * 1024


def main():
    packages = {}
    for name in ["xfce-rust-behavior-matrix", "hexface-session-milestones", "hexface-platform-milestones"]:
        data = json.loads((ROOT / ("milestones" if name.endswith("-milestones") else "reports") / f"{name}.json").read_text())
        for package in data["baseline"]:
            previous = packages.setdefault(package["id"], package)
            if previous["archive_sha256"] != package["archive_sha256"]:
                raise ValueError("Conflicting reference baselines")
    for package in packages.values():
        archive = ROOT / package["archive"]
        if not archive.is_file():
            url = package["url"]
            if not url.startswith(("https://archive.xfce.org/", "https://archive.ubuntu.com/ubuntu/pool/")):
                raise ValueError("Reference URL must be an official HTTPS archive")
            archive.parent.mkdir(parents=True, exist_ok=True)
            with urllib.request.urlopen(url, timeout=60) as response:
                redirect = urlparse(response.url)
                if redirect.scheme != "https" or not (
                    (redirect.hostname or "").endswith(".xfce.org")
                    or redirect.hostname == "archive.ubuntu.com"
                ):
                    raise ValueError("Unexpected archive redirect")
                raw = response.read(MAX_ARCHIVE_BYTES + 1)
            if len(raw) > MAX_ARCHIVE_BYTES:
                raise ValueError("Reference archive exceeds bound")
            if hashlib.sha256(raw).hexdigest() != package["archive_sha256"]:
                raise ValueError("Reference archive digest mismatch")
            with tempfile.NamedTemporaryFile(dir=archive.parent, delete=False) as output:
                temporary = Path(output.name)
                output.write(raw)
            try:
                os.replace(temporary, archive)
            finally:
                temporary.unlink(missing_ok=True)
        if hashlib.sha256(archive.read_bytes()).hexdigest() != package["archive_sha256"]:
            raise ValueError(f"Changed archive: {archive}")
        destination = ROOT / package["root"]
        if destination.exists():
            print(f"Kept {destination.relative_to(ROOT)}; report validation checks its bytes")
            continue
        destination.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=destination.parent) as staging:
            staging = Path(staging)
            total = 0
            with tarfile.open(archive, "r:*") as source:
                for member in source:
                    path = PurePosixPath(member.name)
                    if path.is_absolute() or ".." in path.parts or not path.parts or path.parts[0] != package["directory"]:
                        raise ValueError("Invalid archive path")
                    if member.isdir():
                        continue
                    if not member.isfile():
                        continue  # Links and special files are not needed as source evidence.
                    total += member.size
                    if member.size > MAX_MEMBER_BYTES or total > MAX_TOTAL_BYTES:
                        raise ValueError("Reference extraction exceeds bound")
                    target = staging.joinpath(*path.parts)
                    target.parent.mkdir(parents=True, exist_ok=True)
                    with source.extractfile(member) as stream:
                        target.write_bytes(stream.read())
            (staging / package["directory"]).rename(destination)
        print(f"Restored {destination.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
