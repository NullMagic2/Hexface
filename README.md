# Hexface

Hexface is a Rust desktop environment built on HexTk. It brings familiar Xfce desktop behavior to native Rust components, with particular attention to window management, panels, session recovery, and consistent rendering across displays.

## Why Hexface?

A desktop should feel predictable when you move between monitors, arrange windows, customize a panel, or return to a saved session. Hexface brings these behaviors together in one desktop built around HexTk's native UI and display services.

- **A familiar desktop workflow.** Window snapping, workspaces, application launchers, configurable panels, and bundled plugins support everyday desktop use.
- **Display-aware interfaces.** Fractional and mixed-DPI handling keeps desktop controls and session dialogs usable across different outputs and small workareas.
- **A shared color pipeline.** Desktop components and previews use working-color assets, with output profiles handled by the compositor.
- **Session continuity.** The native session component coordinates application protocols, startup, saving, restore, logout, and optional system services.
- **Explicit control.** Managed native/retained selection, confirmed session editing, live policy checks, and capability reporting make the current behavior visible.

Hexface is a development project. Choose the full Linux/X11 session for Hexface panels, plugins and saved sessions. The **native Wayland desktop** offers wallpaper, file icons, nested menus, clipboard, file drops and notification overlays. It can use your compositor or start a dedicated Sway session with a bottom workspace bar. Window controls, workspace integration and color management depend on compositor support. [Wayland coverage](hex-desktop/WAYLAND_COLOR.md) lists the remaining gaps.

## Verano

**Ocaso** pairs a sunset wallpaper with a blush and lavender taskbar. Two more summer palettes are available. Try **Brisa** for a turquoise coast or **Mango** for golden dunes. Each one includes a matching Start button and wallpaper miniatures.

After building, run `python3 tools/run_hexface_demo.py --bundle --verano ocaso --duration 600`. Substitute `brisa` or `mango` to compare them. On Wayland hosts with rootful HiDPI Xwayland, the demo opens a private X11 session there and matches the host scale. It falls back to Xephyr on X11 or when Xwayland is unavailable. The launcher prints the desktop and panel renderers. Look for `hardware=True` to confirm GPU presentation. Layout, icon decoding and wallpaper generation still use the CPU. Use `--xephyr` for explicit keyboard capture or `--software` for CPU rendering with Mesa Lavapipe. Headless demos use this path when Lavapipe is available. A regular session reads `HEXFACE_VERANO` at startup. Existing custom panel backgrounds and wallpaper settings take precedence.

## Using Start on X11

The panel remembers each output's starting resolution for the session. On resize,
desktop shortcuts, the taskbar and the open Start menu scale together using the smaller of the
width and height ratios. The resize factor ranges from 75% to 300%, with final
shell density limited to 75–400%. This leaves the saved display scale unchanged.
The standalone session publishes uniform scaling through XSETTINGS and Xft.
The managed X11 settings daemon uses matching per-output scale overrides.
GTK on X11 uses an integer window scale and the remaining fraction for font DPI.
Mixed densities retain the configured global GTK scale. Dedicated Wayland logins
apply saved connector scales through Sway. Joined sessions follow their compositor.

