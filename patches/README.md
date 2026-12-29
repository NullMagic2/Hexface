# Toolkit patches

Hexface 0.5.0-30 and later are built with HexTk 0.6.0-39 and its Wayland add-on 0.6.0-3 plus these patches.
Apply them with `patch -p1` inside the named crate, in this order:

| Crate in `/usr/share/hextk/rust-vendor` | Patch |
| --- | --- |
| `hex-toolkit-0.6.0` | `hextk-0.6.0-panel-input-and-header-bar.patch` |
| `hextk-wayland-0.6.0` | `hextk-wayland-0.6.0-output-scale.patch` |
| `hextk-wayland-0.6.0` | `hextk-wayland-0.6.0-drag-picture.patch` |

From 0.6.0 the first patch also lets an open popup move when it changes its size on Wayland, and
gives the PulseAudio client what the sound mixer needs. It accepts properties that a sound card
reports twice, and Vulkan windows with an alpha visual stay transparent when nothing is cut out.
On Wayland it asks for the mouse and keyboard again when they come back after being unplugged.
From 0.6.0-3 a lost graphics device, as after the computer slept, is replaced by a new one.
From 0.6.0-4, on Wayland, one notch of the wheel counts once, a submenu opens right beside its
menu, and a widget over another one lets the pointer through when it is asked to.

HexTk is linked as a prebuilt library, so rebuild it after patching. The release's source
archive holds both crates already patched, and `dependencies/sdk/make-packages.sh` there
builds installable SDK packages from them.

The other files are history. `hextk-wayland-0.6.0-server-id-reuse.patch` is part of add-on
0.6.0-3, and the `hextk-0.5.0-*` patches were for older toolkits. Do not apply them.
