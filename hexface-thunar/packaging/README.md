# Hexface desktop

## Ubuntu 26.04 amd64

Install the single desktop package with `sudo apt install ./hexface_0.5.0-30.ubuntu26.04_amd64.deb`.
It includes Thunar. Sign out, select your user, open the session menu on the
login screen and choose **Hexface (Wayland)** or **Hexface (X11)**.
The package installs distinct session entries for GDM, SDDM and LightDM in
the standard system directories. Choices depend on the backends enabled by
the login manager. Wayland uses the system Sway package, recommended by APT.
The package leaves the default session and display manager unchanged.

Preview 30 gives windows on X11 and Wayland the same title bars, borders and snapping,
adds screenshots and recordings (Snappy), a screen sharing portal, Keyway's settings and
Thunar's menu bar, and can undo moves to the Trash. It needs libhextk-dev 0.6.0-39 and
libhextk-wayland-dev 0.6.0-3 with the patches in `patches/` to build.

Preview 18 unifies X11 and Wayland widgets (settings manager, power and
screensaver settings, Thunar, application finder, and Keyway) onto the shared
HexTk UI, replaces Wayland panel/output/layout polling with Sway IPC event
subscriptions, aligns desktop icon/menu/selection rendering across X11 and
Wayland, and caches Wayland wallpaper frames while culling redundant draws.

