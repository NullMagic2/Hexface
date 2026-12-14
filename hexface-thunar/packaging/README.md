# Hexface Thunar 0.5.0

This first preview installs the Rust file manager and a menu entry. It runs in
an existing X11 or Wayland session. The package leaves your login session,
desktop defaults and existing Thunar installation in place. The application
mounts eligible removable drives by default. Review **File → Media settings**
before attaching devices. Try file operations on disposable copies first.

## Install

Choose one amd64 package from the
[release page](https://github.com/NullMagic2/Hexface/releases/tag/hexface-thunar-v0.5.0).

| System | Filename |
| --- | --- |
| Ubuntu 24.04 LTS | `hexface-thunar_0.5.0-1.ubuntu24.04_amd64.deb` |
| Ubuntu 26.04 LTS | `hexface-thunar_0.5.0-1.ubuntu26.04_amd64.deb` |
| Linux Mint 22.x, Ubuntu edition | `hexface-thunar_0.5.0-1.mint22_amd64.deb` |
| Debian 13 | `hexface-thunar_0.5.0-1.debian13_amd64.deb` |

Download the matching file and `SHA256SUMS`. From that directory, run
the following commands, substituting your filename on the first line.

```sh
package=hexface-thunar_0.5.0-1.ubuntu24.04_amd64.deb
grep -F "  $package" SHA256SUMS | sha256sum --check - && sudo apt install "./$package"
hexface-thunar "$HOME"
```

The executable includes the Rust toolkit code. End users need no development
SDK. Keep the recommended packages enabled for saved Xfconf preferences,
network shares, device handling and system icons. Use `sudo apt remove
hexface-thunar` to remove the application. Your settings stay in your profile.

## Build from source

Use the source tag `hexface-thunar-v0.5.0` and a dedicated build system with
the matching system-installed HexTk development package
`0.5.0-1+hexface11.1`. The desktop host uses fixed layout, Xfconf and
Wayland interfaces missing from `+streamlined2`. Keep existing workstations
on their preferred SDK. The matching source archive includes the dependency
sources and notices for rebuilding on an isolated build system.

Use Rust 1.93.1, Python 3.11 or newer, GNU binutils, dpkg-dev,
desktop-file-utils, a C toolchain and development libraries for XML,
SQLite, OpenSSL, PAM, systemd, GLib, XCB and xkbcommon (including X11).
Build in the target distribution. Ubuntu 26.04 uses `libxml2.so.16`.
The other targets use `libxml2.so.2`. Run from the project root.

```sh
cargo build --offline --locked --release -p hexface --bin hexface-thunar
python3 hexface-thunar/packaging/build_deb.py ubuntu24.04
```

Replace `ubuntu24.04` with `ubuntu26.04`, `mint22` or `debian13` when appropriate.
The packaging tool checks library requirements, validates the desktop entry,
runs the version and directory listing checks and writes to `target/packages`.
Pass `--binary PATH` to package another local build. To check against an
extracted target runtime, pass `--runtime DIRECTORY` containing the matching
dynamic loader and all required libraries.

The first preview uses stripped development builds linked with cached
artifacts from the system SDK. Rebuilding in release mode changes the binary.
Ubuntu 24.04 and Linux Mint 22 share the same runtime baseline. Debian 13
accepts the same executable. The preview covers isolated GUI and library
checks. Full installations, physical devices and interactive authorization
remain outside that validation.
