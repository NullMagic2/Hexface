# Hexface desktop

## Ubuntu, Linux Mint and Debian (amd64)

Choose the matching desktop package for your distribution:

| Distribution | Desktop package |
| --- | --- |
| Ubuntu 26.04 LTS | `hexface_0.8.5-1.ubuntu26.04_amd64.deb` |
| Ubuntu 24.04 LTS | `hexface_0.8.5-1.ubuntu24.04_amd64.deb` |
| Linux Mint 22.x | `hexface_0.8.5-1.mint22_amd64.deb` |
| Debian 13 | `hexface_0.8.5-1.debian13_amd64.deb` |

Install the single desktop package with `sudo apt install ./hexface_0.8.5-1.<distro>_amd64.deb`.
It includes Thunar. Sign out, select your user, open the session menu on the
login screen and choose **Hexface (Wayland)** or **Hexface (X11)**.
The package installs distinct session entries for GDM, SDDM and LightDM in
the standard system directories. Choices depend on the backends enabled by
the login manager. Wayland uses the system Sway package, recommended by APT.
The package leaves the default session and display manager unchanged.

Version 0.8.5 matches **HexTk 0.8.5**, removes legacy custom widget and Adwaita
CSS overrides in favor of HexTk's native widgets and unified `WindowChromeStyle`,
wires the **Ocaso** theme into HexTk's default theme manager (`default_style_engine()`),
and replaces the `libxml2` FFI reader in `hexface-core` with a pure-Rust XML reader so
Ubuntu 24.04, Ubuntu 26.04, Linux Mint 22 and Debian 13 share one portable ABI.

## Earlier 0.6.0 notes

Version 0.6.0 gives every program in the taskbar and in Alt+Tab its icon, also when its
launcher names a picture file or a window class, or when only the window carries one. Games and
other X11 programs that cover the monitor are fullscreen, with every pixel, whichever way they
ask. Delete and Shift+Delete also take the built-in icons off the desktop. Confined programs,
such as Chromium from a snap, get the buttons to minimize and maximize back.

It also puts a speaker and a bell behind the clock. The speaker opens a mixer with the volumes of
the output, each playing program and the system sounds. The bell keeps the notifications of all
programs together with their buttons, and none of them opens a window of its own any more. On
Wayland, X11 programs without a frame, such as VLC, get the title bar, buttons and shadow of the
other windows.

Package 0.6.0-7 opens the screen capture sooner after Print, and each login has its own. One that
an earlier login left behind no longer answers instead. Programs of the desktop end with their
login, but a recording is saved first. A click on the date and time opens a calendar that looks
like the other popups. Window pictures are taken when they are looked at or before a window
disappears, no longer whenever a window gets the keyboard. On Wayland, where a covered window
cannot be read, each window also gives one picture after it opens. A panel set to hide
automatically now does so on Wayland too.

Package 0.6.0-6 keeps games and other programs fullscreen whichever way and in whichever order they
ask for it, also after switching to another window and back, on both displays. The icons of
background programs, such as Steam and Discord, are behind an arrow beside the bell, which shows
only while there are some. The date and time stand in a sunset at the end of the panel. A click on
the six dots hides the panel, and dragging them still moves it.

Package 0.6.0-5 no longer marks an empty Trash as unavailable when no other file manager runs.
The dialogs that create folders and documents on the desktop look like the other questions.

Package 0.6.0-4 stacks the windows of an application into one taskbar button. With thumbnails the
stack shows its windows when pointed at, and without them a stripe for each window. New
notifications open beside the bell with their buttons. The mixer changes a volume by 5% for each
notch of the wheel and switches between sound devices. Delete asks before it moves files to the
Trash and Shift+Delete asks before it deletes them, on the desktop and in Thunar. Copy and paste
work between Thunar, the desktop and other programs, and still do after Thunar is closed. A
selected desktop icon shows its whole name. On Wayland, windows no longer cover the panel, the
buttons of programs such as ChatGPT react, and Chromium without tabs has the usual title bar.
The lock screen on Wayland no longer ends with a red screen that cannot be unlocked.

Package 0.6.0-3 keeps the bell, the mixer and other windows drawn by the graphics card working
after the computer slept. On Wayland, the menus of the desktop have the look and the entries of
X11, Desktop Settings opens, and the last row of icons is no longer behind the panel. Arrange
desktop icons moves every icon in both logins. The lines of the bell and the speaker are thinner,
and the keyboard switcher has rounded corners.

Package 0.6.0-2 lets the mixer read sound cards that report a property twice, keeps small popups
transparent when the graphics card draws them, and calls the removal of built-in icons Delete,
like that of files.
On Wayland, a login starts although an earlier one crashed and left its socket, and a mouse or
keyboard works again after it was unplugged. On X11, a click on the desktop gives it the keyboard,
so Delete and Shift+Delete reach its icons while windows are open. On Wayland, a click on the
desktop closes its own menu.

Preview 33 keeps desktop icons where they were put. Both logins now share one arrangement,
although X11 and Wayland name the same monitor differently, and a renamed file stays in place.

Preview 32 shows the open windows grouped by application while Alt stays down after Alt+Tab,
with previews, the same on X11 and Wayland.

Preview 31 asks before Delete moves files to the Trash and deleted at once with
Shift+Delete, centers the Start menu on its button, puts window actions on the
right click of panel buttons and draws Steam at its proper size on Wayland.
It also fixes the X11 server on Wayland, which ended together with every X11 program
when a menu or window was an odd number of pixels wide or tall.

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

Current sources build directly against the installed `libhextk-dev 0.8.5` SDK and the
in-repository `hextk-wayland` crate. The release uses Rust 1.93.1. Install Python 3.11 or
newer, GNU binutils, dpkg-dev, desktop-file-utils, a C toolchain and development libraries
for SQLite, OpenSSL, PAM, systemd, GLib, XCB and xkbcommon (including X11). Xfconf XML
parsing is pure Rust with no `libxml2` dependency.

From a fresh checkout, fetch the locked application dependencies once with
`cargo fetch --locked` and `cargo fetch --locked --manifest-path hexface-wayland/Cargo.toml`.
Run these commands from the project root, substituting `ubuntu26.04`, `mint22`
or `debian13` for `ubuntu24.04` as needed.

```sh
./build.sh --wayland
python3 -B hexface-thunar/packaging/build_deb.py ubuntu24.04 --desktop
```

Packages go to `target/packages`. Use `--bundle DIRECTORY` for a specific
bundle generation. The packager checks library requirements, desktop entries,
command dispatch, file manager version and a directory listing. To validate
against extracted distribution libraries, pass `--runtime DIRECTORY` containing
their dynamic loader and libraries.