Preview 17 shows the Wayland session at the same scale as X11 when no scale is saved
per monitor (Xfce's window scaling factor, such as 200%), keeps the panel responding
after its menus close, and restores minimized windows into their place in the layout.
It needs libhextk-dev 0.6.0-24.

Preview 16 runs the same panel on Wayland as on X11, in place of the separate
Wayland panel: the start menu, window buttons, workspaces, keyboard layout menu
and clock behave as in the X11 session. Sway supplies the windows,
workspaces and keyboard layouts. The panel docks at the bottom and keeps windows above
it. The layout indicator sits in a sunken square. Notification bubbles have a thin
border and a softer shadow, and a notification's click action is no longer shown as
a second button. It needs libhextk-dev 0.6.0-23.

Preview 15 starts the X11 session even when an earlier login left a dead
SESSION_MANAGER address in the user environment, which stopped X11 logins.

Preview 14 gives the Wayland session a Hexface panel in place of Sway's text bar:
the start button, one button per window, the keyboard layout, the clock and log out,
on a surface that reserves its height so windows end above it. Both sessions'
layout switchers show Keyway's flags and codes (PT-BR) and full layout names. It needs
libhextk-wayland-dev 0.6.0-3 to build. On X11, windows that draw their own title bar
(Electron apps such as Claude and ChatGPT) can be dragged, the mouse moves by the
exact desktop scale (1.25, 1.5, 2, ...) as on Wayland, and icons are no longer
stretched to fit a slot of another shape.

Preview 13 no longer asks Xorg to re-read the monitors: session start made about
a thousand such requests, which could stall the X server long enough that the
desktop background never appeared. The background no longer waits for a settled
monitor reading. The Wayland bar gains Applications and Log out buttons.

Preview 12 sizes the X11 mouse pointer for HiDPI screens, starts the Wayland
session through the login manager's seat even when seatd is installed, and stops
Hexface from asking Xorg to re-read monitor EDID in a loop. The launcher only
updates tiles whose contents changed while you type.

Preview 11 shows only Computer, Documents, Trash and Settings on a new desktop,
keeps icons on a grid with an "Allow manual icon placement" menu option, and
shares the desktop folders and icon positions with Ubuntu's desktop. New windows
open centered. The desktop no longer redraws the whole screen when the pointer
moves, selected icons are highlighted, and desktop thumbnails work on Ubuntu 26.04.

Preview 10 updates taskbar button sizing, overflow and display scaling.
The X11 window manager now raises the panel when an application takes focus.

Preview 9 tracks X11 windows even while their taskbar buttons are hidden.
The panel updates when a window becomes eligible or the taskbar changes size.
Applications without a legacy restart command no longer block logout or shutdown.

Preview 8 watches X11 windows, device changes, settings and directories so
idle components can skip repeated queries and file scans.

Preview 7 links the updated HexTk SDK. On Linux, idle X11 workers now sleep
until the display or a queued request needs attention.

Preview 6 reduces idle CPU use by checking for settings and menu changes
before reloading them. Files created inside Home no longer force the
desktop to redraw an unchanged Home icon.

Preview 5 reduces monitor polling and wallpaper rendering work in X11.
The packaged X11 session also restarts failed desktop components independently.

Preview 4 fixes the return to the greeter on accounts with existing Xfce
settings. Upgrade directly from preview 3. Keep your Xfce files in place.
The package owns the system login entries. Hexface prepares its own launchers
in `$XDG_DATA_HOME/hexface/login/native` and keeps its display and session
preferences under `$XDG_CONFIG_HOME/hexface`. Applications continue to use
their usual data and configuration folders.

## Previous release (0.5.0 preview 2)

Choose an amd64 package from the [release page](https://github.com/NullMagic2/Hexface/releases/tag/hexface-v0.5.0-2).
The desktop includes the file manager. The standalone package adds a menu
entry to your current desktop and upgrades the first Thunar preview.

| Distribution | Desktop | Standalone file manager |
| --- | --- | --- |
| Ubuntu 24.04 | `hexface_0.5.0-2.ubuntu24.04_amd64.deb` | `hexface-thunar_0.5.0-2.ubuntu24.04_amd64.deb` |
| Ubuntu 26.04 | `hexface_0.5.0-2.ubuntu26.04_amd64.deb` | `hexface-thunar_0.5.0-2.ubuntu26.04_amd64.deb` |
| Linux Mint 22.x, Ubuntu edition | `hexface_0.5.0-2.mint22_amd64.deb` | `hexface-thunar_0.5.0-2.mint22_amd64.deb` |
| Debian 13 | `hexface_0.5.0-2.debian13_amd64.deb` | `hexface-thunar_0.5.0-2.debian13_amd64.deb` |

Download the matching file and `SHA256SUMS`. Substitute your package name below.

```sh
package=hexface_0.5.0-2.ubuntu24.04_amd64.deb
grep -F "  $package" SHA256SUMS | sha256sum --check - && sudo apt install "./$package"
```

After installing the desktop, sign out and select **Hexface (X11)** or
**Hexface (Wayland)** in a compatible login manager. The Wayland session
uses Sway and Swaybar. APT recommends Sway with the desktop. The full
Hexface panel and window manager run in X11. The launcher creates an
installation under `$XDG_DATA_HOME/hexface/login` on first login, normally
`~/.local/share/hexface/login`. No development SDK is needed to run either package.

For standalone use, open **Hexface Thunar** or run `hexface-thunar "$HOME"`.
Try file operations on disposable copies first. Eligible removable drives
mount automatically by default. Review **File → Media settings** before
connecting a drive. To uninstall, log into another desktop and run
`sudo apt remove hexface` or `sudo apt remove hexface-thunar` as appropriate.
Your personal settings and per-user installation remain in your profile.

## Build from source

Current sources need `libhextk-dev 0.6.0-39` and `libhextk-wayland-dev 0.6.0-3`, both with
the patches listed in `patches/README.md`. The published SDK packages do not contain them.
`hexface-0.5.0-30-source.tar.gz` on the release page has the patched sources. Its
`dependencies/sdk/make-packages.sh` builds both SDK packages from them. Install those first.

To reproduce the older release, use the
tag `hexface-v0.5.0-2` with `libhextk-dev 0.5.1-3`
and `libhextk-wayland-dev 0.5.1-1`. The release uses Rust 1.93.1. Install
Python 3.11 or newer, GNU binutils, dpkg-dev, desktop-file-utils, a C toolchain
and development libraries for XML, SQLite, OpenSSL, PAM, systemd, GLib, XCB
and xkbcommon (including X11). Build on the target distribution. Ubuntu 26.04
uses `libxml2.so.16`. The other three targets use `libxml2.so.2`.

From a fresh checkout, fetch the locked application dependencies once with
`cargo fetch --locked` and `cargo fetch --locked --manifest-path hexface-wayland/Cargo.toml`.
For offline builds, follow `BUILD.md` in the release source archive.
Run these commands from the project root, substituting `ubuntu26.04`, `mint22`
or `debian13` for `ubuntu24.04` as needed.

```sh
./build.sh --wayland
python3 -B hexface-thunar/packaging/build_deb.py ubuntu24.04 --desktop
python3 -B hexface-thunar/packaging/build_deb.py ubuntu24.04
```

Packages go to `target/packages`. Use `--bundle DIRECTORY` for a specific
bundle generation. The packager checks library requirements, desktop entries,
command dispatch, file manager version and a directory listing. To validate
against extracted distribution libraries, pass `--runtime DIRECTORY` containing
their dynamic loader and libraries.
