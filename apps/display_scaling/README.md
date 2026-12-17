# HexTk Display Scaling

> **Module:** `hex_toolkit.apps.display_scaling` · **Updated:** 27 November 2026.\
> **Purpose:** Install and run native X11 scale restoration and settings.\
> **Architecture:** Shared Rust application, atomic installer and XDG launchers.

The native X11 controller restores saved per-connector scales at login and reconciles changes
while the session runs. One elected controller publishes policy across every X screen on the
server. Its settings window and command-line editors merge changes into the same preferences.

| Participant | Policy responsibility |
| --- | --- |
| Elected controller | Publish exact output scales and optional compatibility settings; reconcile drift and reconnects. |
| Additional watchers | Follow the elected owner and take over after it exits. |
| Settings and command-line editors | Serialize read-modify-write edits without overwriting unrelated connector or appearance changes. |
| Native desktop and WM | Consume the owner's scale metadata and shared appearance profile. |
| Installed session starter | Supervise the controller, restart it after a crash and suppress a duplicate autostart watcher. |

The controller pins a canonical configuration path on the X server. A conflicting configuration
is rejected before saving or publishing. The selection identifies the publisher; a kernel file
lock preserves exclusion during external service calls, and ownership is rechecked around
publication. Short server grabs protect native publication; D-Bus calls run outside those grabs.
The pin survives an owner crash so a standby cannot silently substitute another configuration.
Malformed preferences retain the last published state and are retried after repair.

The companion controller shares Hexface's installed-SDK application package at `apps/hexface`.
It builds offline against the prebuilt `libhextk-dev 0.6.0-4` in `/usr/lib/x86_64-linux-gnu/hextk`, using
application-owned settings publication and installation guards over public SDK primitives.
Build and install for the current user:

```sh
python3 tools/build_hexface.py --release
./target/release/hextk-display-scaling --install
```

| Installed item | Default location |
| --- | --- |
| Controller and settings executable | `~/.local/bin/hextk-display-scaling` |
| Settings launcher | `$XDG_DATA_HOME/applications/hextk-display-scaling.desktop` (fallback: `~/.local/share`) |
| Login restoration | `$XDG_CONFIG_HOME/autostart/hextk-display-scaling.desktop` (fallback: `~/.config`) |
| Preferences | `$XDG_CONFIG_HOME/hextk/display-scales.json` (fallback: `~/.config`) |
| Installation receipt | `~/.local/share/hextk/display-scaling-install.json` |

A first installation enables login restoration. Repeating `--install` upgrades the executable
atomically and preserves the existing enabled/disabled startup choice. Installation never rewrites
saved scales. The launchers use the installed executable; removing Cargo output does not break them.

```sh
~/.local/bin/hextk-display-scaling --settings
~/.local/bin/hextk-display-scaling --disable-autostart
~/.local/bin/hextk-display-scaling --enable-autostart
~/.local/bin/hextk-display-scaling --uninstall
```

Removal disables login restoration and removes owned installed files, keeping preferences.
The selected native session stops its supervised controller when that executable is removed.
A standalone watcher runs until it exits or its X connection terminates; a standby can then
take over. Disabling autostart controls the next login and preserves current published values.

For an isolated installation, supply `--prefix`, `--config` and `--autostart-file` paths. A custom
prefix places its settings launcher under `PREFIX/share/applications`; `--applications-dir` can
select another directory. Keep the same installation locations when upgrading or removing it.
The default login entry inherits `DISPLAY` and authentication from each session. Use `--display`
only when an explicitly pinned display is intended.

The settings utility bootstraps a stable executable when run directly from a development build,
preserving disabled startup. `--list`, `--set`, `--reset` and `--watch` remain available; `--help`
lists all arguments. Watch mode retries malformed preference files after repair and exits when
its X connection terminates.

```sh
~/.local/bin/hextk-display-scaling --policy-status
```

This read-only diagnostic reports the canonical configuration, owner window and revision.
An editor queues changes for a running owner. Without an owner it temporarily acquires ownership,
applies the deliberate edit and releases ownership. Settings windows never become periodic
publishers. Removing a saved connector preference clears its former native override, including
when that connector later reconnects. Adjacent `.edit.lock` and `.publisher.lock` files are stable
lock identities; leave them in place while participants may be running.

