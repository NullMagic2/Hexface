#!/usr/bin/env python3
"""Reproduce the platform inventory from pinned source archives, without a display."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import tarfile
from xml.etree import ElementTree

ROOT = Path(__file__).resolve().parents[1]
HERE = Path(__file__).resolve().parent


def catalog():
    report = json.loads((ROOT / "milestones/hexface-platform-milestones.json").read_text())
    plugins, protocols, packages = {}, {}, {}
    for package in report["baseline"]:
        key = package["id"]
        if key in packages:
            raise ValueError(f"Duplicate package {key}")
        packages[key] = package["version"]
        archive = ROOT / package["archive"]
        if hashlib.sha256(archive.read_bytes()).hexdigest() != package["archive_sha256"]:
            raise ValueError(f"Changed archive {archive}")
        count = 0
        with tarfile.open(archive) as src:
            for member in src:
                if not member.isfile():
                    continue
                path = member.name.removeprefix(package["directory"] + "/")
                if key.startswith("xfce4-") and path.endswith((".desktop.in", ".desktop.in.in")):
                    text = src.extractfile(member).read().decode()
                    if not text.startswith("[Xfce Panel]"):
                        continue
                    name = Path(path).name.split(".desktop.")[0]
                    modules = re.findall(r"^X-XFCE-Module=([\w-]+)$", text, re.M)
                    if len(modules) != 1 or name in plugins:
                        raise ValueError(f"Ambiguous plugin {path}")
                    plugins[name] = dict(module=modules[0], package=key, source=path)
                    count += 1
                elif ((key == "wayland" and path == "protocol/wayland.xml")
                      or (key == "wlroots" and path.startswith("protocol/") and path.endswith(".xml"))
                      or (key == "wayland-protocols" and path.startswith(("stable/", "staging/", "unstable/"))
                          and path.endswith(".xml"))):
                    for item in ElementTree.fromstring(src.extractfile(member).read()).findall("interface"):
                        name = item.attrib["name"]
                        # Some promoted protocols retain unstable XML with the same wire name.
                        if name in protocols:
                            previous = protocols[name]["source"]
                            if previous.startswith("stable/") and path.startswith("unstable/"):
                                continue
                            if not (previous.startswith("unstable/") and path.startswith("stable/")):
                                raise ValueError(f"Duplicate interface {name}")
                        protocols[name] = dict(version=int(item.attrib["version"]), package=key, source=path)
        if key.startswith("xfce4-") and count != 1:
            raise ValueError(f"Expected one panel descriptor in {key}")
    return dict(packages=packages, plugins=plugins, protocols=protocols)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write", action="store_true", help="update catalog.json after a source change")
    options = parser.parse_args()
    data = catalog()
    expected = json.dumps(data, indent=2, sort_keys=True) + "\n"
    output = HERE / "catalog.json"
    if options.write:
        output.write_text(expected)
    elif output.read_text() != expected:
        raise SystemExit("Platform catalog does not match the pinned archives")
    print(f"{len(data['packages'])} packages, {len(data['protocols'])} protocol interfaces, "
          f"{len(data['plugins'])} additional panel plugins")
