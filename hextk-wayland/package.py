#!/usr/bin/env python3
"""Produce the optional Wayland directory-source package without changing HexTk."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parent
DIST = ROOT.parent / "dist"
PKG = "libhextk-wayland-dev"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    crate = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]
    version = crate["version"]
    if subprocess.check_output(["dpkg", "--print-architecture"], text=True).strip() != "amd64":
        raise SystemExit("The Wayland transport requires Linux amd64")
    sdk = tomllib.loads((ROOT / "Cargo.toml").read_text())["dependencies"]["hextk"]["version"]
    if sdk != "=" + version:
        raise SystemExit("Expected matching locked HexTk and Wayland versions")
    major_minor, patch = version.rsplit(".", 1)
    upper = f"{major_minor}.{int(patch) + 1}"
    revision = version + "-2"
    name = crate["name"] + "-" + version
    out = DIST / f"{PKG}_{revision}_amd64.deb"
    DIST.mkdir(exist_ok=True)
    subprocess.run(["cargo", "test", "--locked", "--offline"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        tree = Path(tmp)
        control = tree / "DEBIAN/control"
        control.parent.mkdir()
        control.write_text(f"""Package: {PKG}
Version: {revision}
Architecture: amd64
Section: libdevel
Priority: optional
Maintainer: HexTk maintainers <NullMagic2@users.noreply.github.com>
Depends: libhextk-dev (>= {revision}), libhextk-dev (<< {upper})
Homepage: https://github.com/NullMagic2/Hexface
Description: Optional native Wayland protocols for HexTk applications
 Rust directory source for Wayland surfaces, input, clipboard,
 fractional scaling, color and desktop protocols.
""")
        vendor = tree / "usr/share/hextk/rust-vendor" / name
        doc = tree / "usr/share/doc" / PKG
        doc.mkdir(parents=True)
        shutil.copyfile(ROOT / "COPYING", doc / "copyright")
        shutil.copyfile(ROOT / "README.md", doc / "README.md")
        shutil.copytree(ROOT / "src", vendor / "src")
        shutil.copyfile(ROOT / "Cargo.toml", vendor / "Cargo.toml")
        files = {str(p.relative_to(vendor)): digest(p)
                 for p in sorted(vendor.rglob("*")) if p.is_file()}
        (vendor / ".cargo-checksum.json").write_text(json.dumps({"package": None, "files": files}))
        (tree / "DEBIAN/md5sums").write_text("".join(
            f"{hashlib.md5(p.read_bytes()).hexdigest()}  {p.relative_to(tree)}\n"
            for p in sorted((tree / "usr").rglob("*")) if p.is_file()
        ))
        env = dict(os.environ)
        env.setdefault("SOURCE_DATE_EPOCH", "1797206400")
        subprocess.run(["dpkg-deb", "--root-owner-group", "--build", tree, out], check=True, env=env)
    out.with_suffix(".deb.sha256").write_text(f"{digest(out)}  {out.name}\n")


if __name__ == "__main__":
    main()
