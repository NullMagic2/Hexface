# HexTk Wayland

HexTk-Wayland 0.6.0 is the desktop protocol crate in Hexface. It provides
layer surfaces, fractional scaling, output transforms, input, clipboard
and color support for applications that manage these protocols directly.
It exposes the shared display probe as `hextk_wayland::probe_wayland_display(None)`.

Ordinary HexTk windows use the [native window backend](https://github.com/NullMagic2/HexTk/tree/main/src/wayland)
in the base toolkit and work without this add-on.

## Install on Ubuntu

Install the [base SDK](https://github.com/NullMagic2/HexTk/releases/tag/v0.6.0-5)
and the matching add-on together. Download the
[Wayland package and checksum](https://github.com/NullMagic2/Hexface/releases/tag/hextk-wayland-v0.6.0)
for amd64 and run these commands in the download directory.

```sh
sha256sum -c libhextk-dev_0.6.0-5_amd64.deb.sha256
sha256sum -c libhextk-wayland-dev_0.6.0-2_amd64.deb.sha256
sudo apt install ./libhextk-dev_0.6.0-5_amd64.deb ./libhextk-wayland-dev_0.6.0-2_amd64.deb
```

Rebuild applications using the add-on after upgrading the SDK. For Hexface,
run `./build.sh --wayland` from a checkout targeting HexTk 0.6.0.

## Build

From the Hexface checkout, use Rust 1.88 or newer, Python 3.11 or newer and dpkg-deb. Run these
commands inside this directory with the system SDK installed.

```sh
cargo test --offline --locked
python3 package.py
```

The Debian package and SHA-256 file go to the parent project's `dist`
directory. The package adds only the Wayland crate to
`/usr/share/hextk/rust-vendor` and its own documentation. It leaves
the existing toolkit and system defaults alone.

## Use

After installing `libhextk-wayland-dev`, use the same Cargo directory
source configuration as the base SDK and add this dependency.

```toml
[dependencies]
hextk-wayland = "=0.6.0"
```

Import `hextk_wayland::Client` directly or re-export the crate as
`wayland` in a desktop application's platform module.

The native transport currently supports Linux x86-64. The package
provides a client library. A compositor is required to run a session.