Click the hexagon. The menu opens centered on it, wherever the panel is, and typing searches at once. Drag the category strip or turn the wheel over it to move one category per notch.
While the strip has keyboard focus, the wheel also changes categories over the app grid.
Left and Right switch categories, Home and End jump to the first and last, and Down
moves into the grid. Use the arrows to move, Page Up and Page Down to switch pages,
and Enter to launch. Press **/** to return to the search. Escape clears a search
or closes the menu.

Right-click an app to pin or unpin it. The gear next to search opens the Berry,
Violet and Frost accents and the opacity and blur controls. Click **Done** to save.
The glass effect samples the Verano wallpaper and works without a compositor.
Explicit custom menus and displays too small for the grid use the classic menu.

Click a window's button in the panel to show or minimize it. Right-click it for
Activate, Minimize, Maximize / restore and Close.

The Start power button and `hextk-desktop-session --logout-dialog`
open the same session panel. Press **Escape** or click **×** to dismiss it.

## Using Task View

On X11, press **Super+Tab** or right-click a wallpaper miniature. Click a window to focus it, or drag its preview onto another desktop. Use **New desktop** and the × on a desktop to manage one to three desktops. **Escape** closes Task View.

Right-click the single-square Show Desktop button to hide or reveal the wallpaper miniatures. Hover over a running app to read its title. Windows of one app share a button in the taskbar: click it to choose one from a list with a small picture of each, or right-click it for their actions. Turn off **Show pictures of the windows in a group** in the taskbar's settings for a plain list, or **Group windows by application** for one button per window. To hide the whole taskbar, click the six dots near the clock. Drag them to move the taskbar. Move the pointer to the screen edge to bring it back.

## Install the preview

[Download Hexface for Ubuntu, Linux Mint or Debian](https://github.com/NullMagic2/Hexface/releases).
Choose the **hexface** package to add the X11 and Wayland login entries and the
complete desktop, including Thunar. The Wayland session uses Sway. To run
just the file manager in your existing desktop, choose **hexface-thunar**.
Both packages leave your current desktop and file manager defaults in place.
See the [installation and source build guide](hexface-thunar/packaging/README.md).

## Run tests

Run `./build.sh --test` for build and packaging checks and Rust library tests.
Use `--x11-only` for the base SDK workspace. Tests leave your bundle unchanged.
After a bundle build, run `python3 hexface-thunar/test_browser.py target/bundle/current --chrome`
to exercise the toolbar and clipboard on a private X11 display. Use `--address`
for just the location field.

## Build

All Hexface components link statically to a prebuilt amd64 HexTk archive. Hexface 0.8.5 builds
directly against the installed **HexTk 0.8.5** (`libhextk-dev`) SDK and the in-repository
[`hextk-wayland`](hextk-wayland/) crate — no toolkit patches or separate Wayland SDK package are
required. See the [build guide](hexface-thunar/packaging/README.md#build-from-source).
Use the compiler recorded in `/usr/lib/x86_64-linux-gnu/hextk/rustc.txt`
(Rust 1.93.1 for this package). Cargo uses the system package's adapter
in that directory. The [system HexTk migration](milestones/hexface-migration-milestones.html)
tracks desktop integration. The [native widget milestones](milestones/hexface-native-widgets-milestones.html)
cover desktop controls, settings choosers and the Wayland settings dashboard.
After building the bundle,
run `python3 -B tools/check_hexface_start_menu.py` to check Start menu navigation
and live resizing on a private X11 display at 100%, 125% and 150% scaling.

Cargo resolves application dependencies, including `serde_json` and `indexmap`,
from the local registry cache using the workspace lockfile. On a new machine
with network access, run `cargo fetch --locked` once to populate the cache.

Build the configuration service, command-line tools and Thunar library with

```sh
CARGO_TARGET_DIR="$PWD/target/system" python3 -B tools/build_hexface.py --core
./target/system/debug/hexconf --version
```

Build the shared controls and the standalone X11 window manager with

```sh
CARGO_TARGET_DIR="$PWD/target/system" python3 -B tools/build_hexface.py --x11
CARGO_TARGET_DIR="$PWD/target/system" cargo test --offline --locked -p hexface-wm
sh tools/check_hexface_accessibility.sh
```

The tests start a private Xvfb server and use xdotool, xrandr and the Python
AT-SPI bindings. The accessibility check starts its own D-Bus session.
The manager runs as `./target/system/debug/hexface-wm` on an X11 display
with no existing window manager. It uses Alt+Tab to switch windows, Super+1
through Super+3 for workspaces. Drag to an edge or corner to preview a snap
in the theme accent. Super+Left/Right takes half the screen. Super+Up
maximizes and Super+Down restores a placed window or minimizes a floating one.
Super+Shift+Arrow keeps the other axis, so Super+Left followed by
Super+Shift+Up takes the upper left quarter. Super+Home, Page Up, End and
Page Down go directly to the four corners, respectively. Double-click a title
bar to maximize the window or restore it. The Wayland login has the same
gestures and keys.

X11 programs in the Wayland login draw at the screen's full resolution and take
their size from the desktop's scale. The desktop enlarges the windows of programs
that ignore that scale, such as xterm or those run by Wine, so they look softer.
Steam and other programs with a built-in browser engine follow the scale themselves.
A window that fills the screen, such as a game, keeps every pixel. Programs that
draw no frame of their own, such as VLC, get the one that the X11 login gives them.

Run `./target/system/debug/hexface-display` to list X11 connectors and their
scale ratios. Use `--set CONNECTOR 5/4` for 125% or `--set CONNECTOR auto` to
clear the live override. The `--apply FILE` option reads saved preferences.

The [Wayland add-on](hextk-wayland/) is maintained directly in this repository and builds
against the installed `libhextk-dev 0.8.5` SDK when running `./build.sh`. Its independent
workspace keeps the X11 build usable with `./build.sh --x11-only`. On a Wayland session, run

```sh
CARGO_TARGET_DIR="$PWD/target/system" python3 -B tools/build_hexface.py --wayland
./target/system/debug/hexface-wayland --outputs
```

Use `--wallpaper FILE.png` on a compositor with layer-shell support to run
the background host. For an isolated integration test with Sway and grim,
run `bash tools/check_hexface_wayland.sh`. The test uses two virtual outputs
and starts its own bus and compositor with XWayland disabled.

The three build modes write separate receipts and preserve the desktop bundle.
The desktop, session and power services build against the system packages.
The standard bundle supports Wayland and X11 and uses the system compositor.
Use `./build.sh --x11-only` on machines without the Wayland SDK. ICC transforms use the CPU with the streamlined SDK.

The Rust workspace requires Rust 1.85 or newer. From this repository:

```sh
python3 tools/build_hexface.py
./target/debug/hextk-desktop-session --session-capabilities
```

The build wrapper invalidates cached SDK artifacts when an installed source revision changes, even when its crate version stays the same. The second command prints the build/configuration capability manifest and needs neither a display nor a session bus. A running native manager also exposes current observations:

```sh
./target/debug/hextk-desktop-session --session-manager-capabilities
```

The build produces the desktop/session host, display-scaling controller, session logout utility, session settings utility, desktop settings utility, and standalone `hex-desktop`, [`hex-appfinder`](hex-appfinder/README.md) and [`hexface-notifications`](hexface-notifications/README.md) executables. Use `hexface-notifications-settings` to manage alerts and browse history. The `hextk-desktop-session` command name is retained for launcher compatibility.

The [Core package](hexface-core/README.md) also builds `hexconf` and `hexconfd`. The service now writes Xfconf XML by default. Use `--memory` on a private session bus for a disposable demo.

The standalone `hex-desktop` component executes reload, wallpaper-next, desktop-menu,
window-list, arrange, debug and quit commands. Its native action profile is separate
from scaling: `--config /path/scales.json` uses `/path/scales.hex-desktop.json` for
wallpaper selections and saved icon order. For example:

```json
{
  "version": 1,
  "backdrops": {
    "*": {
      "enabled": true,
      "images": ["/absolute/path/first.png", "/absolute/path/second.png"],
      "current": "/absolute/path/first.png"
    }
  }
}
```

`hex-desktop --next` advances enabled galleries; disabled or empty galleries remain
unchanged. On X11, `--arrange` sorts the admitted desktop file icons using the SDK's locale
collation and saves their source-format grid positions. Thumbnail previews use the standard
optional thumbnail service; icons follow native workareas and exact display scaling, with
scrollable overflow. Application menus reuse the XDG catalog; window menus use current EWMH
clients. Desktop icons support saved-layout matching and legacy import, minimized-window mode,
and pointer selection. The detailed milestones track configured activation, keyboard navigation,
file/device policy and drag-and-drop separately. Live monitor reconciliation and the typed Xfconf channel/migration layer are documented in [hex-desktop](hex-desktop/README.md).

## Compact release

Run `./build.sh` from the Hexface root with Python 3, Cargo and GNU binutils installed.
It builds offline with the system HexTk package, strips staged copies, then checks
all 20 commands and a disposable managed installation. A successful build switches
`target/bundle/current` to the complete release in one operation. Run
`./build.sh --check` to verify the current files, hard links and SDK receipt.

Thirteen desktop commands share one executable through hard links. The three Core
utilities, power service, screen locker, locker controller and platform inspector
remain separate. Each command still runs in its own process. System libraries
remain dynamically linked. Keep the whole directory together and preserve hard
links when copying it, for example with `cp -a` on Linux.

```sh
./build.sh
python3 tools/run_hexface_demo.py --bundle --verano ocaso --duration 600
```

Rebuild with the same command after a source or SDK change. The launcher pins
the selected generation for the demo. Older generations stay on disk for running
sessions. The build leaves system packages, configured login sessions and home
directories untouched.

The X11 demo provides Computer, Documents, Trash and Settings shortcuts.
Computer opens the filesystem root with mounted drives in the file manager sidebar.
Documents follows the XDG location and creates the default Documents folder on
first use if needed. Trash opens the recovery view. The full Settings dashboard
currently requires X11.

### Keyboard layouts

The taskbar shows a layout switcher beside the speaker when two or more layouts
are configured: the active layout's flag and code, such as PT-BR, from the
codes and flags the Keyway package installs. Click it for Keyway's menu: the
layouts by name, the on-screen keyboard, the language and Keyway's settings.
`hextk-desktop-session --keyway` opens the settings with a single layout too, and
`hextk-desktop-session --keyway --keyboard` the on-screen keyboard.

The settings have Keyway's three pages. **Layouts** adds, orders and removes up to
four layouts and holds the options, **Shortcuts** sets the switching keys by
pressing them, and **Alt codes** shows each layout's code pages. Changes are saved
and applied at once. Shortcuts, Alt codes, flags, colours and language are kept in
Keyway's own `~/.config/keyway/config.toml`. The layout list is Hexface's
`keyboard-layout` settings channel, shared by the X11 and Wayland sessions; until
one is chosen, both use the system's keyboard configuration. Names follow the
language chosen in the menu, or the desktop's.

The same menu and settings run in both sessions. Desktop-wide virtual typing is
X11-only.

### Screenshots and recordings

Hexface includes Snappy, drawn with HexTk. **Print Screen** or the Snappy menu entry
freezes the screen: drag to select, then capture a picture or record a video. Pictures
can be copied, saved or read as text. **Print Screen** again stops a recording. An
installed standalone Snappy opens this version inside Hexface, and both share
`~/.config/snappy/preferences.ini`. A Print Screen shortcut set to another program
is kept on X11. The Wayland session always opens Snappy.

Recording uses `ffmpeg` on X11 and `gst-launch-1.0` with PipeWire on Wayland. Text
recognition uses `tesseract`. Language packs are installed for the current user.

Applications that share the screen ask through Hexface's own desktop portal, which
offers screenshots and screen sharing in both sessions.

### Keyboard navigation

**Alt+Tab** goes back to the window used before. While Alt stays down, a card shows the open
windows grouped by application, with a preview of each. Tab and Shift+Tab go to the next and
previous application, Left and Right to its other windows, and Up and Down also change the
application. Releasing Alt, Return or a click on a preview switches; Escape or a click outside
the card cancels. Minimized windows come last and are restored when chosen.

If the host desktop takes the shortcut, start the X11 demo with `--xephyr`, focus its window
and press **Ctrl+Shift** to capture input. Press **Ctrl+Shift** again to release it.

When joining an existing
Wayland session, Hexface leaves its compositor's shortcuts in place.

In the X11 demo, press **Super+D** to show the desktop and **Super+T** to
focus the panel. Repeat the shortcut to return. Custom shortcut profiles
take precedence.

Use **Tab** or **Shift+Tab** to move through controls, **arrows** to choose a
direction, **Home** or **End** to jump, and **Enter** or **Space** to activate.
On the desktop, **Shift+F10** opens the menu. A dashed outline remembers the
last shortcut after a click on the wallpaper. The blue tint lasts only while
pressing the shortcut. A single click still opens it.

In Thunar, **F6** enters control navigation and **Esc** returns to the file
list. **Tab** moves between controls or switches panes in split view.
**Ctrl+Tab** and **Ctrl+Shift+Tab** cycle through open tabs.

## Session selection

Use a dedicated configuration root when setting up a development installation. For example:

```sh
XDG_CONFIG_HOME="$HOME/.config/hexface" \
  ./target/debug/hextk-desktop-session --install \
  --prefix "$HOME/.local" --config "$HOME/.config/hexface/scales.json"

./target/debug/hextk-desktop-session --select-session-backend native \
  --prefix "$HOME/.local" --config "$HOME/.config/hexface/scales.json"
```

Managed installation creates explicit native and retained X11 session entries, together with a selected Hexface entry. Make the entries available through your display manager's configured session directory. Selection takes effect at the next login. The retained backend remains the initial selection; selecting `retained` restores it through the same command.

The installer refuses foreign targets and changes to a running managed installation. Native login initializes a missing profile with the implemented startup/session services; existing user profiles and saved data are preserved. Retained mode uses the external Xfce session manager. Native mode uses external system-service authorities where declared by its capability manifest.

### Staging display-manager entries

For a distribution package, run the following after a compact release build.
Choose a new destination directory. The staging tool leaves the running system
and login manager unchanged.

```sh
python3 -B tools/stage_hexface_login.py target/login-package
```

The package tree contains an X11 entry under `usr/share/xsessions` and, for
dual builds, a Wayland entry under `usr/share/wayland-sessions`. The login
launcher creates a per-user installation in
`$XDG_DATA_HOME/hexface/login` (normally `~/.local/share/hexface/login`)
and refreshes it when the desktop executable changes. Allow space for a copy
of the desktop executable for each user.

Run `python3 -B tools/check_hexface_shortcuts.py` for the X11 scale checks
and `python3 -B tools/check_hexface_login.py` for a disposable Xvfb login.
Add `--idle-seconds 65` to measure the packaged X11 session at 3840 × 2160
after 16 seconds of warmup. The result counts one CPU core as 100% and
includes reaped helpers. It excludes Xvfb and external desktop services.
Add `--sway /usr/bin/sway` to the login check for two headless Wayland sessions
and a Thunar restore check. These tests do not exercise a physical greeter.

### Wayland login

In a dedicated Sway session, enable SaveOnExit to reopen supported Thunar
windows and App Finder on the next login. This setting is off by default.

With Wayland support enabled, the installer also writes `wayland-sessions/hexface.desktop` under the configured data root. The **Hexface (Wayland)** entry requires Sway at `/usr/bin/sway`, Swaybar, a native desktop selection and the Auto or Wayland platform. Your display manager must search that session directory. This entry starts its own compositor and leaves XWayland disabled.

Inside an existing Wayland session, use the installed `hextk-desktop-session --start-session` with the native session and desktop selected and a named `WAYLAND_DISPLAY`. The compositor must support layer-shell v4, xdg popups, a seat and native data devices. See [managed login](hex-desktop/README.md#managed-wayland-login) for controls and diagnostics.

## Session settings

Within a native Hexface session:

```sh
hexface-session-settings --general
hexface-session-settings --saved
hexface-session-settings --autostart
hexface-session-settings --clients
```

These views cover session preferences, saved sessions, application autostart, and running-client preferences. Optional power, locking, update, and compatibility services are reported according to their current configuration and availability.

## Source layout

| Folder | Responsibility |
| --- | --- |
| `hex-appfinder/` | Application finder, compact Run mode and session bus service |
| [`hex-power_management/`](hex-power_management/README.md) | Opt-in power and screensaver services, brightness control, display sleep and presentation mode. The [U06 milestones](milestones/hex-power_management-milestones.html) track the service ports. |
| [`hexface-thunar/`](hexface-thunar/README.md) | Browse, preview, open and manage local files on X11 and Wayland. See the [U07 milestones](milestones/hexface-thunar-milestones.html). |
| [`hexface-platform/`](hexface-platform/README.md) | Inspect display capabilities and additional panel plugins. Follow the [U08 milestones](milestones/hexface-platform-milestones.html). |
| [`hexface-core/`](hexface-core/README.md) | Shared Rust library, Xfconf XML service and headless settings reader |
| [`hexface-notifications/`](hexface-notifications/README.md) | The notifications in the panel's bell, their history and settings, on X11 and Wayland |
| [`hexface-mixer/`](hexface-mixer/README.md) | Volumes of the output, each playing program and the system sounds, opened from the panel |
| `hex-desktop/` | Desktop-only process, command service, X11 ownership and native Wayland background/output adapters |
| `hexface-session/` | Native session authority, application protocols, startup, save/restore, system policy, settings, capabilities, and deployment |
| `apps/hexface/` | Rust application package, desktop policies, compositor, and executable entry points |
| `apps/xfce_session/` | Native desktop, panel, settings, and window-management interfaces |
| `apps/display_scaling/` | Display-scaling controller and its interface |
| `src/` | Shared application integration and compatibility launchers |
| `tests/` | Shared independent fixtures used by the application tests |
| `reports/` | Behavior matrices, source inventories, and implementation evidence |

The [X11 and Wayland roadmap](reports/xfce-rust-behavior-matrix.html#platform-roadmap) tracks the two backends independently. Wayland is the long-term primary target. X11 remains a supported login choice. XWayland compatibility has its own checks.

Browse [all milestones](milestones/README.md) or open the [Thunar native widget report](milestones/hexface-thunar-native-widgets-milestones.html).

Read the [session milestone report](milestones/hexface-session-milestones.html) and [desktop behavior matrix](reports/xfce-rust-behavior-matrix.html) for the current scope. The [hex-desktop milestones](milestones/hex-desktop-milestones.html) map the xfdesktop replacement and native Wayland prerequisites. The [hex-appfinder milestones](milestones/hex-appfinder-milestones.html) cover application search, Run mode and custom actions. The [notification milestones](milestones/hexface-notifications-milestones.html) cover delivery, quiet mode, history and the panel indicator. The [Core milestones](milestones/hexface-core-milestones.html) cover configuration, shared UI, desktop services and managed provider selection. Open the HTML reports locally to use their filters.

## License

Hexface uses the GNU Library General Public License, version 2 or later. See [LICENSE](LICENSE). Source and reference files retain their provenance and attribution notices.
