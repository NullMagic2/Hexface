# Toolkit patches

Hexface 0.5.0-30 was built with HexTk 0.6.0-39 and its Wayland add-on 0.6.0-3 plus these patches.
Apply them with `patch -p1` inside the named crate, in this order:

| Crate in `/usr/share/hextk/rust-vendor` | Patch |
| --- | --- |
| `hex-toolkit-0.6.0` | `hextk-0.6.0-panel-input-and-header-bar.patch` |
| `hextk-wayland-0.6.0` | `hextk-wayland-0.6.0-output-scale.patch` |
| `hextk-wayland-0.6.0` | `hextk-wayland-0.6.0-drag-picture.patch` |

HexTk is linked as a prebuilt library, so rebuild it after patching. The release's source
archive holds both crates already patched, and `dependencies/sdk/make-packages.sh` there
builds installable SDK packages from them.

The other files are history. `hextk-wayland-0.6.0-server-id-reuse.patch` is part of add-on
0.6.0-3, and the `hextk-0.5.0-*` patches were for older toolkits. Do not apply them.