Xfce consumes the generated entry through its normal
[Application Autostart](https://docs.xfce.org/xfce/xfce4-session/preferences#application_autostart)
mechanism and the [XDG autostart rules](https://specifications.freedesktop.org/autostart/latest/).
This implements installation and login restoration for HexTk's existing scale policy. Core desktop
component adoption, remaining retained-toolkit adaptations and WM integration remain separate work.

## Retained GTK/Xfce settings

The optional Xfce bridge publishes compatible settings to the existing `org.xfce.Xfconf` session
service using HexTk's native Rust D-Bus implementation. The session must already run `xfsettingsd`,
which retains ownership of XSETTINGS and RESOURCE_MANAGER. No toolkit binding is added.

```sh
~/.local/bin/hextk-display-scaling --bridge-status
~/.local/bin/hextk-display-scaling --bridge-xfce
~/.local/bin/hextk-display-scaling --bridge-off
```

Save explicit scales for every active connector, then enable the bridge with `--bridge-xfce`.
Uniform integer layouts also update GTK's window scale. Fractional/mixed layouts publish shared
appearance settings while retaining GTK's existing global integer window scale.
An installed login controller's `--watch` loop reloads the opt-in profile alongside saved scales,
including settings changes and reconnects. Enabling the bridge alone does not install or start a
watcher; use the existing installation/login controls for that. The settings window edits the same
scale file, which a running watcher reads. The [native desktop port](../xfce_session/README.md)
adds an appearance editor for this profile and supplies the selected desktop's fractional/mixed
UI paths directly through HexTk. External GTK clients retain the compatibility limits below.

| Layout / behavior | Bridge result |
| --- | --- |
| Every active connector explicitly set to 100%, 200% or another identical integer scale | Reconcile GTK window scale, logical font DPI and physical cursor size. |
| 125% or 150% | Publish shared font/cursor settings; retain exact HexTk output scales and GTK's existing global window scale. GTK fractional window rendering remains unsupported. |
| Mixed output scales | Publish shared appearance; GTK window scale remains global and unchanged. HexTk cursors use exact target-output density. |
| Unmanaged/reset output, no active outputs or multiple X screens | Report blocked; issue no Xfconf writes. |
| New GTK/Xfce clients | Read existing xfsettingsd publication. |
| Unchanged policy | Skip identical properties; preserve unrelated desktop settings. |
| Disable | Stop publication; retain the last explicit Xfconf choices. |
| XSETTINGS/RESOURCE_MANAGER ownership | Remains with xfsettingsd; the bridge never replaces it. |
| Legacy applications ignoring GTK window scale | Keep their own scaling behavior; the selected core desktop uses the native HexTk port instead. |

The profile is adjacent to the scale file with its extension replaced by `.bridge.json` (normally
`display-scales.bridge.json`). A missing profile disables publication. `--bridge-xfce` creates or
enables this versioned file; edit it atomically while the watcher runs:

```json
{
  "version": 1,
  "enabled": true,
  "font_dpi": 96,
  "cursor_size": 22,
  "font_name": null,
  "monospace_font": null,
  "cursor_theme": null
}
```

Font names use GTK/Pango font descriptions, such as `"Sans 11"`; null preserves the desktop's
choice. `cursor_theme` also preserves the current theme when null. DPI is logical (36–384), cursor
size is logical pixels (1–256), and physical cursor size is bounded to 4096 pixels. At 200%, the
defaults publish window scale 2, font DPI 96 and cursor size 48; multiplying font DPI as well would
scale GTK text twice. Fonts that depend solely on global Xft DPI do not acquire GTK window scaling.
On a mixed 125%/200% layout, an existing GTK factor 2 stays at 2 and the default physical cursor
setting stays at 48. HexTk interprets that as 24 logical pixels using the desktop source density,
then installs 30/48-pixel native cursors on the respective outputs. A new logical cursor size 32
becomes a desktop physical setting 64 and HexTk cursors of 40/64 pixels. Source-density changes
refresh existing themed cursors even when the raw cursor size/theme has not changed.

Appearance publication reads and verifies the existing GTK factor around its writes, rejecting
invalid types, nonpositive factors and cursor overflow before changing appearance. A concurrent
global-scale writer can still create an intermediate mismatch; the watcher retries observed state.
No monitor scale is substituted for GTK's global factor and no GTK window scale is rounded.
Malformed profiles are rejected before publication and watch mode retries after repair. Xfconf's
individual property writes are not a transaction: errors report the applied prefix and a subsequent
pass reads observed state before retrying. All participating HexTk desktop editors use the elected
policy owner; unrelated external Xfconf writers retain their own behavior.

The protocol follows [Xfconf's D-Bus interface](https://github.com/xfce-mirror/xfconf/blob/master/common/xfconf-dbus.xml.in).
The capability boundary follows [GTK 3's X11 scaling contract](https://docs.gtk.org/gtk3/x11.html),
[logical font resolution](https://github.com/GNOME/gtk/blob/3.24.52/gdk/x11/xsettings-client.c) and
[physical Xcursor sizes](https://github.com/GNOME/gtk/blob/3.24.52/gdk/x11/gdkcursor-x11.c).
