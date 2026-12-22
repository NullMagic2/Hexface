# Porting evidence and history

These notes record the original development workspace. In this standalone repository, Cargo runs from the root, build outputs are under `target/`, and session sources are in `hexface-session/`. See the [project introduction](../README.md) for current build and selection commands.

# Hexface desktop

**Hexface** is the native Rust desktop built with HexTk from the Xfce behavior baseline.
Its selected X11 session uses a Rust HexTk component host for its desktop UI. This is
a native component port. It avoids the global
integer window-scale constraint of retained GTK UI. The selected session uses the native Rust
HexTk window manager alongside the headless Xfce settings and session services.

| Desktop path | Native implementation |
| --- | --- |
| Window manager | Per-output native-density frames, titlebar controls, move/resize, task activation, workspaces, maximize/fullscreen and logical-size restoration. |
| Panel | Output-bound panels with saved placement, rows and length, application menu, workspace chooser, desktop/task controls, managed clocks/separators/trays, directory/window menus and a power indicator. |
| Desktop | Per-output background, file/folder icons, default-application file launches and context menu. |
| Application finder / Run | Search installed desktop entries, launch without fake file arguments, and run explicitly entered commands with quoted arguments. Command execution does not evaluate shell substitutions. |
| Settings | Searchable XDG module discovery, display modes/placement with timed rollback, exact display scaling, appearance, workspaces, configuration editor, input inventory, panel items and desktop preferences. |
| Required session dialogs | Native logout, restart and shutdown confirmations, using Xfce's session service. |
| Notifications | Native bubbles, replacement, icons/image data, actions, dismissal, expiry, bounded output placement and overflow queuing. |

All these paths use the existing exact-scale widget, font, icon, menu and input services.
Panel/desktop surfaces keep physical output bounds while allocating logical content. Notifications
use bounded physical viewports; dialogs scroll when their contents exceed the available space.
The component host consumes the controller's published output metadata rather than maintaining
another continuous scale writer. Shared appearance and desktop preferences are observed live.

The WM consumes the same output metadata and appearance profile. Frame extents, cursor rasters
and title text follow exact output scales. Native panels publish physical reservations, including
internal edges in vertically stacked layouts; other docks use standard EWMH struts. The WM
publishes standard workareas plus per-output workareas that HexTk monitors and popup placement
consume. Maximization fits decorations inside that output's usable area and honors application
size limits. Fullscreen uses the whole output. Live scale, panel and output changes reflow these
states; restoration retains the saved logical client size. Core X11 save sets preserve application
windows if the WM exits unexpectedly.

Build both companion executables offline against the installed development package
`libhextk-dev 0.5.0-1`:

The standalone package at `apps/hexface` pins `hex-toolkit = 0.5.0` to the installed Cargo
directory source `/usr/share/hextk/rust-vendor`. The helper validates every resolved dependency
path before compiling; no workspace toolkit dependency or patch is used. New service policy
(Xfconf, settings ownership, panel control and installer guards) belongs to the application
facade; widgets, rendering, X11, D-Bus, snapping and scale primitives use the installed SDK.
`--release` selects optimized binaries. Existing root binary commands are forwarding launchers;
install or package the binaries under `apps/hexface/target`, rather than those launchers.

Build:

```sh
python3 tools/build_hexface.py
```

Install into a dedicated configuration root. The project staging installation uses
`work/desktop-session/config` and `work/desktop-session/prefix`; it does not activate the host login.
For an independent installation, choose absolute paths for the configuration root and prefix:

```sh
XDG_CONFIG_HOME=/absolute/native-profile \
  apps/hexface/target/debug/hextk-desktop-session --install --prefix /absolute/native-prefix
```

Installation publishes stable executables, native settings launchers, helper commands, a session
descriptor and a private Xfce failsafe selection. The companion scale controller is installed
together, preserving any existing disabled login-restoration choice. Foreign files and symlinks
are refused. Upgrades preserve preferences and the selected Xfconf session configuration,
including its normal rewrite by Xfconf.

Launch the installed selection from an X11 login environment:

```sh
/absolute/native-prefix/bin/hextk-desktop-session --start-session
```

The starter restores its recorded XDG configuration/data roots and prepends its own helper
directory to the child session's PATH. The host and helpers use the recorded scale preferences.
Before launching Xfce it refuses an already managed display, creates a session bus when needed,
and starts the elected scale controller if login restoration is enabled. It supervises that child
and restarts it after a crash. The generated autostart entry detects this supervised session and
does not launch a duplicate watcher. A disabled restoration choice stays disabled.
The private `xfwm4` helper selects the native WM role of the installed Rust executable; it does
not load or patch the system Xfwm4. Existing managed installations gain this helper on upgrade,
while foreign commands and user-rewritten session configuration remain protected.
The session descriptor is staged under the data root's `xsessions` directory; deployment into a
display manager's session search path is a separate installation choice. Do not start a second
session inside an existing desktop on the same display.

Xfce starts the native WM and headless settings service first, then autostarts the native host. This
ordering avoids Xfce 4.20's D-Bus registration crash during failsafe client initialization.
The host reuses HexTk's native session-client support for end-session queries and termination.
The selected configuration masks the old panel, desktop and notification UI hosts.

The session starter holds a nonqueued, nonreplaceable `org.hextk.DesktopSettingsPolicy` lease
for its lifetime. A second starter on the same session bus is refused before it starts a scale
controller or Xfce session. `DesktopSettingsOwnership` assigns XSETTINGS/resources, output
startup/hotplug configuration and input settings to the retained `xfsettingsd` as one capability group; exact
scale publication keeps its existing X11 election and fencing. A native capability handoff
requires the retained daemon to release `org.xfce.SettingsDaemon` first. Native mode reserves
that name without replacing or queueing behind an existing owner. The API supplies ownership
control, not replacement implementations of the retained helpers. The interactive native display
editor below uses its own per-screen transaction lease; it does not globally take over the daemon
or remove retained input policy. The separate native settings service below supplies profiles,
automatic lid/hotplug reconciliation and XSETTINGS after an explicit service handoff.

`xfconf::XfconfChannel` supplies the native Rust configuration client used by the appearance
bridge. It supports bounded typed scalars/variant arrays, property reads and writes, lock
checks, recursive resets, complete channel refreshes and explicit change polling. Local
bindings supply typed defaults without writing them; resets let the server restore system
defaults or remove absent overrides. Polling authenticates the service generation and re-reads
signalled values so queued events cannot overwrite a newer observation. Invalid values keep
the last valid cache, and owner replacement requires an explicit reconnect. Calls block and
belong on a worker or controller thread. Writes preserve unselected keys; a multi-property
publication is not atomic. Native JSON scale/component preferences remain separate records.
Reset/default semantics follow the [Xfconf channel contract](https://developer.xfce.org/xfconf/xfconf-Xfconf-Channel.html).

The native WM runs an application-owned workspace policy through the installed SDK's public
X11 and D-Bus APIs. The workspace editor (`--workspace-preferences`, also available from Desktop
Settings or the installed `xfwm4-workspace-settings` helper) uses that same typed policy.
Each display/screen has a nonqueued `org.hextk.Workspaces.D<number>.S<screen>` owner. Clients pin
its unique owner and use revisions to reject stale edits. A separate session-bus settings lease
prevents two display instances from racing the shared Xfconf record. Count is bounded to 1–64, with bounded,
nonempty UTF-8 names. Count and the complete name history are one atomic Xfconf property at
`hexface-workspaces:/state`; active names are published to `_NET_DESKTOP_NAMES`, while the WM
owns count, selection, workareas and client placement. Count reduction clamps selection and
repairs relocated clients' `_NET_WM_DESKTOP`, preserving sticky clients. Inactive names survive
native count reduction/re-expansion and WM restart. Selection remains WM-owned.

Initial state imports the existing `xfwm4` count/names. A read-only startup snapshot is captured
before SDK WM initialization so the retained helper cannot replace a nondefault count with the
SDK's temporary initial count. The snapshot is committed only after native WM ownership succeeds. Later legacy settings edits and EWMH
client changes are reconciled into the canonical record and reflected back to pagers. A pending
native edit takes precedence until acknowledged; otherwise WM count changes precede legacy
settings edits and root-name changes in a reconciliation pass. Unrelated Xfconf keys are retained.
Static configuration locks are checked before edits; malformed/stale state is rejected. The
native editor does all service work on a worker and requires explicit reload after a conflicting
edit. An acknowledgement failure reports that saved intent may already have applied and leaves
it pending for reconciliation. The root properties and legacy mirrors are separately acknowledged
publications, rather than a distributed atomic transaction.

Workspace policy is independent of `xfsettingsd`. The retained daemon still supplies its other
settings helpers and cannot unload its compatibility workspace observer individually; that
observer may remain active over the legacy mirror. Equality-based publication keeps it convergent.
Stopping it is unnecessary for native workspaces. The policy checks the native WM's supporting
window and selection before mutations, and reconnects its Xfconf channels after owner loss.
Standalone WM operation without a session bus keeps the SDK's core workspace behavior; the
settings policy/editor needs the selected session's bus. W10 supplies indexed workspace insertion/deletion
and configurable navigation wrapping, described below.

Managed desktop installs and removals hold a stable installation lock. When the session
installer upgrades the companion controller, it holds the desktop lock and then the controller
installation lock through publication and rollback. Returned publication failures restore the
previous executable, helper links, receipts, launchers and startup entries, including a disabled
controller startup choice. The standalone controller installer/remover shares its controller
lock. Preferences are retained. These are file-level rollback guarantees, not a crash-atomic
filesystem transaction; empty parent directories and stable lock files may remain. Manual file
writers and independent startup-entry edits do not participate in those installer locks.

The native panel process exports `org.xfce.Panel` at `/org/xfce/Panel`, including introspection
and all six upstream control methods. Preferences and item dialogs select a persistent numeric
panel ID, retained under its output connector name through disconnect/reconnect. Heights and
launcher lists belong to each panel; the previous launcher record migrates automatically.
A zero preferences socket ID opens a native window; a live nonzero InputOutput X11 socket
embeds the same preferences using the installed SDK's pure Rust XEmbed Plug. Invalid IDs
return `InvalidArgs`. Panel termination/restart releases its windows and bus owner separately
from the desktop and notification coordinator.

`AddNewItem("launcher", arguments)` accepts installed desktop-entry IDs, absolute desktop-file
paths and local `file://` URIs. Empty argument lists open the item selector. Adding or importing
persists usable native launcher buttons without launching applications. Imports are bounded
regular files copied privately alongside `*.panel.json`; the installed SDK registry validates
them and its existing Exec parser launches them without a shell. Each import retains its
original desktop-file identity for activation, and remains usable after its source is removed.
Malformed entries or arguments reject the complete add operation. Removing an import's last
panel reference also removes its unused private copy. `Save` persists native panel preferences.
`PluginEvent` supports the native `applicationsmenu` `popup` event on the selected panel;
unhandled events return false. Legacy C/GObject binary plugins remain outside the Rust port.

Native clock, separator, tray and directory/window menu extensions use protocol version 1 in separate Rust child processes.
A worker exchanges bounded, big-endian length-prefixed JSON frames over private Unix streams;
requests and replies carry matching generations and sequence IDs. Configure messages carry
output name, logical size, mode, row count and rational scale. The parent alone owns widgets.
EOF, malformed/oversized frames, stale replies or a 400 ms frame deadline retire the child and
clear its view. Recovery permits three restarts with exponential delays, then remains failed
until the panel is restarted. Diagnostics retain the retired generation after recovery, so periodic
status observers do not miss the short backoff state. Unacknowledged clocks show a placeholder.
Shutdown kills and reaps children. `AddNewItem` can persist clock
or separator/tray/directory/window instances on the selected panel; `PluginEvent(kind, "refresh", false)` returns
an acknowledged result. Extension selection is separate from launcher preferences. This is a
native process boundary; it does not supply the legacy C/GObject plugin ABI or port every
optional Xfce plugin. Other plugin behavior remains in its own matrix rows.

Scale and appearance editors submit serialized merges to the shared policy protocol. Only the
elected controller publishes continuously; native components and the WM consume its output
metadata and canonical appearance profile. Additional standalone watchers follow the same owner
and can take over if it exits. Start a new installed session after upgrading to replace running
executables with the new versions.

`--appearance`, `--appearance-themes`, `--settings`, `--display-settings`, `--settings-manager`, `--applications`, `--panel-preferences`,
`--desktop-preferences`, `--workspace-preferences` and `--logout-dialog` open individual native paths. `--help` lists
diagnostic options, including bounded lifetime and a native component status file.
`--window-manager` runs the WM directly on an otherwise unmanaged X11 display. It refuses a
display already owned by another WM; use an isolated server for development.

Use the same installation roots with `--uninstall` to remove only owned native selection files.
Output, appearance and desktop preferences are retained. The companion controller remains a
separately managed D02 installation and can be removed with its own uninstall command.

## Native snap controller

The WM owns a shared Rust snap controller. `DesktopWindowManager::request_snap` accepts an
explicit physical outer-frame rectangle, a named layout on a selected output, clear, restore,
or maximize-toggle command. The existing
maximize decoration uses this entry. Explicit placement uses the WM's output selection,
reservations, decorations and size hints; unsuitable clients or targets are rejected.

During a titlebar move, physical output edges automatically select a constrained layout.
Target detection uses the pointer's physical root coordinates and output density, independently
of which output contains most of the moving window. The selected layout still uses the usable
workarea after panel reservations. Crossing a shared output seam replaces the candidate;
leaving the edge band or finding an impossible fit withdraws it.

| Pointer target | Drag result |
| --- | --- |
| Left / right edge | Left / right half |
| Top edge | Maximize |
| Bottom edge | Bottom half |
| Output corner | Corresponding quarter, taking priority over adjacent edge layouts |

Edge bands are 8 logical pixels and corner bands 32 logical pixels at the target density.
Corner targeting still requires an edge hit. A move must travel at least 4 logical pixels on
either axis at its starting density before automatic targeting activates; clicks and tiny
jitter do not snap. Only primary-button release commits. The release coordinates are checked
again, so an obsolete motion candidate cannot commit after the pointer leaves its target.

Escape and the native move-cancel request discard the candidate and restore the starting
geometry, maximize state and prior snap placement. Pointer and keyboard grabs share the
backend's checked lease; refusal rolls back acquisition, and every exit retires ownership.
Resizing never arms an edge target. Output/workarea or appearance replacement cancels an active
drag; hiding, withdrawal and WM shutdown also discard pending targets. Explicit tool requests
remain available during a move until the next actual drag motion.

Snapping captures the first floating client rectangle, its exact scale and output origin.
Changing layouts, maximizing or entering/exiting fullscreen retains that snapshot. Restore
converts directly from its original density to the current output, rechecks current application
size hints and clamps the frame into the usable workarea. An impossible fit preserves history
and geometry. Standard EWMH restore and the maximize restore control use the same saved geometry.
Clear deliberately accepts the current geometry as the new baseline instead of restoring it.

A titlebar click or tiny jitter preserves the snapped/maximized state. Once movement crosses
the activation distance, drag-out restores the saved size under the pointer, retaining the
horizontal grip fraction and density-scaled titlebar offset. Crossing output densities derives
the size again from the original snapshot. Escape restores the prior placement, maximize state
and floating history. A committed floating move or border resize establishes a new baseline;
resnapping during a drag preserves the earlier floating snapshot. Cancelling a resize retains it.

A pending target has a hollow blue outline with a contrasting outer edge. Its physical bounds
are exactly the constrained frame that release will place, including the chosen output's
decoration and client-size limits. The three-logical-pixel stroke is rasterized at native target
density. A few narrow override-redirect windows leave the center uncovered and avoid requiring
a compositor or a full-window backing allocation. They never become managed clients or receive
focus; the drag retains input ownership until the outline is destroyed.

Unchanged targets reuse their pixels and native windows. Target changes replace the outline,
exposure repaints it, and managed restacking keeps it above client frames and panels. Leaving a
target, cancellation, release, constraints becoming impossible, hiding, topology changes and
client destruction remove it. If visual allocation fails, the target is withdrawn while the
ordinary move remains usable. `_HEXTK_WM_SNAP_PREVIEW` on the root reports
`version, client, x, y, width, height, scale numerator, scale denominator`, followed by the strip
window IDs; the property is absent when there is no preview.

The native WM also supplies keyboard placement for the active, mapped and visible client.
Docks, desktop surfaces, fullscreen and minimized windows are ignored. Pointer drags retain
their own keyboard lease and do not accept these actions.

| Shortcut | Placement |
| --- | --- |
| Super + Left / Right | Corresponding half; in a top/bottom half or quarter, select that side's quarter. |
| Super + Up | A side half or bottom quarter moves to its top quarter; bottom half moves to top half; otherwise maximize. |
| Super + Down | A side half or top quarter moves to its bottom quarter; bottom half restores the floating window; otherwise bottom half. |
| Super + Shift + Arrow | Reapply the current named layout on the nearest spatial output in that direction. Without a named layout, use the arrow's left/right half, maximize or bottom half. No wrapping. |
| Super + Z | Open the layout picker for the active eligible window. |

Hover the native maximize control for half a second, or click it with the secondary mouse
button, to open the same picker. Its nine region thumbnails render at the owner's output
density. The panel fits the usable workarea and moves above the control or shrinks its rows
when there is insufficient space below. It borrows the owner's native-density cursor and
does not become a task-list client.

Choose a region with the primary button, or navigate with arrows, Tab/Shift+Tab, Home and End,
then press Enter or Space. Regions that cannot satisfy the application's size constraints are
gray and cannot be chosen; keyboard navigation skips them. Escape or an outside primary click
dismisses the picker without changing placement. Clicking the maximize control while its picker
is open retains ordinary maximize/restore behavior. Owner hiding/destruction, geometry or hint
changes, display changes and shutdown close the panel and release its input lease.
`_HEXTK_WM_SNAP_PICKER` on the root reports `version, owner, popup, x, y, width, height, scale
numerator, scale denominator, selected cell plus one, enabled-cell mask`; cells follow the layout
ID order below, and zero selection means none. The property is absent while the picker is closed.

Keyboard actions use the same target-density decoration, workarea and client constraints as
dragging. Impossible fits preserve the existing placement. Output shortcuts reapply a layout;
logical unsnap restoration retains the first floating snapshot. Layouts also reflow after display and workarea changes.
Caps/Num/Scroll/Shift Lock variants follow the observed modifier map; extra Control or Alt do
not match. Ambiguous Super modifier roles are left unbound. Core first-column standard arrow
and Z keysyms and an unambiguous Super modifier are required, with at most 256 planned exact grabs.
Mapping changes retire obsolete grants, retain unchanged grants and retry conflicts without
stealing another client's bindings. Shutdown releases only recorded grants. The root's
`_HEXTK_WM_SNAP_KEYS` CARDINAL property reports `version, granted count, conflict count` and
is removed on clean shutdown.

Named placements retain their connector and layout through live density, workarea, appearance
and output-position changes. Reflow uses the current scale, decorations and application limits;
it leaves the original floating snapshot intact. Native HexTk windows read the published snap
state before scale reconciliation, retain WM physical bounds and refresh scaled size hints
without discarding a valid layout. Super+Shift+Arrow explicitly transfers the
layout using the same placement path. Minimized windows stay minimized, and fullscreen windows
retain their pending layout for exit from fullscreen.

If the connector disappears or can no longer fit the layout, recovery tries the nearest fitting
output, with deterministic geometry/primary/name ordering. A recovered window stays on its
replacement connector when the old display reconnects. If no output can fit, the window becomes
floating with a reachable titlebar and retained restore history. When even floating geometry
cannot fit, recovery finds a legal size honoring minimum, base, increment and aspect limits,
exposing the top-left grip while the window extends beyond the workarea. Invalid or natively
unrepresentable hints use bounded normal geometry. Custom physical frame requests return to
floating geometry when display geometry changes, since they carry no named layout intent.

Native clients can send a format-32 `_HEXTK_WM_SNAP` ClientMessage to the root, with the managed
client as its window and the normal substructure notify/redirect delivery masks. The root
advertises protocol version 1 in a CARDINAL property of that name and lists the request/state
atoms in `_NET_SUPPORTED`.
The root's `_HEXTK_WM_SNAP_LAYOUTS` CARDINAL property advertises the protocol version followed
by supported layout IDs; clients can check it before submitting the layout request.

| Request | Five 32-bit words |
| --- | --- |
| Clear placement, retaining current geometry | `0, 0, 0, 0, 0` |
| Explicit outer frame in physical root pixels | `1, x, y, width, height` |
| Toggle existing maximization | `2, 0, 0, 0, 0` |
| Named layout on the output containing a root point | `3, layout ID, root x, root y, 0` |
| Restore the saved floating geometry | `4, 0, 0, 0, 0` |

| Layout IDs | Regions in the selected output's usable area |
| --- | --- |
| 1 / 2 | Left / right half |
| 3 / 4 | Top / bottom half |
| 5 / 6 | Top-left / top-right quarter |
| 7 / 8 | Bottom-left / bottom-right quarter |
| 9 | Maximize, with both EWMH maximized states |

Layouts divide physical workareas after panel reservations. Shared split edges allocate odd
pixels to the right or bottom without gaps. Decorations use the target output's exact density
and stay inside the region. Client sizes honor minimum, maximum, base, increment and aspect
hints; the largest legal client area is selected. Constrained right/bottom layouts retain their
selected edges, leaving any spare space on the opposite side. An impossible fit is rejected
without changing the existing placement. Aspect calculations distinguish an explicitly supplied
base from a minimum-size fallback, following [ICCCM WM_NORMAL_HINTS](https://xorg.freedesktop.org/archive/current/doc/xorg-docs/icccm/icccm.html#WM_NORMAL_HINTS_Property).

Coordinates are signed two's-complement words within core X11's signed 16-bit position range;
sizes are positive and fit unsigned 16-bit geometry. The Rust request encoder checks these
limits. `_HEXTK_WM_SNAP_STATE` on the client reports six CARDINAL words:
`version, state, x, y, width, height`. State 0 is free, 1 is a pending candidate and 2 is placed;
free geometry words are zero. The visible outline follows pending controller state. The WM removes
this property on withdrawal. Invalid requests leave existing geometry intact.

The port covers the roadmap's minimum desktop paths. It does not provide the old C panel-plugin
ABI or complete Xfce feature parity. Optional plugins, arbitrary third-party applications and
their toolkit scaling behavior remain their own implementations. The native WM provides the
minimum session window-management paths rather than complete Xfwm4 feature parity. Additional
decoration/workarea paths, session-wide policy ownership, snap-controller hooks and
S02's constrained baseline layouts, S03's native edge/corner dragging, S04's exact target
preview, S05's keyboard placement, S06's layout picker and S07's floating restoration are
implemented, including S08's layout-preserving output transitions and hotplug recovery.


## Managed panel plugins

Open **Panel Items** from the settings dashboard, or run
`hextk-desktop-session --panel-items` while the native panel is running. The catalog distinguishes
managed clock, separator, tray and directory/window menu instances, components already supplied once per panel, and
unavailable modules. Instances have persistent numeric IDs; the dialog supports adding, removing
and configuring them. Complete panel item composition controls built-ins, launchers and managed
providers together, including cross-panel moves and packing.

The private `extensions.json` record uses schema version 3. Versions 1–2 migrate on save with exact
backups. Each output receives a default clock only once; removing it survives reconnect/restart.
Duplicate IDs are repaired with diagnostics. Unknown modules and opaque upstream tray preferences
remain disabled and exportable rather than being silently interpreted as native preferences.

Clock preferences select digital, analog, binary, fuzzy or LCD mode, seconds, 12/24-hour graphical
time, fuzzy precision, format and local/UTC/installed-IANA timezone. Formats include date and time
fields, locale weekday/month names, offsets, epoch seconds and actual timezone abbreviations.
Fuzzy phrases and AM/PM are English; alternative calendars and every upstream display option are
outside this scope. Invalid formats/zones reject saving. Graphical faces use sRGB-tagged SDK images
and logical sizing. A click toggles one native calendar anchored to its output and timezone date;
Escape closes it. Calendar observations follow midnight, wall jumps and suspend/resume while
preserving navigation within the same source date. An optional owner-checked logind observer
supplements wall/monotonic discontinuity detection. Settings updates preserve provider identity.
Separators support transparent, line, handle and dots styles, expansion and logical minimum size.
Their allocation-driven SDK drawings follow the current foreground with half alpha. Requested
cross size follows the assigned row span in either orientation; zero spans all rows. Hidden
items release their cells while preserving instance identity. The workspace pager also follows
its assigned span so a one-row pager does not inflate every row of a multirow panel.

Tray preferences independently enable XEmbed and StatusNotifier items and set a logical icon size
(or follow the panel icon size). One manager owns the X11 screen selection without displacing an
existing owner. It validates bounded root-child dock requests and XEmbed metadata, publishes
orientation/visual/colors/physical icon size, and tracks names, crashes and bounded balloon text.
Surviving foreign windows are rescued before socket/output retirement and panel replacement.
The first enabled connected tray owns legacy sockets; StatusNotifier items can appear on multiple
panels. Legacy balloon messages appear as tooltip text; separate balloon notification windows and
compositor-specific transparency parity are outside this scope.

The application-owned StatusNotifier watcher/host uses installed SDK D-Bus transport. It registers
both service-name and object-path items, deduplicates unique-owner/path identities, follows an
existing KDE watcher without replacing it and takes over when that owner exits. Properties/signals,
Active/Passive/NeedsAttention, themed icons or bounded network-ARGB pixmaps, attention/overlay
pixmaps, tooltips and left/middle/wheel actions update live. Menus decode bounded DBusMenu trees
with nested entries, separators, enabled/visible state and toggles. Clicked events are fenced to
the current owner and menu membership. Invalid data retains the previous good snapshot. The
freedesktop item interface is a fallback for KDE-incompatible items. Item-specific theme search
paths, named overlay composition, menu icon-data, animation and full external tray interoperability
remain outside the recorded contract. All faces and tray images use installed-SDK scale and
color primitives; these features do not certify unified desktop ICC assignment.

## Native configuration editor and input inventory

The settings dashboard opens **Configuration Editor** and **Input Devices**. Their standalone
roles are `hextk-desktop-session --configuration-editor` and `--input-devices`.
The editor discovers channels, filters live properties, validates typed values, checks locks,
detects stale observations and supports property/subtree/channel reset. Writable values are
string, boolean, byte, signed/unsigned 32-bit and 64-bit integers, finite double, and flat mixed
arrays of those types. Forms are bounded to 64 nodes; the list shows 128 matching properties
at once while filtering the complete snapshot. Unsupported types, including 16-bit integers and
nested arrays, remain available for inspection/reset. Xfconf has no atomic compare-and-swap;
observation checks detect conflicts but cannot eliminate every concurrent-write race. A reset
error can follow an applied backend change, so the editor reports uncertain outcomes and
reloads observed state before another attempt.

Input Devices uses the installed SDK's XI2 queries to show roles, capabilities, enabled state,
attachments and available product identity. Refresh includes hotplug. Runtime device IDs are
transient, and ambiguous hardware identities are labelled rather than saved as unique profiles.
This view is read-only: physical handedness, acceleration, scrolling and driver-property setters
remain owned by `xfsettingsd`, since the installed development SDK does not expose those setter
APIs. No live-session input settings are changed by the inventory.


## Panel placement and dimensions

Panel Preferences now selects an output, edge (top, bottom, left, right or floating), mode
(horizontal, vertical or deskbar), position and drag lock. The panel grip moves an unlocked
panel; dropping near an output edge snaps to that edge, and an interior drop saves a floating
position. A drop outside connected outputs is rejected. Changes made during a drag invalidate
its saved observation. A missing bound connector hides the panel until reconnect rather than
moving it to another output. The home key and numeric ID remain stable when rebinding, so
launchers and managed plugins follow that panel. Multiple panels may share an output.

Positions use percentages of available travel. Spanning joins the bound output's contiguous
strip of aligned outputs at the same scale; holes, staggered edges and different densities end
that strip. This keeps every part of a spanned panel reachable at one consistent density.

Row size is 16–128 logical pixels and row count is 1–6. Horizontal panels distribute native
sections across rows; vertical/deskbar panels distribute them across columns. Fixed length and
minimum/maximum automatic length use percentages with hundredths precision. Automatic length
follows measured content within those limits; physical geometry is capped to the output.
Overflow scrolls with the wheel (Shift for horizontal movement) or keyboard inside the fixed panel
viewport; panel viewports omit scrollbar controls to preserve compact row dimensions. Icon size is logical, with zero selecting
automatic sizing; icons are capped to available row space. Provider configuration receives the
saved mode, rows, row size and current output scale.

Panel records use version 4. Loading versions 1/2 supplies placement defaults; version 3 supplies
visibility defaults. Existing IDs, heights, layout, launcher lists and imports remain intact; saving
publishes the new version. Invalid dimensions,
orientations or schemas reject publication. Preferences detect stale edits before saving.

Hexface now supports reservations on all four edges, including internal monitor edges, through
an atomic native property consumed by its own WM policy. Standard EWMH struts remain the
compatibility path for outer root edges. Other WMs need this native protocol to interpret internal
bottom/side reservations; root-edge struts cannot represent those without covering other outputs.


## Panel autohide and workareas

Open **Panel Preferences → Per-panel placement, visibility and appearance** while Hexface is
running to edit a panel. The panel-specific preferences offer **never**, **always** and
**intelligent** autohide. Always hides when the
pointer leaves; intelligent hides only when the active, visible client frame overlaps the panel.
Minimized, off-workspace clients and show-desktop state do not count as overlap. Defaults are
350 ms to hide and 225 ms to reveal, configurable from 0–60,000 ms. The native loop checks
monotonic deadlines every 250 ms, so transitions can be delayed by a refresh interval.
The reveal strip defaults to 3 logical pixels and follows output density and the selected edge.

Menus and drags hold independent generation-scoped freeze leases. Closing one nested
interaction cannot release another, and expired deadlines/tokens cannot act on a replaced
surface. Pointer dragging, a click without movement and cancel/lock behavior retain P01's rules.
Disconnecting an output retires both its panel and reveal windows; reconnect restores preferences.

**Reserve workarea space** applies when autohide is disabled. Autohiding panels overlay the
workarea even while revealed, following XFCE and preventing intelligent overlap feedback.
Visible fixed panels publish one versioned physical edge/rectangle record. The WM combines
mapped docks per output, taking maximum same-edge extents rather than adding overlapping
panels. Move, resize, hide, disable and destruction retire old reservations. Maximized and snapped
windows reflow; fullscreen still uses the complete output.

`_HEXFACE_PANEL_RESERVATION` is a six-CARDINAL record: version 1, edge, signed x/y, width and
height. Edges are 1 left, 2 right, 3 top, 4 bottom; `[1, 0, 0, 0, 0, 0]` explicitly clears it.
Presence of a malformed or unsupported native record suppresses stale legacy fallback. Only
absence selects legacy top reservations or standard EWMH struts. The native WM advertises
`_HEXFACE_PANEL_RESERVATION_VERSION` and is the sole publisher of `_HEXTK_OUTPUT_WORKAREAS`
and `_NET_WORKAREA`. The latter is one global rectangle and cannot describe internal gaps;
native per-output records and actual managed frame placement retain that distinction.

The installed SDK has no general reservation injection API, so Hexface owns an adapted Rust WM
policy under `apps/hexface/src/desktop_wm/manager.rs`. Its source baseline is pinned in
`reports/hexface-wm-policy-baseline.json`. X11 transport, snapping, rendering, text, widgets and
scale primitives still resolve the installed development package. Installed SDK files are unchanged.


## Per-panel appearance and complete item composition

The panel-specific preferences and **Panel Items** open **Panel background and opacity** and
**Complete panel item layout**. Theme, solid color and PNG backgrounds are per panel; foreground
styling follows its built-ins and provider widgets. PNG inputs are bounded to 16 MiB encoded and
decoded data. A missing image uses the configured color and reports the fallback. The renderer
continues to use installed-SDK CSS, PNG, exact-scale and drawing APIs.

Enter/leave opacity is stored as percentages. It applies only while an X11 compositor owns the
screen's `_NET_WM_CM_Sn` selection; owner loss restores opaque windows. Hexface's WM policy is
not a compositor. Native tests verify background pixels and emitted opacity properties with a
private selection-owner fixture; they do not certify compositor blending or ICC/GPU correctness.

Middle-drag an item to reorder it or move it to another connected panel. A clipped physical line
marks the insertion point. Built-ins remain unique per panel: a move onto an enabled duplicate is
rejected. Launcher and provider IDs survive moves; provider processes retain their PID. Each item
has visibility, expansion, logical minimum size and row-span controls (`0` spans all rows).
An independent item-layout lock prevents edits. Source removal, lock changes and stale snapshots
cancel an active drag without resurrecting removed items. Window dragging keeps its separate grip
and position lock.

The bounded `panel-customization.json` sidecar uses schema 4 and preserves existing panel schema 4
and extension records. Existing provider/launcher reorder controls update their slots while retaining
the complete bar's interleaving and per-item packing. Cross-panel membership/order edits preflight all records and reject stale
observations. Returned publication failures restore only records written by that edit when their
contents still match; conflicts are preserved and reported as uncertain. This is not a crash-atomic
multi-file transaction, and filesystem observations cannot provide atomic compare-and-swap.

## Panel profiles, typed events and task actions

**Panel Preferences → Per-panel placement, visibility and appearance → Import or export panel
profile** opens the native migration editor in an owned process (`--panel-profile`). The preferences
window is hidden with its draft preserved, then restored when the editor closes. Enter an absolute
path, preview the import, review
unsupported settings, then apply. Imports replace all panel records and require current item
layouts to be unlocked. Before publication, `panel-profile-backups/import-*` archives the exact
input, replaced records and a manifest. A changed source or changed native record invalidates
the preview. Returned write failures attempt conflict-aware rollback and retain the archive;
this is not a crash-atomic transaction.

The importer accepts bounded UTF-8 `xfce4-panel` Xfconf XML channel version `1.0` (configuration
versions through 2) and version-1 Hexface native export bundles. It maps panel size, rows, mode,
length, binding, snapped placement, locks, autohide/reservations, background/opacity, built-in
ordering, launcher IDs, clock format/timezone, separator settings and task grouping/filter/sort/scroll
preferences. Absolute placement offsets,
RGBA alpha and other unsupported properties are explicitly reported and preserved in the untouched
XML source. Unknown plugin settings remain disabled native records and survive export. Existing
native panel versions 1–3, plugin version 1 and composition versions 1–2 upgrade with exact
`.pre-v*.bak` input backups;
unknown native schemas refuse overwrite. XML DTDs/external entities are rejected.

Export creates a new file containing canonical panel, provider and composition records plus retained
source data. It never overwrites an existing export. Launcher desktop files, plugin RC files and PNG
assets remain external: install those separately when moving the profile to another machine. No
profile import launches an application or loads a legacy plugin ABI.

`PluginEvent` carries the original typed D-Bus value through the native provider protocol using
the installed SDK's wire codec. Scalars, byte arrays, variants, structures and dictionaries retain
their types. Each value envelope is limited to 4096 bytes. Providers decode and echo the value;
the host verifies this acknowledgement against the original generation and request sequence.
Kind-wide delivery queues all receivers before one 800 ms shared wait. Expired queued requests
and replacement generations do not receive stale events. `refresh` accepts typed payloads;
unknown event names return false. Existing configure/calendar actions require false booleans,
and applications-menu popup requires a boolean. Unsupported bundled plugins retain their own
feature contracts; event routing does not implement those plugins.

Task buttons follow the installed SDK's current EWMH client list, excluding docks, desktop windows
and skip-taskbar clients. Current-workspace and sticky tasks are shown by default; minimized tasks remain
available. Per-panel Task preferences also select all workspaces, the bound monitor or all
monitors, urgent off-workspace windows and minimized-only filtering. Application grouping uses
bounded WM_CLASS metadata; unknown applications remain separate. Monitor ownership follows the
largest physical intersection. Urgent tasks have a static marker; animation is not implemented.
An active task has an indicator and highlighted background. Clicking it minimizes it;
clicking an inactive or minimized task activates/restores it. The action menu provides explicit
activate, minimize, maximize/restore and close. Every action rechecks a fresh snapshot, so a removed or
excluded target becomes a harmless no-op instead of using stale widget state.
Creation, application/creation,
title, application/title and manual order are selectable. Creation order survives stacking changes;
title changes reorder live. Manual order offers Ctrl+left-drag or Move earlier/later actions. Saved
window IDs are live-display ordering hints; absent IDs are ignored, including after profile import.

An overflow menu keeps every eligible task reachable, including grouped members, and supports
keyboard navigation. Ctrl+Down opens it from a focused task control. Overflow sizing uses logical
units and reserves the menu control before packing task rows; the panel viewport handles tiny
allocations. Wheel cycling can be disabled or wrap at the ends, follows the current eligible order,
and pauses while a menu is open. Foreign drags activate a hovered task after the configured dwell
(default 500 ms); leaving, menu focus, task removal, policy/order changes and own panel drags cancel
pending activation. Preferences persist in composition schema 4, with exact schema-1/2/3 backups and
default task settings on migration. Native profile exports include these settings. Application icons
and extended click preferences retain their separate contracts.


## Workspace pager and Show Desktop

Per-panel preferences expose **Workspace pager and Show Desktop**. The pager switches between
schematic window miniatures and named or numbered buttons, with configurable rows (columns on
vertical panels), wheel enablement and endpoint wrapping. Workspace names/counts and the active
selection follow live EWMH observations. Miniatures project up to 64 current non-minimized windows
across the physical desktop into logical cells, including sticky windows on each workspace.
Clicks recheck the current count. Serialized wheel steps use fresh selection state. Native panel
viewports retain access when the pager exceeds a tiny allocation. This implements real workspaces;
foreign virtual-viewport WMs and window DND between workspaces remain separate. W10 supplies
the directional WM keyboard policy.

Show Desktop follows external EWMH changes and offers a state-dependent caption and tooltip.
Left-click hides the WM's non-minimized regular clients except skip-taskbar windows. Turning it
off restores that set while preserving existing minimization and workspace membership, and restores
eligible focus. Sticky clients participate; removed clients are never recreated. Mapping/activating
a regular client cancels the restore set, leaving the other hidden clients minimized, following
the downloaded Xfwm behavior. Normal workspace switches preserve the pending set.

Middle-click shades/unshades current-workspace task clients through the native WM. The frame
collapses to its titlebar without changing the saved client geometry or minimizing it. Dock,
desktop, undecorated and fullscreen clients do not shade. Ctrl+middle-drag moves the Show Desktop
panel item; other items retain ordinary middle-drag.

Optional pointer hover shows the desktop after 500 ms and restores it on leave only when that
hover issued the activation. Primary button press adopts the pointer visit before native grabs;
physical pointer departure, rather than a grab-induced Leave crossing, controls restoration.
Clicks adopt explicit state, and disabled/removed/retired controls
cancel owned hover activation. A foreign drag toggles once after the same dwell and retains the
result after leaving. Menus and own panel grabs suspend pending activation. Native XDND contexts
are weak and source liveness is checked. These preferences migrate from composition versions 1–2
with exact backups, and XML/native profile imports/exports carry their supported values.


## Applications menu and launcher groups

Panel Preferences → **Applications menu and launcher preferences** selects a custom absolute
`.menu` path or the XDG menu, title/icon, generic names, icons and tooltips. The Rust menu resolver
loads localized desktop entries and directory labels, category/boolean rules, nested menus,
exclusions, layout order/separators, merged files/directories, deleted menus, moves and unallocated
entries. User desktop IDs mask system entries, including hidden overrides. Without a menu file,
common categories and Other provide a usable default. Menus rescan once per second, defer replacement
while mapped, and revalidate membership on activation. Malformed live files retain the last menu
and appear in component diagnostics. XML external entities are never resolved. Garcon layout
inlining/aliases and legacy menu formats are outside this implementation.

Launchers expose an arrow for a group of installed desktop IDs, a right-click menu with desktop
actions and preferences, label/tooltip options, an optional main-button menu and move-first policy.
Grouped entries remain one stable movable panel item. Imported primary entries retain their private
copy and original activation identity; additional entries use installed IDs. Imported primaries
retain their identity rather than participating in move-first. Missing entries disable their launch
controls and stale membership rejects activation.

Drop a URI list onto a launcher or its menu entry to launch files/URIs. The application expands
`%f/%u` once per operand and `%F/%U` as a vector, decodes local file URIs for file fields, handles
`%c/%k/%i/%%`, removes absent operands and never invokes a shell. Unsupported/malformed fields,
nonlocal file operands and invalid/oversized drops fail before spawning. Working directories,
terminal launch policy, desktop actions and D-Bus Activate/Open/ActivateAction retain desktop-entry
semantics. Drop completion reports Copy only after launch dispatch succeeds. This scope does not
include middle-click clipboard launching or every upstream arrow-placement option.

Composition schema 4 carries application-menu and per-launcher settings; versions 1–3 load with
defaults and receive exact backups before upgrade. Native profiles carry the settings, and Xfconf
XML imports map application-menu preferences and preserve grouped launcher entries.


## Session actions, directory and window menus

The Start menu power button opens native controls for logout, restart, shutdown, lock, suspend,
hibernate, hybrid sleep and switch user. A background worker discovers the current Xfce session
manager and queries capabilities plus logout/switch/sleep inhibitors. Denied, malformed or missing
capabilities disable affected controls and provide reasons. Unsupported inhibitor queries leave
the session manager as the final authority; denied queries do not bypass policy. Available screen
locking uses the freedesktop screensaver service or an executable `xflock4` helper. Missing services
remain explicit; Hexface does not infer power permission from installed command names.

Session/sleep confirmation is enabled by default. Select the same action twice within six seconds
to confirm it. Escape dismisses the sheet without sending a request. The optional save-session flag and confirmation preference
persist privately in `session-actions.json` beside the scale configuration. This policy is shared
by panel session dialogs and is separate from panel profile bundles. Dispatch rechecks current
capabilities/inhibitors and pins the service's unique owner. Failures stay in the dialog rather
than closing it on an unacknowledged request. Confirmation is explicit; the upstream unattended
countdown and every fallback helper/power backend are outside this contract.

Add **Directory Menu** or **Window Menu** through Panel Items. Each has its own native preferences,
stable ID, provider and composition entry. Directory settings select a local absolute base path,
hidden entries and semicolon-separated whole-name `*`/`?` file patterns. An empty pattern shows
only directories. Menus show directories before files, follow valid symlinks, skip broken links and
bound traversal to 256 entries and five nested levels, with Open Folder access beyond the limit.
Unreadable directories show a disabled diagnostic. Selected file and root identities are rechecked;
removed/replaced/retargeted files produce a native error. Desktop entries use the existing checked
Rust launcher plan; other files/folders use the installed SDK's default URI application dispatch.
Menus refresh when reopened. Remote URI enumeration, terminal/create-document commands and every
upstream display preference remain outside this local-filesystem contract.

Window Menu lists eligible EWMH clients, including minimized and sticky clients. Preferences select
all/current workspaces, workspace labels and urgent off-workspace clients. Choosing a workspace
switches to it; choosing a window switches to its workspace and activates it. Callbacks recheck
membership and current preferences, so a closed window becomes a harmless no-op. Popups freeze
panel hiding and task cycling. The native plugin `popup` event accepts false to open a ready menu
at its button; diagnostics publish popup generation/mapping for independent observers. XML/native
profiles carry supported directory/window preferences and preserve opaque source settings. Global
workspace creation/removal and extended window action submenus retain their separate scope.


## Settings discovery and display transactions

`--settings-manager` discovers visible Settings desktop entries using XDG data-root precedence,
localized names/descriptions/keywords, desktop visibility and TryExec rules. Native modules are
listed alongside supported external modules. Search accepts multiple words; categories include
Personal, Hardware, System, Desktop and Other. Tab navigates controls and Enter launches a sole
available search match. Discovery refreshes while open and validates the selected entry again
before dispatch. Missing executables, invalid Exec fields and socket-only commands display a
reason. Legacy pluggable modules launch as standalone programs with their declared arguments;
Hexface does not implement the legacy plug/socket ABI. Search uses Unicode lowercase matching;
full locale collation and canonical Unicode normalization remain outside this implementation.

**Displays**, `--display-settings`, and the installed `xfce4-display-settings` helper open the
native topology editor. `--settings` continues to open the separate exact-scale editor. Displays
lists current connected outputs and advertised resolution/refresh choices, supported rotation
and reflection, physical X/Y coordinates, primary output, mirror and side-by-side layouts, and
output disabling. Negative coordinates are normalized together, preserving relative placement.
The planner validates current modes, CRTC allocation, clone capabilities and framebuffer limits
before changing the server. Nonidentity CRTC transforms and panning are refused explicitly.
Output ICC/gamma state and saved logical scale policy are not rewritten by this editor.

Apply starts a separate process guardian with a private socket and a per-screen X11 lease. It
captures the previous topology, applies the validated plan, and opens a fresh native confirmation window with **Keep** and **Revert**
for ten seconds. The small modal surface follows an active output independently of editor scrolling. Timeout, Cancel/Escape or editor death restores the previous available layout.
Output capability loss selects a usable surviving layout; a usable superseding external layout
is preserved. The confirmation window follows an active output and uses installed SDK density.
A private `<scale-config>.display-pending.json` journal records an unconfirmed change before
mutation, qualified by display/screen and an X-server nonce. If the guardian itself is killed,
the next transaction on that same server recovers the journal before accepting another change.
Profiles now persist separately as described below. Simultaneous loss of both processes cannot provide immediate
rollback; server termination invalidates its nonce. The selected session keeps retained settings/input services by default; native automatic
policy requires an explicit handoff.

RandR mode requests use an application-owned bounded adapter because the installed development
SDK has no public modeset API. Authentication, setup validation and connection identity come from
the installed SDK; subsequent wire requests exclusively own that connection. No installed SDK
source, GTK binding or extra native dependency is added. Private Xorg tests exercise modes,
mirroring, primary selection, actual timeout, editor/guardian death and output disabling, with
native controls at 125% and 150%. Hardware rotation/reflection, physical cable removal and every
RandR driver remain subject to hardware validation.


## Saved display profiles and native settings service

Displays now provides named **Save current confirmed layout**, **Apply saved layout**, and
**Delete saved layout** controls. Save captures live confirmed state; pending display transactions
block profile edits. Apply always uses the existing ten-second confirmation guardian. Profiles
store resolution, refresh, rotation/reflection, placement, primary state and monitor identity in
`<scale-config-stem>.displays.json`, independently of transient RandR mode/output IDs. Valid EDID
blocks include their checksum. A unique EDID can follow a renamed connector; absent or duplicate
EDIDs require the same connector. Differing EDIDs never match just because a connector was reused.
Unsupported saved modes or ambiguous matching profiles leave the current layout unchanged.
Catalog edits use a kernel-released file lock, private atomic replacement and a strict versioned
schema; unknown versions are preserved. Scale and ICC preferences remain separate.

The same dialog configures automatic matching, new-output **preserve / extend / mirror** behavior,
and internal-display lid handling. These preferences run in the headless native service:

```sh
apps/hexface/target/debug/hextk-desktop-session --settings-daemon --config /absolute/scale.json
```

This command requires an explicit handoff from `xfsettingsd`. It refuses existing settings-policy
or upstream daemon owners and existing XSETTINGS selections; it never stops/replaces them. The
installed session retains `xfsettingsd` by default until an explicit settings-daemon handoff is selected. This task does not change the user's running session or login selection. The
native service implements display/publication policy, toolkit propagation and core keyboard
repeat/NumLock, keyboard layouts, command shortcuts and pointer profiles. Keyboard accessibility is implemented below; unlisted helper parity and hardware certification remain separate. Use an isolated profile/server when developing that handoff.

The native reconciler waits for two stable output/lid samples, matches only a unique supported
profile, and applies chosen automatic state through the independent guardian with checked Keep.
Geometry-only user edits do not retrigger policy. New-output extension preserves existing positions;
mirror requires a common supported mode. A lid close disables eDP/LVDS/DSI only if an active
external output remains; opening restores supported prior internal state without rewriting external
placement. Unavailable/incorrectly typed UPower state means no inferred lid transition. Resume
signals are accepted only from the current logind owner. Unknown docks, removed modes, competing
interactive transactions and interrupted journals are reobserved before retrying. Physical cable,
dock and driver certification remains pending; private fixtures simulate topology and lid/resume.

The service owns each `_XSETTINGS_Sn` with a real server timestamp and MANAGER announcement.
It translates supported Net/Xft/Gtk/Gdk Xfconf booleans, integers and strings, publishes bounded
standard XSETTINGS packets (including the reusable color encoder), and preserves per-entry serials
on unchanged values. A no-op does not replace settings/resources. Live channel refresh and owner
reconnection propagate changes. Per-screen DPI uses supported RandR dimensions with a 96 DPI
fallback; configured DPI is serialized in 1024ths. The existing exact per-output scale controller
remains authoritative; no fractional layout is rounded into a compatibility window scale.
Resource publication merges known Xft/Xcursor keys while retaining unrelated application resources.
Removal clears obsolete owned keys. SDK property limits bound packets/resources to 16 KiB;
oversized or malformed content fails explicitly. Selection loss permanently stops that publisher;
a new process must acquire the released selection. Multi-screen private clients verify independent
selection ownership, typed decoding, no-op serials and owner replacement.


## Appearance and toolkit propagation

Appearance validates font descriptions with the installed SDK and checks selected cursor assets
or bounded inheritance before saving. Empty font/cursor fields release their previous owned
settings so desktop defaults can return. Missing font families use the font provider's fallback;
missing named cursor/widget/icon assets are explicit errors. Monospace selection is shared with
external clients; the installed native settings schema does not expose a separate monospace key.

**Themes and text rendering**, also available as `--appearance-themes`, discovers installed GTK 3
stylesheets and icon indexes through the SDK's XDG search paths. It offers theme/icon selection,
antialiasing, hinting, hint style and subpixel order. Defaults release only Hexface's application
origin. Reset releases selected overrides and resets their owned Xfconf keys; unselected external
preferences survive. Strict `<scale-config-stem>.appearance-extra.json` data uses private atomic
replacement and a file lease; stale editors and unknown schemas are refused. Native settings
consume saved values live. Sharing follows the existing Appearance checkbox, preserves the current
GTK compatibility window factor, and reports external publication failure separately from native
persistence. Unsupported multi-X-screen shared font/cursor publication is blocked before opening
Xfconf. A multi-property backend failure may have applied a prefix and is reported rather than
presented as atomic rollback. Native CSS/theme rendering remains subject to installed SDK support;
this does not certify all upstream stylesheets, external assets, font fallback or pixel parity.

The explicit native settings daemon translates supported Xfwm button layouts to GTK decoration
layouts, including side-sensitive icon/menu order. Unsupported native-only buttons are omitted;
invalid separators/duplicates are rejected. Xfwm source changes are one-way and only changed
observations are published, so external GTK/GSettings edits do not echo back into the WM channel.
This does not change the native WM's separate decoration contract.

For installed GSettings schemas, a Rust adapter synchronizes the downloaded helper's supported
scalar mappings through the system `/usr/bin/gsettings` configuration endpoint. Xfconf wins startup
and simultaneous conflicts. Later external edits can flow back to Xfconf, while acknowledgements
and equal values suppress echo writes. Reset uses backend defaults, locked/missing/incompatible
keys are diagnosed/skipped independently, and unrelated schemas/keys are preserved. The adapter
uses bounded argument arrays, private output files, deadlines and reaped child processes; no shell,
GTK/GObject binding, bundled GSettings implementation or legacy UI helper is added. If the endpoint
is absent, native X11 decoration/XSETTINGS propagation still operates and the optional integration
is reported unavailable. This X11 port does not implement the upstream Wayland GTK module service.
Explicit native font/cursor profile intent keeps its existing precedence over compatibility inputs.

## Native repeat and NumLock

The explicit native settings daemon now applies the `keyboards` channel's `/Default/KeyRepeat`,
`/Default/KeyRepeat/Delay` (milliseconds) and `/Default/KeyRepeat/Rate` (Hz) through checked core XKB
controls. The existing Configuration Editor edits these typed properties. Defaults are enabled,
500 ms and 20 Hz; invalid types, zero rate and out-of-range controls are refused. Only the repeat
mask/delay/interval change; unrelated keyboard controls and per-key maps are preserved. Readback
verifies server acceptance. Unsupported XKB or ambiguous/missing NumLock modifiers are explicit
capability failures rather than guessed keycodes.

`/Default/RestoreNumlock` controls startup restoration of a present `/Default/Numlock` value.
The modifier mask is derived from fresh symbol/modifier maps. A fresh observation under a bounded
server grab skips restoration if NumLock changed during startup. It restores once, never on each
preference refresh; observed user toggles persist through Xfconf when writable. Owner reconnection
keeps that one-time restoration state. No saved property means no initial lock write, and disabling
restoration leaves the server lock untouched. The SDK supplies authentication/setup; application
`native_wire.rs` supplies shared bounded framing for keyboard setters and RandR without changing
installed sources. Wire failure closes the connection to release server grabs. Native input policy is described below. Default login
selection still retains `xfsettingsd` until an explicit complete handoff is chosen.


## Native keyboard layouts and command shortcuts

D11 uses `keyboard-layout` preferences: `/Default/XkbDisable` defaults to true, preserving XKB
opt-out without invoking a map endpoint. Opted-in model/layout/variant strings and Group/Compose
options are checked against installed `evdev` rules, with at most four aligned groups. Unrelated
XKB options survive. Rust calls installed `/usr/bin/setxkbmap -print` and `/usr/bin/xkbcomp` with
literal argv, bounded output and deadlines; no shell or GTK binding is used. The requested map is
compiled before any map write, and each current master/slave keyboard map has a compiled rollback.
All keyboards receive the map so physical input cannot copy an obsolete slave map over its master.
Rules metadata is published after loading. Native observations detect preference, mapping and
keyboard-topology changes. Standard mapping notifications let the WM and command service refresh
only their owned passive grabs. Custom XKB rules outside the installed evdev catalog and automatic
execution of user `.Xmodmap` scripts are outside this contract.

Keyway's settings edit the same channel through `LayoutList`. It writes a new list between
`XkbDisable` true and false, so the service never applies half of a change. The Wayland session
starts Sway with that list in place of `/etc/default/keyboard` and sends later changes to it.
`/Keyway/PerWindow` (off by default) returns each window to the layout it was left with: the X11
shortcut worker follows `_NET_ACTIVE_WINDOW`, the Wayland one Sway's window focus events.

D12 reads the `xfce4-keyboard-shortcuts` channel's `/commands/custom/<accelerator>` values and
`/commands/custom/override`; defaults are used when custom overrides are disabled. Empty commands
are disabled. The SDK parses accelerator names, and fresh symbol/modifier maps resolve virtual
modifiers and lock variants. The first two core levels of the first two exposed groups are resolved;
higher levels are unavailable rather than guessed. Shifted punctuation adds its required modifier. Ambiguous roles and foreign grab conflicts are diagnosed. A conflict
refuses all lock variants of the command; exact grants preserve other clients' ownership. Config
removal, mapping replacement and shutdown retire only successful owned grants. A dedicated worker
keeps dispatch responsive during display transactions. Commands use quoted/backslash argv parsing,
with no implicit shell, variable expansion, pipelines or substitution; an explicitly configured
shell is an ordinary executable. Missing commands are diagnosed without disabling other bindings.
Launches are rate limited and a bounded child pool is reaped without killing launched applications.
Startup-notification animation/token parity and compositor-specific shortcut protocols remain separate.

## Native pointer and touchpad policy

D13 applies typed `pointers` profiles using the upstream device-name sanitizer; IDs stay ephemeral.
The SDK inventories devices, while application-owned bounded XI2 setters fill the installed SDK's
public setter gap. Ambiguous identities/name collisions, disabled devices, master devices and stale
identity observations are refused. Existing property type, element count and range are checked
before writing; readback confirms acceptance. A whitelist covers libinput handedness, natural scroll,
acceleration, tapping/drag/DWT, click/scroll/acceleration methods and selected Synaptics properties.
Unsupported driver properties are diagnosed rather than created. XI1 fallbacks preserve unselected
buttons and apply per-device acceleration/threshold feedback. Relative/absolute mode requests are
checked and read back. New preferences replace only acknowledged owned state; profile removal in
this service lifetime restores only values which still match its write. Independent external edits
survive. Captured baselines are not a persistent cross-login profile history.

Libinput uses its driver-managed disable-while-typing property. Legacy Synaptics uses a separate
Rust worker with XI2 raw non-modifier key activity and validated 0.1–60 second idle policy. It changes
only an enabled pad's `Synaptics Off` 0→1 and restores its acknowledged value on idle, policy disable
or parent EOF. It does not enable a pad that was already disabled. The parent-lifetime pipe permits
cleanup after the settings daemon is killed. A device-local versioned marker permits recovery if
that worker itself dies; the marker disappears with a removed device, avoiding ID-reuse recovery.
Recovery preserves externally changed values. The worker is activated only for present Synaptics
properties, claims an exclusive private policy bus name, and never runs retained `syndaemon`.
Private Xorg tests exercise simulated properties, actual feedback and raw-key timing; certification
on physical USB/Bluetooth/touchpad drivers remains pending. The Input Devices window remains an
inventory browser; typed configuration is available through Configuration Editor. This work does
not replace your live settings daemon or change the installed default session.


## Keyboard accessibility and default applications

D14 adds native Keyboard Accessibility settings (`--accessibility-settings`) and the `accessibility`
channel in the explicitly selected native daemon. Sticky keys, latch-to-lock, two-key disable, slow
keys, bounce keys, mouse keys and AccessX shortcuts use typed booleans/numbers and masked XKB writes.
Repeat, NumLock, layouts and unrelated options are preserved. Mouse speed/time values are converted
from milliseconds and pixels/sec with checked integer arithmetic. The optional `/AccessXTimeout`
value is seconds: zero disables expiry and positive values disable selected accessibility modes
following idle keyboard activity. The server keeps a valid positive stored interval while timeout
is disabled. Unchanged preferences do not continuously overwrite keyboard gestures or timeout state;
new keyboard topology or configuration triggers reapplication. Actual server state is available in
native diagnostics and the editor's Reload, and changes submit optional SDK desktop notifications.
Locks, invalid values, missing XKB/Xfconf and stale drafts disable publication or require Reload.
Xfconf offers no multi-property CAS; a write failure can have published a prefix and reports this.

D15 adds `--default-applications` and a dashboard entry for MIME/scheme defaults, plus browser, mail
and file-manager presets. The installed SDK still resolves and launches associations. The editor
reads fresh localized application metadata, rejects unavailable/hidden/malformed entries, validates
MIME aliases and observes user overrides before saving. Apply updates the recommended user
`mimeapps.list` and retires selected higher-priority desktop-specific defaults. Reset clears selected
user overrides in current and legacy user locations, leaving system files and unrelated types intact.
Comments and future groups survive. Private file leases, bounded regular-file reads, stale-editor
checks, atomic replacements and compare-before-restore recovery protect publication; cross-file
atomicity is not claimed. Terminal-helper configuration and retained exo helper compatibility are
outside this MIME association contract. The first explicit config/data directories supplied to the
model represent the user directories; normal production discovery uses HOME/XDG user locations.

## Keyboard and small-output settings access

D16 shares navigation between desktop settings and the standalone scale utility. Dialogs fit the
smaller of SDK workarea and exact physical-output/scale bounds, including a 640×480 output at 200%.
Oversized content remains scrollable. Tab/Shift+Tab traverse logical visible/sensitive controls in
source order, reveal clipped controls through nested viewports, and defer focus mutation outside
input dispatch. Enter/Space and choice arrow keys retain SDK behavior; Escape and a named Close
button provide keyboard exit. Accessible names and label relations come from visible captions and
field context without renaming mapped toolkit internals. Shared navigation starts after mapping;
dynamic fields are inspected periodically. Native new labels use SDK translation lookup with
readable fallback, and application names preserve localized Unicode metadata. This implements the
recorded settings flows; complete translations, every external module and assistive-technology or
physical-device certification remain separate work.

Development builds optimize dependencies at level 2 (including the installed Rust SDK and font
shaper). Application policy retains its ordinary development profile. This avoids excessive shaping
cost while rendering larger forms and does not modify installed SDK sources. The default installed
session and your running daemon are unchanged; explicit handoff still selects native settings policy.

## WM lifecycle, protocols, decorations and focus

W01–W04 extend the application-owned manager over the installed development SDK. The manager
claims root redirection and the selected screen's `WM_Sn` selection, verifies ownership with an
actual server timestamp and broadcasts `MANAGER`. Its selection converts `VERSION`, `TARGETS`
and `TIMESTAMP`; a second redirect/selection owner is refused. Selection loss relinquishes clients
and retains the new selection owner. Mapping order and stacking order are separate publications.
Withdrawal, destruction and external reparenting retire only owned frames/grabs; external parents
are preserved. Save sets protect surviving applications after a WM crash, and normal shutdown maps
and reparents survivors. Cleanup deletes root properties only while the supporting-window identity
still belongs to this manager. It does not provide an automatic `--replace` command.

`tools/hexface_wm_protocols.py` generates and checks
`reports/hexface-wm-protocol-inventory.json` against the downloaded Xfwm supported list and native
atom declarations. It records 77 upstream atoms and the additional native extensions. Opaque-region optimization and GTK-specific protocols remain unadvertised. W17 adds native ping
and synchronized resize, with SYNC advertisement conditional on extension negotiation. W14–W15 add the optional native compositor and its opacity/bypass hints. Native state changes reject unknown atoms, invalid actions/source indications and
duplicate toggles; above/below are exclusive. Allowed actions reflect native client capabilities,
owned hidden/focused/sticky state stays coherent, and normal size hints remain authoritative.
Restacking supports all five core stack modes and republishes actual frame order. Pointer and
keyboard moveresize share legal geometry and cancellation. Explicit gravity covers all ten ICCCM
anchors; W17 adds synchronized resize while full upstream protocol parity remains separate work. References are the
[freedesktop EWMH specification](https://specifications.freedesktop.org/wm/latest/ar01s03.html) and
[X Consortium ICCCM](https://xorg.freedesktop.org/archive/X11R7.6/doc/xorg-docs/specs/ICCCM/icccm.html).

The typed `xfwm4` channel supplies `/general/theme`, `button_layout`, `title_alignment`, `title_font`,
`double_click_action`, `middle_click_action`, double-click time/distance, borderless/titleless
maximize, click/sloppy focus, focus-new/delay, raise-on-click/focus/delay and focus-stealing prevention.
Invalid models keep the previous valid policy. Backend reconnection reloads persisted preferences.
The fallback layout (`|HMC`) and maximized borders preserve the installed native frame when no
legacy policy is supplied. `OTSHMC` controls select menu, stick, shade, hide, maximize and close;
letters are unique, with one `|` separating the left and right groups. Rendering, hit testing and
layout-picker anchoring share exact-scale geometry. Buttons activate on release within the same
control, including cancellation outside, and paint pressed/hover assets or native feedback.
Double-click actions commit only when the second click does not become a drag; middle-click actions
are independently configured. Actions include maximize/both axes, minimize, shade, stick, close,
lower, menu, move, resize and none. The native menu supports pointer selection and Up/Down/Enter/Space/Escape.

Themes are discovered in user and XDG theme roots under `NAME/xfwm4`. Bounded PNG/XPM parts use the
installed Rust image decoders; native parts fill omissions. Active/inactive title and border parts,
toggled controls, pressed/prelight controls and literal RGB text colors are supported. New assets
reload within two seconds; invalid or oversized replacements retain the previously decoded theme.
Titles use SDK Unicode shaping, alignment and clipped truncation between control groups. Complete
Xfwm theme metric/symbolic-palette compatibility, composited shadows/opacity and exhaustive themes
remain outside this scoped decoration implementation.

ICCCM input hints and `WM_TAKE_FOCUS` cover all four input models. TAKE_FOCUS receives a genuine
nonzero server/event timestamp, including initial/internal activation. Click acquisition uses an
application-owned synchronous button-grab adapter because the installed SDK lacks that setter;
server replay preserves actual client press/release delivery. Only successful owned grants retire;
conflicts are diagnosed and a disappeared window cannot poison other clients' click observation.
A failed observer releases its grabs and reconnects on a bounded retry. Focus and raise delays are
independent and cancel on leave or explicit clicks. Stale, absent and future application timestamps
are rejected when prevention is enabled; pager requests remain explicit overrides. User-time helper
windows are read with typed properties. Permission uses the request/user time; actual client-message
activation uses fresh server time so an older helper cannot publish a false active window. Delayed
events cannot regress the WM focus timestamp. Rejected requests demand attention; accepted activation
clears it. Direct/nested and matching leader-group modal clients redirect parent activation, with
cycle fencing. These are X11 policy flows; physical multi-seat and exhaustive application/hardware
certification remain separate.

## Transient layers and interactive geometry

W05–W07 add a validated native relationship graph from `WM_TRANSIENT_FOR`, the `WM_HINTS`
window group and fallback `WM_CLIENT_LEADER`. Nested dialogs stay above their ancestors and
inherit workspace and hidden state. New relationships center dialogs unless the client supplies
an explicit position. Modal dialogs redirect activation within their valid parent/group; cycles
detach deterministically, missing parents create no phantom clients, and destroyed parents leave
surviving applications managed. Late hint changes rebuild placement, focus and stack policy.
Raise/lower moves the family while preserving ancestor order. Desktop, below, normal, above and
dock layers remain ordered; an active fullscreen family rises above docks and returns to its
ordinary layer when another application activates. The published stack matches native frames.

Alt+F7 starts keyboard movement and Alt+F8 starts keyboard resizing. The native window menu and
EWMH keyboard directions use the same controller. Arrows move by logical steps, Shift selects
fine movement and Control selects faster movement. Resize steps respect physical client increments.
Enter/Space commits and Escape restores the interaction snapshot. The `/general/easy_click`
preference accepts `Alt` (default), `Super`, `Control` or `None`; modifier+primary-button moves,
and modifier+secondary-button resizes from the selected corner, including inside client content.
Ordinary clicks still reach applications. Modifier roles derive from the current native mapping.

Core configure and EWMH geometry requests honor explicit gravities 1–10 and legal minimum,
maximum, base, increment and aspect constraints using the installed SDK solver. When legacy hints
omit gravity, native content-origin positioning remains the compatibility default. Impossible or
unrepresentable requests preserve existing geometry. Configure notifications report actual client
coordinates and size. Pointer and keyboard channels have one SDK lease; release, cancellation,
changed size hints, refused foreign grabs and destroyed targets retire only owned interactions.
Density-aware keyboard steps retain physical client increments at fractional and double scale.
Synchronized resize acknowledgements, physical monitor/driver certification and exhaustive upstream
application compatibility remain separate work.

## Placement, fullscreen monitors and workspace topology

W08 adds typed `/general/placement_mode` (`center`, `mouse` or native `smart`) and
`placement_ratio` (0–100). Center/mouse placement applies below the configured area ratio;
other windows use smart overlap minimization. Ratio 100 always selects center/mouse; ratio 0
selects smart placement. The explicit smart mode always minimizes overlap. Workarea edges and
visible client edges supply deterministic candidates; excessive inventories sample at most 128
candidates per axis while scoring every visible obstacle. Automatic placement chooses the pointer's
output and respects its panel reservations. Explicit `USPosition`/`PPosition`, adopted windows and
dialog relationships retain their own positioning rules. When both legacy placement preferences
are absent, existing native positioning remains the compatibility default. Keep-visible handling
retains oversized legal client dimensions and keeps the top-left frame grip reachable.

W09 handles nested one-axis/both-axis maximize, fullscreen, minimize and restoration while retaining
the floating baseline. Maximization uses workareas; fullscreen uses monitor bounds. Native
`_NET_WM_FULLSCREEN_MONITORS` requests use actual Xinerama indices through the installed SDK,
including a union across staggered monitors. Invalid indices reset to one monitor, matching the
SDK current-monitor convention. Removed/reidentified outputs retire stale monitor constraints;
remaining bounds reflow. Fullscreen exit restores the floating output before reinstating the prior
maximize/snap intent. These geometry/state paths do not require a compositor.

W10 adds **Workspace position**, **New name**, **Insert before** and **Delete workspace** to workspace
preferences. Positions shown in the editor start at one; the Rust/D-Bus API uses zero-based indices.
Apply or reload unsaved count/name edits before inserting or deleting. The final workspace cannot
be deleted, and counts remain bounded at 64. Indexed operations shift names, client desktops and
logical selection together; sticky clients keep their all-workspaces sentinel. Ordinary count
reduction still retains inactive name history. Saved count is loaded before adopting surviving
clients after a WM restart. Pending topology intent and a serial-qualified native receipt recover
interruptions before or after acknowledgement without moving clients twice.

`WorkspaceClient::insert`, `delete` and `navigate` share the revision/owner-checked service with
legacy count/name mirrors. Navigation follows `_NET_DESKTOP_LAYOUT` orientation/corner and skips
unused grid cells. `/general/wrap_layout` and `wrap_cycle` independently select grid and sequential
wrapping (both default true). Ctrl+Alt+arrows navigate the current layout using the actual modifier
mapping, including lock variants; conflicting foreign key grants remain owned by their clients.
Full upstream application heuristics and physical monitor/driver certification remain separate.

## Window cycling, attention and configurable WM shortcuts

W11 supplies a native switcher. In the native fallback bindings, **Alt+Tab** cycles windows,
**Alt+Shift+Tab** reverses, **Super+Tab** cycles applications and **Alt+grave** cycles within the
active application. Configured provider bindings override those defaults. Release the shortcut
modifiers or press Enter to commit; Escape cancels. Arrow keys and pointer rows select candidates.
The list scrolls to keep selection visible and excludes its own override windows from client lists.
Focus, workspaces and minimized state remain unchanged during preview. Optional preview raising
is rolled back on cancel; committing activates the current valid modal target. Destroyed highlights
are removed, empty inventories close, and map/configuration changes release the popup's owned grabs.

The `xfwm4` preferences `cycle_hidden`, `cycle_workspaces`, `cycle_minimum`, `cycle_apps_only`,
`cycle_minimized`, `cycle_raise`, `cycle_draw_frame` and `cycle_preview` control selection and previews.
The native `cycle_order` extension accepts `mru`, `stacking` or `creation`. Minimized clients can
remain in their configured order or follow visible clients. Modal dialogs remain eligible when
skip-taskbar/pager hints would exclude their parent. Valid application leaders, parent ancestry and
WM_CLASS supply grouping. Frame outlines work without a compositor. Bounded actual-visual readback
previews are shown only when safely available; hidden, obscured or excessive images show an explicit
unavailable caption. This does not claim offscreen/composited thumbnail support.

W12 shares one action policy between menus, controls, shortcuts and client requests. Motif function
restrictions, fixed sizes, fullscreen and unshadable types determine enabled operations and
`_NET_WM_ALLOWED_ACTIONS`. Menus expose restore/maximize, move, resize, minimize, shade, stick, lower,
close, above/below, fullscreen, raise and movement to any current workspace. Disabled rows have no
side effects; keyboard navigation skips them. Scrolling keeps the full menu reachable on small or
high-DPI outputs. Popup creation/refusal/dismissal/destruction releases only its own SDK input lease.

ICCCM urgency and EWMH demands-attention draw a visible title indicator without stealing focus.
Activation acknowledges attention while preserving client-owned WM_HINTS, including unrelated fields.
The same unchanged urgency hint does not immediately re-alert after activation; clearing/reasserting
it starts a new request. Explicit EWMH attention remains independent. Becoming undecorated or
fullscreen clears an unsupported shaded presentation. The native indicator is static; upstream
blinking/theme animation policy remains separate.

W13 reads `xfce4-keyboard-shortcuts` entries under `/xfwm4/default/` or `/xfwm4/custom/`.
`/xfwm4/custom/override` selects the provider; empty action strings disable entries. For example,
`/xfwm4/custom/<Alt>F4 = close_window_key` binds a typed WM action. Invalid action names, types,
release accelerators or duplicate normalized accelerators retain the last valid configuration.
Recognized families include cycling, close/hide/shade/stick/maximize axes, fullscreen/layers,
raise/lower, move/resize, directional/corner tiles, fill, monitor moves, workspace movement and
indexed selection, topology edits, show-desktop and popup menus. These values are never shell commands.
The application-command namespace `/commands/` remains independently owned.

Shared native resolution derives semantic Alt/Control/Super/Meta/Hyper roles from current keymaps,
including shifted symbols and lock variants. Physical ModN bindings remain explicit. Ambiguous
roles disable their bindings, and a foreign conflict rolls back the entire accelerator variant group.
Rebinding an action retains an existing exact tuple; periodic reconciliation retries released conflicts.
Shutdown removes only successful owned grants. Bare cancel/direction controls are used inside leased
interactions and do not steal ordinary application arrow/Escape input. The legacy snap-grant status
property remains; `_HEXFACE_WM_SHORTCUTS` adds a reconciliation epoch for current-map diagnostics.
`_HEXFACE_WM_SWITCHER` and `_HEXFACE_WM_MENU` expose versioned native selection/viewport state.
Physical multi-seat and exhaustive upstream application/compositor behavior remain separate.

## Native desktop compositor and effects

W14–W15 supply an application-owned Rust compositor over the installed development SDK.
Set `xfwm4 /general/use_compositing` to true to enable it; false disables it and an absent setting
preserves the previous desktop behavior. Hexface refuses a foreign `_NET_WM_CM_Sn` owner. Selection
replacement or native context failure retires its own resources without replacing that owner.
The SDK package is unchanged; the bounded application adapter supplies desktop Composite, Damage,
Render and XFixes operations that the installed public API does not expose as a complete compositor.

The compositor tracks actual root stacking, managed frame/content and override windows, bounding
shapes, ARGB visuals, live opacity and native damage. It composes into offscreen pixmaps and gives
the overlay an empty input shape. Closing, unmapping, resizing or replacing clients retires their
named pixmaps/pictures/damage. Window inventories are bounded at 1024, shapes at 4096 rectangles,
and root scenes at 16384 pixels per edge / 32 Mi pixels. Redirection changes rely on the normal X11
Expose/redraw contract. Damage is coalesced into full-scene repaint rather than an opaque-region
occlusion optimization. Existing wallpaper pixmap properties are read without taking their ownership.

Validated percentage settings are `frame_opacity`, `inactive_opacity`, `move_opacity`,
`resize_opacity`, `popup_opacity` and `shadow_opacity`. `show_frame_shadow`, `show_dock_shadow`,
`show_popup_shadow` and the four `shadow_delta_*` values select layered soft shadows, scaled with
their current output. Client `_NET_WM_WINDOW_OPACITY` multiplies selected opacity; the
`_NET_WM_WINDOW_OPACITY_LOCKED` hint protects that client from automatic opacity changes.
Frame opacity applies to decorations independently of client content. The WM supplies the actual
move/resize owner, so cancelling an interaction restores its ordinary opacity.

`zoom_desktop` enables the configured `easy_click` modifier plus mouse wheel (Alt by default).
`zoom_pointer` follows the pointer; the native `zoom_percent` extension accepts 100–800.
Zoom uses physical scene coordinates and leaves the native cursor at physical size. Only exact
owned modifier/lock tuples are grabbed, and a foreign conflict rolls back the group. Setting zoom
to 100 restores the untransformed scene. `unredirect_overlays` permits direct ordinary X11 output
for a fully opaque, unshaped, root-covering fullscreen/bypass client. A popup, opacity change or zoom
restores composition. `_NET_WM_BYPASS_COMPOSITOR=2` prevents direct bypass.

`vblank_mode=auto` selects Present when available; `xpresent` uses real server Complete/Idle events
and waits for Idle before buffer reuse. `off` copies completed offscreen frames without a vblank
claim. Missing Present and requested `glx` fall back to copy mode explicitly. A Present Idle timeout
retires the context and retries in copy mode; no pending buffer is overwritten. This does not claim
physical GPU/monitor timing, a GLX backend or unified output ICC transforms. Shadows use a native
layered kernel rather than claiming an exact upstream Gaussian match.

`_HEXFACE_COMPOSITOR` is a version 1 CARDINAL vector: state (1 composed/2 direct), owner window,
overlay window, scene-window count, frame count, damage count, presentation mode (0 copy/1 Present),
direct flag, owned resource count, zoom percentage, fallback flags and observed Present completions.
Fallback bits are 1 for requested GLX, 2 for unavailable requested Present, 4 for a refused zoom grab,
and 8 after a Present deadline. The property is retired only if its owner marker still matches.
Counters alone are published at most twice a second; a changed state is published at once.
The corresponding compositor selection remains the authoritative ownership observation.

## Magnetic frame edges

N08 adds typed `/general/snap_width`, `snap_to_border`, `snap_to_windows` and `snap_resist` independently
of nine-layout tiling. Width defaults to ten logical pixels and zero disables magnetism. Exact
output scale converts it once to physical edges. Closest-axis corrections use current output edges,
actual reserving panels and fresh visible same-layer neighbors; non-reserving docks and desktop
windows are excluded. Moving frames attract opposing edges with projected overlap. Resistance holds
only after crossing in the travel direction and releases beyond the configured distance. Resizing
attracts only active edges, preserving opposite anchors after size-hint constraints. Removed peers
leave no cached target. Explicit tiled candidates keep their placement, and detached snap/maximize
movement preserves magnetic floating geometry after release. Native regression fixtures cover live
options, invalid updates, resistance/breakout, destroyed neighbors, 125%/200% resize and detached
release; physical pointer-acceleration and every monitor arrangement remain separate certification.


## Window checkpoints and response protocols

W16 saves native window state to a private, atomic versioned JSON checkpoint. The default file
is derived from `--config` and the selected display/screen; `--wm-session PATH` selects an
explicit file. `hextk-desktop-session --wm-save-session --display DISPLAY` requests an acknowledged
checkpoint from the current WM. The session coordinator also requests one on its installed SDK
QueryEndSession callback, and orderly WM shutdown saves current state. A malformed/future file
is preserved on automatic shutdown; an explicit save can replace it.

Records match unique SM client IDs, classes/instances and roles; clients without an SM identity
require literal `WM_COMMAND` arguments. Ambiguous duplicates are skipped and records are consumed
once. Already mapped windows adopted by a replacement WM retain their live state. New windows
can supply late identity properties for three seconds, until user interaction takes authority.
Workspace/sticky state, selected desktop, floating geometry, snap/fullscreen history, maximize axes,
minimize, shade and layers restore only through current capabilities, hints, density and workareas.
Removed outputs choose a reachable current output while preserving logical size. Saved arguments
are identity data: this feature does not launch applications or implement an XSMP session manager.

`_HEXFACE_WM_SESSION` messages carry version, operation (0 query/1 save), nonce and optional requestor
window. `_HEXFACE_WM_SESSION_RECEIPT` returns version, nonce, status, record count and WM identity.
The CLI waits on its own requestor window, avoiding stale root receipts. Query is read-only and
provides a live startup acknowledgement.

W17 sends `_NET_WM_PING` when closing a supporting client. Only an exact current root echo completes
its pending request. A timeout opens a native, density-aware dialog with Wait selected by default;
Force Close requires an explicit choice. Late replies and client teardown release the prompt and
input lease. Force checks the WM/client generation marker atomically under a short server grab
before disconnecting that native application's connection; no PID or shell command is trusted.

Typed `xfwm4 /general/ping_timeout` accepts 100–60000 milliseconds (default 5000),
`sync_timeout` accepts 50–10000 (default 1000), and `use_sync` is boolean (default true).
SYNC hints are advertised only after extension negotiation. Supporting interactive resizes send
real `_NET_WM_SYNC_REQUEST` targets, allow one outstanding configure and coalesce later intent.
Extended counters require even completion. Counter loss, deadline, overflow or disabling sync
flushes current geometry through ordinary configure handling; it does not alone label a client
hung. Escape cancels the interaction and ignores old acknowledgements. Persistent server token/
serial observations and per-client generations fence WM replacement and reused resources.
The bounded adapter polls client-owned counters; it creates no XSync alarms or application counters.
`_HEXFACE_WM_PROTOCOL_STATUS` and `_HEXFACE_WM_HUNG_DIALOG` expose versioned diagnostic state.

## Current-density resources and assets

H04–H05 bind application resources to owner, native window/parent, physical bounds, exact scale
and generation. Panel/desktop/notification rebinding retires caches and requests a current redraw.
Foreign XEmbed clients are rescued before socket retirement and retained-root detachment, then
re-embedded at current density after plugin rebuilding.
Async marker publication requires a current ticket after placement and cursor refresh; cancellation
or output retirement revokes it. The unchanged installed SDK owns backing epochs, per-paint upload
authority, canceled-frame damage, image guards, themed icons/cursors and native drag icons.
The pinned installed-source audit is `reports/hexface-density-resources-audit.json`; the root
workspace toolkit is not substituted into the application build.

Notifier variants select enough physical detail in both axes, outward-round fractional densities,
retain logical allocation and reselect on scale-only changes. Aspect fitting and alpha overlays
reuse installed image primitives. Notification SVGs rasterize at current density; bitmap sources
retain their original pixels/profile, and failed refreshes retain the last good image. Stationary
panel drags refresh targets, cursor authority and two-logical-pixel markers after policy changes.
WM drawing is synchronous; compositor resources and Present Idle retirement use W14–W15 ownership.
No additional Vulkan submission backend is introduced by these application changes.


## Popup, dialog and component density coverage

H06–H08 use the installed SDK's exact output metadata and coordinate services. Shared desktop
forms now follow current usable output rectangles while open. The application reconstructs physical
workareas from monitor snapshots, includes native decoration insets, and keeps the dialog's logical
size intent when a small/high-density output requires a smaller viewport. Returning to a larger
workarea restores that intent. User movement within an output remains authoritative; fitting uses
root coordinates independently of client backing scale. Native queries recheck the current window,
output and scale before applying a result, and the SDK owns ordinary dialog scale transitions.
Maximized/fullscreen dialogs retain WM geometry authority. Bounded asynchronous fitting jobs
leave the keyboard/navigation timer available while native queries complete.
Keyboard traversal reveals focused controls through nested scroll views; SDK popup/caret/native
input services retain their own anchors and input leases.

Notifications now stack inside the actual per-output workarea, including arbitrary panel edges,
rather than estimating a top-panel height. Each logical row starts from the original units and is
converted once. Overflow and removed/unusable targets hide the bubble and retire application resource
tickets. Notification replacement preserves the independent image and lifetime rules from H04–H05.

The scaling settings form displays a live compatibility explanation. The controller's
`--bridge-status` gives the same read-only report, and `--bridge-status-json` returns structured
capabilities. These reports describe available publication; they do not write configuration, claim
an XSETTINGS selection or imply that an external application consumed it. Native Hexface windows
use exact per-output scales. External GTK/X11 clients receive the supported global font/cursor
choices; global window scaling requires identical explicit integer preferences on every active
output and one X screen. Mixed/fractional layouts retain the external global factor while sharing
supported appearance. Disabled/unmanaged/no-output/multiscreen/out-of-range plans select no new factor.
The XSETTINGS publisher is the explicitly selected native daemon or retained xfsettingsd. Positive
integer window-scale values are checked before serialization; wrong types cannot silently become
integer factors. Logical font DPI is not multiplied by the window factor; physical cursor size is.

The pinned installed-source audit and coverage grid are in `reports/hexface-hidpi-ui-audit.json`.
The native role grid covers fifteen standalone dialogs at 100/125/150/175/200% and back to 100%,
including profile management, application search, settings, appearance, devices, workspaces and session
confirmation. It checks real pixels, frame reachability, exact scale, policy owner and size return.
Separate native cases cover panels and all five managed bundled plugin families, desktop surfaces,
notification usable bounds, WM frames, pointer hits/retained input after movement and output removal,
and a foreign XSETTINGS owner's unchanged settings/serial after capability queries. Installed-SDK
fixtures separately exercise nested/scrolled menus, tooltips/popovers, IM caret anchors and native
input/cursor/drag transformations. Test counts provide verification and do not increase implementation
percentages. Physical multi-seat/monitor/GPU certification and external per-output fractional rendering
are outside these recorded native contracts.

## Native color policy and profile assignments (C01–C03)

Hexface's session starts or follows one color-policy owner per X screen. The WM,
compositor, panel, desktop, notification service and standalone desktop forms subscribe
to its immutable versioned snapshots; the companion scaling utility also subscribes.
This is application policy over the unchanged installed `libhextk-dev 0.5.0-1`.

The desktop executable accepts these commands (with `--config PATH` and `--display DISPLAY`):

```text
--color-validate FILE                 Inspect supported capabilities without importing
--color-import FILE                   Copy a validated profile into the private store
--color-policy [--duration SECONDS]    Explicitly own policy; reject a competing owner
--color-status                        Read saved intent and the currently active snapshot
--color-assign OUTPUT PROFILE_ID      Add a candidate; select it if there is no default
--color-default OUTPUT PROFILE_ID     Add/select a default candidate
--color-remove OUTPUT PROFILE_ID      Remove a candidate; select first remaining default
--color-enable OUTPUT true|false      Retain assignments while disabling/enabling the output
--color-reset OUTPUT                  Clear assignments and enable the output
```

For example, import `monitor.icc`, use the returned numeric profile ID with
`--color-assign DUMMY0 ID`, and inspect activation with `--color-status`. Edits save
intent; the elected owner reconciles it every 250 ms. The save response is not an
activation receipt. Run a session or explicit owner for publication. Conflicting
configuration assignment commands fail without changing the saved catalog.

A configuration `display-scales.json` gets adjacent `display-scales.color.json`
and `display-scales.color-profiles/profile-ID.icc` files. Files use 0600 and new
asset directories use 0700. Imports are private copies, deduplicated by exact bytes;
changing/deleting the original does not change the copy. Strict bounded catalogs,
serialized atomic edits and monotonic IDs preserve candidates/defaults across restarts.
Missing, corrupt, size-changed or unsupported imported assets produce an explicit
unavailable state. A malformed catalog retains the owner's last valid intent with a
diagnostic while current assets/topology are still checked; malformed files are never
silently overwritten by editing commands.

Validated full EDID bytes identify a device across a connector rename only when
unique in both saved devices and active outputs. Duplicate/missing EDIDs require the
exact connector and same EDID value/absence. A different EDID does not inherit an old
assignment. Ambiguous renamed matches report ambiguity until an explicit assignment
selects the current connector. Outputs without assignments report `unassigned`.

The installed SDK admits bounded ICC v2/v4 RGB display matrix/TRC profiles with D50
XYZ PCS, at most 16 MiB, 256 tags and 4096 curve samples. Hexface explicitly requests
media-relative colorimetry; other requested intents, LUT pipelines, HDR pipeline tags,
unsupported classes/spaces and malformed data fail before activation. Header preferred
intent is metadata, not permission to perform an unsupported transform. CPU inverse
work admission remains the installed SDK's responsibility. Calibration tags are validated separately; calibration stays externally owned unless a device explicitly selects native ownership. Catalogs are at most 64 KiB, 128 profiles and
64 saved devices; selected snapshots cover at most 32 outputs and 32 MiB of assets.
Over-budget outputs report unavailable instead of retaining a stale active profile.

Native publication uses `_HEXFACE_COLOR_POLICY_Sn` selection ownership and one atomic
root pointer `_HEXFACE_COLOR_POLICY` containing version, owner, immutable snapshot and
64-bit revision. ICC payloads transfer in bounded 16 KiB chunks. Readers check owner
and pointer before accepting the complete snapshot, reuse unchanged parsed profiles,
and clear stale state on failure/owner loss. Old snapshots are bounded to two windows.
Competing writers cannot acquire ownership; replacement cleanup preserves a foreign
owner's pointer. A root serial keeps revisions increasing across owner restarts.
`_HEXFACE_COLOR_OBSERVER` on subscriber-owned hidden windows records accepted revisions
for diagnostics. Read-only status does not acquire policy ownership.

C01–C03 provide shared policy, admission and durable assignment. C04–C06 add final
presentation, explicit calibration ownership and coherent output transitions as described
below. C07 supplies the native editor and C08 the opt-in external metadata bridge.
C09 adds final-cache retirement and numerical acceptance as described below. Native policy does not use
colord; external metadata remains disabled until explicitly enabled.

## Final color presentation, calibration and transitions (C04–C06)

```text
--color-renderer cpu|auto|gpu          Select final ICC execution (default cpu)
--color-calibration OUTPUT external   Retain external calibration ownership (default)
--color-calibration OUTPUT native     Explicitly own the selected profile's supported vcgt
```

`--color-status` now reports the final-stage receipt as well as saved/active policy. A
receipt identifies its compositor owner, exact policy token, requested backend and actual
CPU/Vulkan execution. Missing/foreign compositors, superseded receipts and deferred frames
are explicit. Current wire/catalog version three includes backend, calibration, full monitor
identity and external publication intent/status. Saved versions one and two migrate without
enabling external metadata; version two retains its renderer/calibration choices. Version
one defaults to CPU/external calibration. Restart Hexface components together when upgrading
older wire snapshots; incompatible snapshots are rejected rather than partially adopted.

The desktop has one final device encoding, in the Hexface compositor, after working-space
composition and zoom, before Copy/Present. Panels, desktop surfaces, native widgets,
notifications, popups, WM frames and clients remain working sRGB; the compositor never
writes encoded pixels into their source drawables. Each frame starts from fresh working
composition, so an encoded buffer cannot become the next frame's working input. Assigned
profiles force final composition even when optional effects are disabled. This does not
enable saved opacity/shadow/zoom effects or edit the effects preference. Direct scanout /
fullscreen unredirect is refused while an ICC final pass is required, using a synchronous
policy read; reset releases that restriction. A foreign compositor is never replaced and
its output is reported as unqualified for Hexface's final stage.

CPU and Vulkan use the installed SDK's media-relative RGB matrix/TRC math. `cpu` performs
exact per-pixel conversion of the quantized working frame; `auto` permits GPU execution
with an explicit CPU fallback, and `gpu` requires real GPU execution. Actual execution is
reported; a required GPU failure defers the frame. The current presentation bridge reads
and uploads bounded native pixmap tiles even for a GPU final pass; it does not promise
zero-copy scanout. Native pixel packing derives TrueColor masks, byte order, depth and
scanline layout from the installed SDK's validated server format. All desktop color work
runs on the compositor worker, independently of native UI event handling.

The desktop preserves XRender's encoded working-space premultiplied compositing semantics.
The final opaque scene is then encoded once. It does not reinterpret an already blended
8-bit image as unquantized linear samples. Producers needing direct linear-light vector
resolution use `FinalPass::scene`, which retains the SDK's quantized-layer / linear-sample
contract, exact-profile packing cache and required/preferred GPU policies. `WorkingFrame`
uses straight alpha and an explicit sRGB/Display-P3 source; `WorkingFrame::from_icc`
normalizes supported explicitly profiled images to working sRGB before composition.
Alpha and hidden RGB are independent of RGB conversion. Unassigned outputs use working
sRGB. Missing/ambiguous profiles use an explicit working-sRGB fallback warning. A malformed
policy, incompatible clone encoding or stale topology defers presentation rather than
claiming a qualified transform. Applications which independently device-encode pixels
must normalize them to working sRGB before participating; arbitrary external client
encoding cannot be inferred from X11 pixel bytes.

Physical output regions determine final encoding. A straddling window is composed once
and its pixels are encoded separately for each physical output; no dominant-output color
selection is used. Overlapping/cloned outputs must select the same profile, and identical
clone regions are not encoded twice. Full EDID/connector identity, output ID, bounds,
exact scale and policy token are checked before and after final work. Changed profiles,
scales, monitor identities, positions or hotplug invalidate unfinished output. Deferred
frames keep the preceding presented image until a coherent frame can replace it. The
existing Present Idle rule still prevents buffer reuse while scanout retains a frame.
The aggregate SDK CPU inverse-work limit is checked for the complete frame, including
Auto fallback, so tiling cannot evade it. Profile/pixel caches remain bounded.

Calibration is a separate hardware stage. The native owner admits monotonic one/three-
channel 8/16-bit `vcgt` tables with 2–4096 entries, and bounded RGB gamma/min/max formulas
with nonnegative normalized endpoints and positive gamma at most 16. Other encodings,
malformed tables and unsupported CRTC sizes are explicit errors. The format was checked
against the [Little CMS 2.16 VCGT reader](https://github.com/mm2/Little-CMS/blob/lcms2.16/src/cmstypes.c);
no CMM dependency or legacy implementation was added. Device TRCs are never loaded as
calibration ramps. Native intent with no calibration tag makes no gamma adjustment.

One `_HEXFACE_CALIBRATION_Sn` selection advertises native ramp ownership. Short bounded
server-grab transactions serialize selection checks, current-ramp comparisons, absolute
curve writes and readback. Native calibration replaces the ramp with its resampled curve;
it never multiplies or compounds an existing ramp. Cloned outputs sharing a CRTC must
agree about calibration intent and curve. A foreign calibration selection prevents writes.
A noncooperating loader's changed ramp is detected and retained, and native writes/selection
are relinquished; switch external then native to explicitly reclaim. Profile/default
changes update the absolute curve once. Reset, disable, external handoff and normal owner
release restore the prior ramp only while readback still matches the last native write.
Rejected readback attempts restore the baseline under the same server grab. Baseline
restoration is a normal live-lease guarantee; a killed process or lost server connection
cannot promise hardware rollback. Unsupported ramps are reported independently from ICC
pixel conversion. No external loader is launched or silently disabled.

Verification uses private Xorg/D-Bus roots, independent gamma protocol readback and an
explicitly selected software Vulkan ICD. It covers native CPU/GPU output, quantized alpha,
source-image normalization, output seams, stale DPI frames, profile changes, hotplug,
calibration/external handoff, disabled effects and direct-scanout fencing. Physical monitor
calibration accuracy and hardware-GPU scanout certification remain outside these fixtures.

## Native color settings and external targets (C07–C08)

Open **Color Profiles** from the settings dashboard or run `hextk-desktop-session
--color-settings --config PATH --display DISPLAY`. Installation includes the native
`xfce4-color-settings` alias and desktop entry. The editor uses installed HexTk native
controls, the shared accessible keyboard/scrolling/workarea adapter, and the same policy
configuration as the session. It shows connected outputs, imported copies, saved default/
candidates, supported profile capabilities, active state, calibration ownership, final
renderer execution, external publication status and native components acknowledging the
current policy. Arbitrary external application color awareness stays unknown.

Enter an ICC file path and choose **Import profile**. Import validates and copies it;
**Assign candidate** and **Make default** are explicit separate actions. **Remove assignment**
preserves the imported copy and deterministically selects the first remaining candidate.
**Delete imported profile** requires a second confirmation and refuses profiles still
assigned to any saved device. It removes only the private imported copy, including when an
original source file has already disappeared. Replaced/symlinked asset directories are
refused. Reset clears the output's assignments and returns calibration to external ownership.
Device enabled/calibration choices, renderer and publication intent save together through
**Apply device and publication**. Selected unavailable profiles expose their error and
cannot be assigned; removal/deletion remain available where valid.

All file/native work runs on one bounded worker. Background observations retain file paths
and device drafts, do not disable input, and do not change a draft's baseline. Catalog or
output identity/geometry/scale changes cause a stale-edit error before saving. Reload
explicitly adopts new state; failed operations preserve the draft for correction. Conflicting
configuration ownership makes the form read-only and recovers when that owner releases it.
A saved revision is separate from the policy owner's observation and from final rendering /
publication success. Capabilities show those separate receipts. No calibration measurement
tool or colord operation is pretended to be available.

Enable external publication with the form's checkbox, or explicitly:

```text
hextk-desktop-session --color-publication true --config PATH --display DISPLAY
hextk-desktop-session --color-status --config PATH --display DISPLAY
```

The elected session color owner reconciles that saved intent. Publication defaults to off.
The [ICC Profiles in X 0.4 specification](https://github.com/oyranos-cms/oyranos-cms.github.io/wiki/ICC-Profiles-in-X-Specification-0.4)
defines the property as the application's target color space. Hexface advertises generated
working sRGB, because the native compositor performs the device ICC encoding once. It does
not advertise the device profile to applications and then encode their pixels a second time.
The generated v4 matrix/TRC target uses installed SDK sRGB primaries, D50 PCS, the sRGB
parametric transfer curve, and localized description/copyright tags; it contains no calibration.

Root `_ICC_PROFILE` and indexed `_ICC_PROFILE_1`, `_ICC_PROFILE_2`, … contain literal ICC
bytes as CARDINAL/8. Root indices follow the installed SDK's Xinerama query, and
`_ICC_PROFILE_0` is never created. Missing/unqualified multi-monitor index information does
not produce guessed root mappings; per-output RandR `_ICC_PROFILE` is still available.
`_ICC_PROFILE_IN_X_VERSION` is STRING/8 containing ASCII `4`. Identical values suppress
writes. Unassigned/disabled outputs advertise the selected working sRGB fallback. Invalid
native assignments withdraw their owned target and remain explicitly rejected in native
status; present foreign invalid/unsupported properties are preserved and reported as such.

One `_HEXFACE_ICC_PUBLICATION_Sn` selection advertises writer ownership. Bounded server-grab
transactions check ownership, existing values and readback. Existing foreign ICC targets or
an incompatible version marker block publication; matching preexisting version markers
remain foreign and are not removed. A changed/deleted owned target causes relinquishment of
that target and withdrawal of other still-owned values. Disable then enable after external
handoff to retry. Hotplug removes only stale owned slots. Disabling or normal owner exit
removes only values still matching the last native write; replacements and foreign leases
survive cleanup. A process/server failure does not promise out-of-process property recovery.

`--color-status` reports publication plus bounded native observer records and the verified
final-stage receipt. An observer acknowledgement proves the revision it observed, not its
source-image handling. Publication alone never proves that an external application used an
ICC profile. An aware application normalizes its source to the published working target;
an unaware application may interpret wide-gamut bytes incorrectly. Both still pass through
one native device final stage. Foreign compositors stay unqualified, and application-side
independent device encodings must normalize before participating. C09 qualifies representative
desktop pixels and transform retirement, with its capture boundary recorded below.

Validation includes actual typed root/RandR metadata, Xinerama indices, readback/no-op,
foreign property/selection preservation, invalid assignment withdrawal, version migration,
managed/unmanaged pixel divergence, stale edits, directory replacement refusal, read-only
recovery and a complete keyboard import/failure/default/restart/remove/delete workflow on a
small double-density display. Fixtures use private displays, buses and temporary files.

## Color correctness and cache lifetime (C09)

The final pass now scopes its CPU color entries and installed SDK GPU profile packing to
the native policy token and requested backend. Changed output bounds, exact scale or exact
profile allocation also retire the retained entries. A profile revision, owner replacement,
owner absence, rejected snapshot, stale frame or compositor shutdown releases obsolete
transforms even when the next frame has no assigned profile. No-op observations retain the
current cache. RGB lookups include the source space; alpha is copied independently. Output
bindings are bounded to the native active-output limit and CPU RGB entries remain bounded
to 65,536. Renderer/device initialization can be reused; retired profile packing cannot.

`--color-status` exposes `presentation.cache` with generation, RGB-entry count, retained
CPU profile and packed-profile count. The final-stage receipt records relative-colorimetric
intent, actual execution and `capture_stage: compositor-output-before-scanout-gamma`.
The reproducibility contract is an absolute difference of at most three RGB8 codes per
channel against the fixed independent reference corpus, with exact alpha. The installed
SDK's CSS D50 conversion and the reference CMM's ICC D50 conversion differ slightly; the
worst observed difference is three codes near a zero channel in a gamma-2 target. This
defined tolerance does not admit a second device encoding or stale-profile output.

`tools/hexface_color_reference.py` generates the checked-in corpus using the installed
Little CMS 2.17 reference engine, solely as validation. It calls the system library through
Python ctypes; Hexface has no new dependency and does not link or invoke a CMM. Three
literal RGB matrix/TRC targets (linear, gamma 2, gamma 1), standard sRGB/Display-P3 sources,
all 256 neutral levels, a five-level RGB cube and asymmetric near-black/clipping samples
produce 2,280 reference transforms. The fixed data includes exact ICC bytes, SHA-256 hashes,
oracle version, source labels, intent and tolerance. `--check` reproduces it without updating
the fixture. Rust acceptance tests consume the fixed data without the external CMM.

CPU straight-alpha transforms cover all four alpha cases including hidden RGB. Required
software Vulkan and direct CPU final scenes independently meet the reference; a required
GPU result must report Vulkan. Private native fixtures read the actual composed output for
desktop, dock, normal window, dialog, notification, menu and tooltip strips, and confirm
source drawables remain working RGB. Live changes replace same-size profile bytes under
the same ID without a catalog edit, switch GPU/CPU, change DPI, remove an asset and release
the policy owner; final pixels and cache storage are observed across those transitions.
Existing seams/hotplug, alpha composition, calibration handoff, scanout fencing and native
component-observer scenarios remain part of the color regression scope.

A whole-scene case also launches the real panel, desktop, notifications, settings and WM,
waits for the widgets to settle, then freezes only those private fixture applications while
comparing every composed RGB pixel before/after one final linear encoding. This avoids
confusing asynchronous UI painting with final-pass color changes. Independent live observer
tests separately verify that running native components accept new policy revisions.

Readback observes digital compositor output before CRTC ramps and monitor response. It
does not measure optical calibration, qualify every hardware GPU/display, infer arbitrary
external source encoding, or promise recovery after abrupt process/server loss. Those
boundaries do not earn implementation credit from tests; implementation credit comes from
the cache lifecycle and observable presentation contract above.

## Session manager foundation (SM01–SM03)

`hextk-desktop-session --session-manager` is an explicit native manager bootstrap role,
separate from the existing `--session` desktop UI host and retained `--start-session`
starter. It admits configuration and selected Xfconf values, verifies the selected X11
display, then exclusively owns `org.xfce.SessionManager` on the selected session bus.
`--session-manager-status` reads the native owner's status without acquiring authority.
These commands use installed `libhextk-dev 0.5.0-1`; no installed SDK file is modified.

The shared `--config /path/scales.json` selects adjacent
`/path/scales.session-manager.json`. `--session-manager-config PATH` selects an explicit
manager JSON instead. Missing manager files select defaults without creating a directory
or writing settings. The strict version-four document contains `backend: "x11"`,
`settings_channel: "xfce4-session"`, resource limits, requested feature booleans, explicit `children` and a `startup` object. Version-one files migrate with no children; versions one and two migrate with startup disabled. Version-three files preserve startup/autostart intent; all older files migrate with agent management disabled.
The default limits are 1,024 clients, 64 KiB per admitted incoming request, 16 messages per
dispatch batch and a 25 ms poll interval. Configuration input is capped at 16 KiB, and
nonregular files/final symlinks, unsupported schemas/backends, unknown fields, wrong types
and excessive limits fail admission. Later milestones below add separately admitted XSMP, restore and system-action feature flags.
`autostart` and `agents` are supported when startup is enabled; both default to false.

Admission reads session/failsafe names, save-on-exit, chooser, compatibility, accessibility
startup and lock-before-sleep preferences through the typed Xfconf client. It records locks
without rewriting their values. Two selected-value observations reject a changing snapshot;
wrong types, inaccessible/missing authority and failed lock queries prevent acquisition.
SM04 now refreshes those observations and kiosk permissions before operation admission.
Native configuration and Xfconf admission complete before any session applications launch.
The Xfconf transport may request activation of its external settings server when necessary.

The bus name is neither replaceable nor queued. Another owner, ownership/bus loss or any
nonempty inherited `SESSION_MANAGER` prevents implicit takeover. Missing local ICE paths
are classified separately from possibly live/unverifiable addresses, but neither category
grants takeover. Inherited ICE authority is not probed; SM18 local listeners do not authorize takeover.
The owner checks its current unique connection identity before dispatch or publication and
retires on failure without reconnecting. Cleanup closes only its own connection; it does
not delete authority files, change inherited environment or release a successor's lease.

The public manager interface preserves the pinned 4.20.4 method/signature vocabulary.
`GetInfo`, `GetState` and `ListClients` return typed results with Hexface branding. The five
`Can…` methods currently return false. Correctly typed methods from later milestones return
`NotSupported`; malformed signatures, unknown paths/interfaces/methods and over-budget
requests have explicit errors. No-reply calls produce no reply. Introspection marks which
methods are implemented; `org.hexface.Session.Manager.GetStatus` returns bootstrap
configuration, owner, locks, state and implemented methods for diagnostics.

One typed core owns the five public state values and legal transitions. Repeating a state
is a no-op; shutdown cancellation emits `StateChanged` before `ShutdownCancelled`.
Coordinator-facing client announcements are bounded, ordered and deduplicated, and emit
`ClientRegistered` only after successful admission to the manager model. Future providers
must export the real client object before announcing it. SM15–SM17 now implement the shared
registry, authenticated D-Bus registration and typed client properties; ICE/XSMP transport and
save/end-session handshakes remain SM18–SM25. Owner loss or publication
failure prevents a candidate state from being committed.

By default the CLI stays in **Startup** with explicit bootstrap children only. Selecting
XSMP without a startup cohort publishes **Idle** after bootstrap; full startup still uses its barriers. Enabling
SM07/SM08 startup selects saved or failsafe clients, advances priority groups and publishes
**Idle** once the group barriers finish and the SM09 autostart inventory is available.
Ordinary autostart execution is separately opt-in; saving and power operations remain unavailable.
The public Rust coordinator hooks let future lifecycle providers publish completed work;
independent private-bus fixtures exercise all state values and signal ordering through
those hooks. They do not establish completed saving or client-protocol parity.
`--duration SECONDS` bounds a development invocation and releases its lease on exit.
The managed login starter defaults to retained `xfce4-session`; `--session-backend native` now explicitly selects the supervised native bootstrap. Installation of a new default session remains a later milestone.

Verification uses private Xvfb displays, private buses and independent settings endpoints.
It checks initial locked admission, denial/malformed/changed settings, owner exclusion,
replacement preservation, bus loss, stale/non-Unicode inherited authority, all frozen method
signatures, no-reply/oversized/unsupported calls, ordered events with concurrent readers,
and the real CLI's separate config/status/duration behavior. The detailed source-backed
milestones are in `milestones/hexface-session-milestones.html`; testing adds no implementation
credit.

## Live session policy, environment and lifetime (SM04–SM06)

The native manager keeps live, revisioned settings and kiosk observations. It reads
`/etc/xdg/xfce4/kiosk/kioskrc` and `xfce4-session.kioskrc` with module capability overrides,
the `xfce4-session` group and `General/Default` fallback. `Shutdown` and `SaveSession`
support exact `ALL`, `NONE`, comma-separated user names and `%group` membership. User
identity comes from OS/NSS endpoints and the process's actual Linux supplementary groups;
`USER` and `LOGNAME` are not permission authorities. No C kiosk implementation is linked.
The reference is pinned libxfce4util 4.20.1. Malformed, duplicate, redirected or inaccessible
policy files fail closed; legacy broad `ALL`-prefix quirks are deliberately excluded.

Selected Xfconf values and locks are re-observed, including a second lock observation.
Canonical `xfce4-session` locks take precedence over a custom selected channel. The native
`GetPolicy` diagnostic returns the current revision and availability. `Authorize(operation,
allow_save, revision)` re-reads policy and rejects an old revision or denied operation; it
returns a decision with `operation_implemented: false`, meaning no execution occurred in that
query. `admission_implemented` now identifies Checkpoint/Logout/Restart/Shutdown admission;
`os_action_completed` remains false. Action coordinators consume fresh admission. Public Checkpoint now uses that policy gate
and the coordinator described under SM23 below; Shutdown/Restart remain explicit later milestones. Save-on-exit is
effective only when requested, enabled and permitted; required lock-before-sleep intent is
carried separately. Permission recovery, preference/lock changes and unavailable observations
advance the revision. No frontend can change locked settings through this interface.

Session environment plans preserve literal argv and inherited agent state, supply the selected
DISPLAY, and identify the desktop as `Hexface:XFCE` on X11. Missing XDG home directories use
the standard HOME defaults; with an explicit config and no HOME, private config-relative
defaults are used. Planning does not create those directories or mutate the caller's process
environment. Activation values are an explicit bounded allowlist, excluding agent credentials.
After acquiring authority, the manager updates its selected bus activation environment and,
when a user service manager is already running, its current unique-owner endpoint. Missing
user managers are reported; denied updates fail startup. Borrowed buses/agents are never killed.
An absent bus uses the standard `dbus-run-session` endpoint with exact re-exec arguments; that
helper owns and releases the new bus. Existing inherited manager authority still blocks nesting.

Version-two and version-three configurations support explicit bootstrap children:

```json
"children": [
  { "program": "/absolute/path/to/helper", "arguments": ["literal argument"], "required": true }
]
```

This array belongs inside the complete manager configuration. Programs must be absolute,
commands/argument counts and bytes are bounded, and manager recursion is refused. Children
inherit the planned environment with null standard streams and no private manager socket/file
descriptors. The manager retains their Rust child handles; a required child exiting ends the
manager with its exit result, while optional exits are observed without restart. Partial startup,
normal deadline/return, required dependency failure and bus loss kill/reap only still-owned
direct children. A foreign process or already-reaped PID is never targeted. Arbitrary descendant
reclamation, abrupt SIGKILL recovery and crash-atomic rollback are outside this live-handle
guarantee. SM11 now supplies restart policy; ICE/XSMP, saving and full window restoration remain SM18–SM28.

For an already staged managed installation, `--start-session --session-backend native` selects
the native manager explicitly. Omitting the option preserves retained `xfce4-session` startup;
`--session-backend retained` makes that choice explicit. The native route keeps the managed
XDG roots, prefix PATH and single-WM/receipt guards, and invokes the manager role directly.
It does not recurse into `--session`. No login defaults or live session were changed here.
Activation environment changes on an explicitly selected borrowed bus are not silently
reverted: D-Bus provides no readback/restore transaction for its previous activation values.

Private acceptance covers policy changes after a query, canonical locked overrides, malformed
policy and recovery, literal child arguments/agent state, descriptor isolation, required exit
status, partial-spawn and bus-loss cleanup with a surviving foreign process, absent-bus cleanup,
actual bus-activated environment readback, a fake current user-manager endpoint, and staged
native/retained starter selection. Testing remains separate from implementation percentages.


## Saved/failsafe startup and autostart inventory (SM07–SM09)

The startup object introduced in version three remains alongside `children` in current version four:

```json
"startup": {
  "enabled": true,
  "cache_file": null,
  "timeout_ms": 8000
}
```

Startup defaults to disabled. Versions one and two migrate with it disabled, so existing
bootstrap configurations retain their behavior. `cache_file` is null for the selected XDG
cache's `sessions/xfce4-session-HOST:DISPLAY` file, with the X11 screen suffix removed, or an
explicit absolute path for development. Reading does not create a cache or rewrite Xfconf.
The bounded read rejects final symlinks, nonregular files, changing metadata and oversized
input. Missing, corrupt, empty or unavailable named cache data selects the explicitly named
Xfconf failsafe session. A missing/unmarked/empty/invalid failsafe returns a recoverable error;
fixing the input and starting again needs no cache deletion or manager takeover.

The saved `Session: NAME` records preserve client IDs, literal restart argv, current directory,
priority and restart hint. Both key-file escapes and the upstream writer's extra escaped-comma
layer are decoded; a frozen fixture generated through the installed GLib KeyFile writer checks
this format without adding a runtime dependency or linking GLib into Hexface. Invalid saved
clients are diagnosed and skipped; at least one valid client is required. Failsafe records read
`IsFailsafe`, `Count`, `ClientN_Command`, `ClientN_Priority` and `ClientN_PerScreen`. Commands
are string arrays. Priority defaults to 50; explicit per-screen clients are expanded against
the admitted X11 screen count, with at most 128 total clients and 16 screens. Canonical locked
startup leaves override a custom Xfconf channel, and changing startup observations are rejected.

`xfwm4`, `xfsettingsd`, `xfce4-panel` and `xfdesktop` records become the native
`--window-manager`, `--settings-daemon`, `--panel` and `--desktop` roles of the running Hexface
executable with the selected shared configuration. Native singleton roles already supplied as
bootstrap children or earlier records are diagnosed and omitted. The combined `--session`
host is never recursively launched by a startup record. Ordinary commands resolve executables
through the selected absolute PATH entries; `$NAME`, `${NAME}` and leading `~/` expand within
each argument without a shell. Command substitution and shell syntax are not evaluated. Missing
executables or spawn failures are recorded and release their group barrier. Native service
handoff/ownership checks remain in effect; the plan never falls back to a legacy component.

One monotonic scheduler launches each priority group together and waits for every member's
verified registration, early exit, spawn failure or deadline before advancing. The default
X11 deadline is eight seconds and can be set to 1–60,000 ms. Scheduler tickets contain a
nonzero generation and client index; registrations must match the current live owned child
PID and a still-starting ticket. Out-of-order current registrations work; stale generations,
wrong PIDs, duplicates and registrations after timeout cannot release another barrier. The
manager permits one initial startup plan per lifetime. SM11 allocates a new ticket generation
for each replacement. Future authenticated D-Bus/XSMP providers must forward registration
through this hook. No public client object or registration success is fabricated in SM08. Until those wire
providers exist, ordinary clients advance through exit or timeout. Completion is consumed once:
the manager records inventory and publishes one Startup-to-Idle transition. Timed-out live
children remain owned and are reaped on manager return or handled authority/policy loss.

SM09 inventories the first effective basename from `XDG_CONFIG_HOME/autostart` followed by
ordered absolute `XDG_CONFIG_DIRS` roots (default `/etc/xdg`). It sorts results deterministically,
records masks and invalid/unreadable entries, and bounds roots, directory entries, files and
total bytes. A user `Hidden` or malformed entry masks the system basename. Final symlink files
are rejected instead of followed. Only explicitly selected XDG roots are searched; the upstream
library's extra compiled-in config directory is not appended to a customized environment.

Eligibility follows Hidden, Type, TryExec, OnlyShowIn, NotShowIn, RunHook and
`X-XFCE-Autostart-Override`. Desktop matching accepts XFCE plus Hexface, case-insensitively;
override bypasses OnlyShowIn and does not bypass NotShowIn. The pinned source's missing-Type
acceptance and relative TryExec first-word lookup are retained. Boolean `true/on/yes` and
`false/off/no` spellings are accepted; malformed booleans/duplicate keys fail closed. The
separate accessibility pass applies the source at-spi basename visibility exception while
retaining Hidden/hook/type/TryExec gates, so ordinary inventory never duplicates those
launchers. SM12 now gates startup on external accessibility readiness. Exec, Terminal and StartupNotify
intent feed the SM10 executor when `features.autostart` is enabled.
`GetStatus` exposes the selected startup plan, child progress/errors and effective inventory,
including inventory `executed: false` separately from the hook execution receipts. Reaching
Idle means this startup stage completed; client/save/power milestones remain separate.

Acceptance uses independent records, temporary autostart roots, private Xvfb/bus/settings
endpoints and harmless child helpers. It checks exact writer escaping, named/fallback plans,
per-screen policy, native-role deduplication, monotonic barriers and generation/PID rejection,
actual child argv/environment/current directory, deadline/early-exit/spawn-failure progress,
exactly one public Idle signal, locked/racing startup settings and cleanup with a surviving
foreign process. Tests never execute inventory commands or change the live session. Testing
earns no implementation percentage.

## Running the development desktop

From the repository root, run `/usr/bin/python3 tools/run_hexface_demo.py --build` to
build against the installed SDK and open a temporary 60-second Xephyr desktop window.
Use `--duration SECONDS` to change its lifetime or `--headless` for an Xvfb smoke run.
The launcher verifies the build receipt and runs the Rust window manager, desktop host and
its panel on an automatically allocated private display and bus with temporary XDG/config
roots. It cleans up the demo on return and does not install or select a login session.
This component demo does not enable the unfinished session-manager protocols. WM window
lifecycle diagnostics can still appear during teardown; they are printed by the launcher.


## Autostart hooks, restart policy and accessibility (SM10–SM12)

Enable ordinary login execution by setting `features.autostart` to true in the version-four
manager configuration, alongside `startup.enabled: true`. Defaults and migrated files retain
false, preserving inventory-only behavior. At priority startup completion the manager runs the
eligible ordinary login inventory once, then publishes Idle. The assistive pre-start pass is
controlled separately by the existing Xfconf `StartAssistiveTechnologies` preference.

Autostart commands share the panel launcher's checked Exec parsing and operand expansion:
`%c`, `%i`, `%k`, `%%` and absent file/URI operands are handled without a shell; malformed
quoting, unsupported fields, missing programs and relative working directories return per-entry
errors. `Path` supplies the working directory. The shared terminal wrapper resolves helpers
through the selected session PATH and reports missing terminal support explicitly. StartupNotify
launches have unique DESKTOP_STARTUP_ID values and real format-eight `_NET_STARTUP_INFO_BEGIN`
and continuation broadcasts. Exit, failure or a 30-second deadline removes the notification.
A narrow Rust NativeWire adapter fills the installed SDK's launch-begin gap; SDK authentication,
setup and the rest of the installed package remain unchanged. Parent startup IDs are never reused.

The runner keeps bounded owned child handles and generation-qualified receipts for all eight
RunHook values. A receipt commits before any launch. Repeating a generation/pass returns its
receipt; older generations or changing the hook associated with a generation are rejected.
Cancellation records the accepted effects and never reruns or undoes them. Login has distinct
assistive and ordinary passes. Effects and errors remain visible in `autostart_execution`.
Future accepted action coordinators call `run_action_hooks` with a monotonically increasing
generation; it rechecks live kiosk/settings policy and requires Idle. This is an internal
coordinator API, not a new public power/shutdown action: unsupported public methods remain
unsupported and do not run hooks. Client save/termination and OS power authority remain later
milestones. Child cleanup covers owned direct processes, not arbitrary descendants or abrupt
manager process loss.

RestartIfRunning saves a still-running client but discards an exited one. RestartAnyway retains
an exited client for the next session instead of immediately relaunching it. RestartNever is
never retained or restarted. RestartImmediately schedules at most five replacements; a failed
replacement spawn or exhausted budget retains the client for the next session. A five-minute
registered stable period resets attempts. Retry delays start at 100 ms, double and cap at two
seconds; this intentional containment extends the source's immediate retry behavior. Waiting
without registration does not earn the stable reset. Startup registration, death, timeout and
replacement are tracked per logical client with a new generation and current owned PID. A
stale property, registration or termination event cannot affect a replacement. A timed-out
process is reaped before an immediate replacement so two generations do not overlap.

Authenticated future property providers can update the hint through the current-generation
hook. Full D-Bus/XSMP property exchange is still SM17 onward. Checkpoint/shutdown coordination
quiesces retries, and explicit termination permanently suppresses them. Running/restart-retained
save eligibility is exposed as data; SM26 now commits durable session records as described below. No unimplemented
discard command or save handshake is fabricated. One initial startup completion still emits
Idle once even when early priority groups need replacements; later failures continue to use
the bounded restart policy without replaying login hooks.

When assistive startup is enabled, eligible `at-spi-*.desktop` entries run once before ordinary
clients. A nonblocking coordinator gate probes readiness at bounded intervals for two seconds,
with bounded transport calls. It accepts the legacy AT_SPI_IOR X11 root marker or the modern
`org.a11y.Bus.GetAddress` endpoint plus an accessibility registry owner on the returned local
bus. It pins/rechecks the provider owner, validates the returned address, and requests registry
activation through that accessibility bus when necessary. Missing, malformed or unavailable
providers leave visible errors; timeout is a soft failure and ordinary startup then continues.
The ordinary inventory excludes at-spi entries, preventing duplicate login launches. Status
records Disabled, Waiting, Ready or TimedOut plus the launch receipt and readiness method.

No `gail`/`atk-bridge` GTK_MODULES injection is introduced. Native controls continue to use the
installed HexTk accessibility implementation; external assistive infrastructure is a separate
service responsibility. This deliberate divergence follows the Rust/HexTk application boundary.
Borrowed external services/buses are not killed; owned assistive launcher children have the
same direct-child cleanup guarantee as the other hook children.

Private verification covers all eight hook values, cancellation/replay rejection, literal argv,
terminal wrapping, independent X11 notification readback, exact retry limits/reset rules,
replacement fencing, explicit stop/quiescing, canonical kiosk denial, actual opt-in CLI login
execution, modern and legacy assistive readiness, missing-provider timeout and one assistive
launch before ordinary clients. All settings, buses, displays and helper effects are private.
Testing remains excluded from implementation percentages.


## Agent and compatibility startup (SM13–SM14)

Version four adds `features.agents`, default false, and requires `startup.enabled` when it is
true. Files from versions one through three migrate with agent management disabled; a
version-three startup/autostart choice is otherwise preserved. When enabled, the typed
Xfconf `/startup/ssh-agent/enabled`, `/startup/gpg-agent/enabled` and
`/startup/ssh-agent/type` preferences select the work. The enabled preferences default true
inside that explicit feature; supported SSH types are `ssh-agent` and `gpg-agent`.
Canonical locked `/startup/` properties override custom-channel values, using the same
stable value/lock observations as the saved/failsafe startup plan.

The SSH adapter first probes an inherited SSH_AUTH_SOCK with a bounded identity-list request.
A compatible socket is borrowed even if SSH_AGENT_PID is absent or stale; no inherited PID
becomes a cleanup target. Otherwise a checked `ssh-agent` foreground/socket capability starts
an owned `-D -a` process with a private socket directory. Its actual Child ID and known socket
address populate the child environment. Neither shell output nor a helper-reported PID is
used to choose a process to terminate. Historical allowlisted literal environment assignments
are parsed as data only; unknown keys, shell expressions, malformed PIDs and duplicate values
are rejected instead of evaluated.

GPG reuse probes a valid historical Assuan endpoint or the current standard socket discovered
by `gpgconf --list-dirs`, with bounded response parsing and percent-decoded absolute paths.
An already running agent is borrowed; no global `gpgconf --kill` is called. Owned startup uses
checked GPG `--supervised` capability and `systemd-socket-activate --now` with named standard
and optional SSH sockets. The socket launcher execs the agent, so its actual process remains
the retained Child; daemon mode with `--no-detach` is deliberately excluded because it forks
on the installed GPG. Socket readiness must report that owned Child ID. The selected GPG home
is preserved, and the socket-activation child receives an explicit environment allowlist.
Missing supervision/discovery capabilities and unverified existing sockets are visible failures,
without replacing an external agent. GPG-as-SSH additionally validates the selected SSH socket.

Only explicitly admitted socket/home/control environment values are added to the selected bus
and already-running user manager's activation environment. Normal bootstrap publication keeps
its original allowlist when optional services are disabled. Prepared environments reach explicit
bootstrap children, compatibility helpers, assistive launchers, ordinary startup clients and
login hooks; the parent process environment is never mutated. Service preparation is idempotent
within one manager lifetime. Runtime status distinguishes disabled, borrowed, owned, unavailable
and unexpectedly exited helpers. Optional helper failures are reported without falsely marking
them launched; malformed typed settings still fail admission.

Agents are prepared first, followed by optional KDE then GNOME compatibility, before assistive
and ordinary application startup. The selected `/compat/LaunchKDE` and `/compat/LaunchGNOME`
preferences remain false by default. The KDE adapter targets the exact downloaded KDE4 ABI:
`kdeinit4 --no-fork` with SESSION_MANAGER cleared, LD_BIND_NOW true and
DYLD_FORCE_FLAT_NAMESPACE empty only for that helper. The owned launcher receives the original
session-manager string and, for multiple X screens, KDE_MULTIHEAD through typed setLaunchEnv
calls. An already owned foreign launcher is preserved and reported as such. Helper capability,
current unique owner and kernel process ancestry must agree before configuration or shutdown;
cleanup calls terminate_kdeinit only on the pinned owned launcher, then reaps its Child.
KDE5/6 programs are not guessed substitutes. This PC currently lacks KDE4 helpers, so selecting
that unavailable capability produces an explicit diagnostic instead of a successful-launch claim.

The GNOME adapter owns the source's small GNOME_SM_PROXY marker window through a narrow
SDK-authenticated X11 adapter. Short server grabs make claim and conditional removal atomic:
an existing foreign marker is preserved, and cleanup never erases a successor's marker. The
keyring side reuses existing session-bus/control ownership without terminating it, or starts a
capability-checked foreground `gnome-keyring-daemon` for pkcs11/secrets in a private control
directory. Output is allowlisted and checked against the known control path and actual Child
before environment publication. A current owner must belong to that process or its kernel-
verified descendants; foreign-owner races fail explicitly. Modern keyring startup is not assumed
to provide SSH/GPG agents. No PAM password input, replacement daemon, lifetime-FD injection,
GTK/GObject binding or shell evaluation is introduced.

Retirement stops application/hook children before compatibility services, then owned agents.
Only direct owned Child handles authorize signals; normal termination has a short grace period
and a bounded forced-reap fallback. A lost wait handle is never converted into a PID-based kill.
Owned GPG socket cleanup checks the recorded socket device/inode, while borrowed endpoints,
key data, foreign service owners and foreign proxy markers are preserved. Temporary helper
output/control/socket directories are private. General descendant reclamation, abrupt manager
process loss and transactionally restoring an already-published borrowed activation environment
remain outside these live-handle guarantees.

Acceptance uses private Xvfb/buses, temporary SSH/GPG homes and sockets, real isolated agents,
Python fixture service endpoints, and harmless independent foreign processes. It checks actual
child and activation environment propagation, canonical option locks, stable preparation,
GNOME/KDE ordering and launch environment, inherited/successor preservation, malformed helper
output and cleanup after partial startup. It never uses the host's existing agents, keyrings,
login selection or power actions. Tests add no implementation percentage.


## Client registry and D-Bus properties (SM15–SM17)

The application-owned `ClientRegistry` is the single source of client membership for the
manager, startup coordinator, D-Bus adapter and future XSMP provider. Its configured capacity
covers pending, running, disconnected and restart records. Only disconnected external records
can be evicted to admit new clients. Every manager instance reads a 128-bit nonce from the
kernel random device, then allocates monotonically increasing client IDs and object paths.
Paths remain stable within a generation and never get reassigned to its replacement. A restored
logical ID keeps its admitted startup source, slot and generation. Coordinator reservations
reject stale generations, duplicate IDs and changes to an already-bound process identity.

`RegisterClient(ss) → o` binds the daemon-authenticated unique sender, Unix PID/UID and bounded
kernel process start-time observations. Different bus connections remain distinct even when
they share a PID. The same sender cannot register twice. A known prior ID requires the exact
pending owned process identity, followed by the startup executor's current-child and deadline
check before releasing its barrier. A blank startup token can match an unambiguous owned
process. An unknown external D-Bus startup token creates a fresh opaque ID without claiming
saved provenance. The XSMP entry point requires an authenticated provider and an exact coordinator ticket for
restoration; unknown/stale claims and cross-transport claims reject. SM18–SM20 now supply
that provider through the local ICE listener described below.

`UnregisterClient(o)` and property mutations require the current owning unique sender and
process generation. Unknown/stale paths and another sender's attempts return explicit errors.
Authentic daemon unique-name loss removes only that owner's running objects and emits client
`StateChanged(0,7)` before unexporting them. Owned startup restart stays with the retained Rust
Child handle and existing SM11 policy; disconnect does not turn another sender's PID or its
untrusted command into process cleanup authority. External clients are never killed or launched
by this registry. D-Bus object dispatch exists before `ClientRegistered(o)` is published.

Client objects preserve all eight frozen methods and seven signals. `GetID`, `GetState`,
`GetAllSmProperties`, `GetSmProperties`, `SetSmProperties` and `DeleteSmProperties` work through
the installed SDK. `Terminate` remains `NotSupported`. SM22 implements `EndSessionResponse` for current owned query/end receipts, with the pinned
bad-state error outside a receipt. `Terminate` remains unavailable; protocol commit is explicit
and separate from forced cleanup and manager shutdown. Save-related signals
are described without fabricating save completion. Manager and client calls share request-size
and per-tick dispatch limits, including no-reply admission.

`SmProperties` preserves strings, string lists and bytes as D-Bus `s`, `as`, `y` variants and
XSMP ARRAY8, LISTofARRAY8, CARD8 payloads. The typed payload conversion is independent of ICE
framing. CARD8 requires exactly one byte; strings require UTF-8 without embedded NUL, allowing
one terminal NUL on XSMP input. At most 256 properties, 256 list entries, 16 KiB per string and
64 KiB aggregate name/value storage are accepted. Known fields have fixed types; restart style
is 0–3. Bounded custom names retain source extension behavior but unsupported variant types
are rejected. `ProcessID` is read-only credential metadata.

Every whole edit/deletion is validated before mutation. Duplicate keys, malformed values,
credential-property edits or a bad owned launch field leave the previous store unchanged.
Effective priority/restart defaults are 50/0 after physical deletion, matching the pinned source
remove/accessor behavior. Changed values emit `SmPropertyChanged(sv)`, removals emit
`SmPropertyDeleted(s)`, and no-op/failed edits emit neither. This consistently emits property
notifications for D-Bus edits, unlike the source path's uneven notification behavior. Atomic
edits, fixed known-field types, explicit encoding limits, opaque identity generation and sender
isolation are deliberate compatibility hardening from the source's permissive behavior.

Current owned clients can update literal restart argv, absolute working directory, priority and
restart hint through the same validated edit. The executor validates its own launch limits and
current generation before committing. Deleting `RestartCommand` suppresses retry rather than
executing old argv; setting a valid command restores the selected restart policy. Properties and
logical identity survive replacement, while the process receipt and exported path change.
Arbitrary external client properties are stored without granting manager execution authority.
SM18–SM20 add ICE/XSMP framing and shared save callbacks below; persistence, final termination
and full session differential acceptance remain later milestones. Acceptance uses private buses/displays, independent fixture processes and
literal arguments; testing contributes no implementation percentage.


## Local ICE/XSMP and shared save callbacks (SM18–SM20)

`features.xsmp` now enables an application-owned Rust ICE 1.0/XSMP 1.0 server over a local
Unix socket. It defaults false in every configuration version. No libICE/libSM code, C binding
or new Cargo dependency is linked into Hexface. The protocol audit freezes X.Org wire specs,
installed public headers, and source-only libICE 1.1.1/libSM 1.2.6 references. Independent
acceptance clients call the system libraries through test-only Python ctypes.

Each manager owns a random private directory, socket and 0600 authority file inside a 0700
lease directory. It publishes `SESSION_MANAGER=unix/hostname:/absolute/socket` together with
`ICEAUTHORITY` only into the selected child and activation environments. The parent environment
and existing authority files remain unchanged. Cleanup checks device/inode receipts before
removing files, including partial setup failure; successor files are preserved. Authority
cookies are never included in status. The exact installed libSM delegates its subprotocol
cookie lookup to libICE's ICE-key implementation, so the private ICE and XSMP records hold the
same random 128-bit lease cookie. Both negotiation stages require that cookie; host-based,
anonymous, TCP and abstract transports are excluded. A startup `EnableTcp=true` request fails
explicitly rather than opening remote listeners.

Nonblocking peers exchange byte order and negotiate supported versions/authentication and
dynamic protocol opcodes. Little- and big-endian peers can coexist; replies use the server's
advertised little-endian order. Each peer has a 64 KiB input-body limit, bounded decoded
lists/properties, a 128 KiB queued-output budget, configured per-peer dispatch batches and
five-second setup/partial-frame deadlines. Pending unauthenticated peers count against the
connection cap. Broken/malformed/over-budget peers close independently; status exposes only
redacted negotiation diagnostics. Private authority data is not accepted as a process-signalling
receipt, and cookie authentication does not attest a particular kernel PID.

Authenticated XSMP registration uses the existing registry and exported D-Bus client objects.
An empty prior ID allocates a fresh logical identity and starts the source's initial local
SaveYourself exchange. A nonempty ID must identify an admitted pending generation; the wire
adapter resolves its coordinator ticket and checks the current owned startup child before
releasing a barrier. XSMP carries no authenticated PID or operation-generation field; previous
IDs plus possession of the private lease cookie provide the protocol restore claim. Restored
registrations do not request an extra initial save. Set/Get/Delete and CloseConnection use the
same atomic typed property store as D-Bus. XSMP `ProcessID` is validated descriptive string data
and never grants cleanup authority; daemon-derived D-Bus PID data remains read-only.

One `SaveCoordinator` owns both transports' operation IDs, immutable membership/transport
receipts, save parameters, client states, one interaction grant, phase-two barriers and absolute
30-second deadlines. SaveYourselfRequest, InteractRequest/Done, Phase2Request and SaveYourselfDone
route through it. Independent initial/local saves can coexist; global saves cannot overlap.
Local requests ignore the shutdown bit as in the source. Global requests require current kiosk
policy. D-Bus clients contribute their property snapshot to checkpoints, because that interface
has no non-shutdown checkpoint notification. Shutdown save preparation sends QueryEndSession
and validates current-owner responses through the same coordinator. SM22 now adds explicit D-Bus EndSession/Stop below. Durable named checkpoints, XSMP Die,
relaunch, forced process cleanup and OS actions remain unavailable.

Interaction is serialized and respects the selected error/normal/fast policy. Phase two starts
only after every participant finishes phase one or requests phase two. Non-shutdown completion
sends SaveComplete and returns clients to idle. Successful shutdown saving remains explicitly
prepared until a later commit coordinator or cancellation; it neither terminates clients nor
claims a durable checkpoint. Cancellation sends ShutdownCancelled and drains unresolved save
receipts before those clients can join a newer operation. SaveYourselfDone then receives
SaveComplete. Expired unresolved receipts retire only that registration/transport. Old internal
tokens, disconnected/replaced generations, duplicate responses and illegal callback states
cannot complete another coordinator operation. The wire protocols themselves have no operation
IDs; arbitrary dishonest replies are not cryptographically attributable to a historic save.

SM22 completes the D-Bus handshake below. SM23–SM25 now complete public named/current
checkpoint coordination, interaction recovery and phase-two response windows. SM26–SM28 now add durable storage, a native chooser and admitted restoration.
Completed protocol rows do not imply full upstream differential acceptance. Tests use private displays/buses, both byte
orders, independent libSM clients, malformed peers, restore IDs, cancellation followed by another
checkpoint, mixed transport preparation and actual CLI child endpoint publication. Testing adds
no implementation credit.


## Legacy saving and D-Bus end-session completion (SM21–SM22)

Schema five adds explicit `features.legacy_save=false`. Versions one through four migrate with
legacy capture disabled, preserving their supported startup/agent/XSMP choices. Selecting the
feature starts a dedicated installed-SDK X11 connection only when a global save is admitted.
Legacy collection holds an external barrier in the shared save coordinator; a query-only group
or an empty modern-client cohort cannot report preparation before the legacy result arrives.

`LegacyCapture` scans every admitted X11 screen using bounded `_NET_CLIENT_LIST` observations
or a bounded window-tree fallback. It groups windows by a validated `WM_CLIENT_LEADER`, preserves
the leader's actual screen, and collects each group once. `SM_CLIENT_ID` on any observed group
window excludes that group. A current registered process receipt matching `_NET_WM_PID` also
excludes it conservatively; that property never grants process-signalling authority. Capture
and pre-commit revalidation catch clients that become SM-managed during the operation.

Clients advertising `WM_SAVE_YOURSELF` receive one `WM_PROTOCOLS` client message. Genuine
post-request `WM_COMMAND` property notification acknowledges saving even when the command did
not change. The installed SDK expands input-event serials only, so Hexface qualifies the raw
property sequence against its dedicated connection's strictly shorter-than-one-wrap subscription
span. Synthetic notifications are ignored; destroy events invalidate the recorded leader.
The source's four-second wait is retained as an absolute capture bound. Discovery depth/nodes,
group count, event batches, property sizes and argv count are bounded too. The adapter never
grabs the keyboard or pointer and never invokes the source's `XKillClient` shutdown shortcut.

Restart records contain literal NUL-separated UTF-8 argv, machine, class/instance and screen.
They are data only. Missing, malformed, ambiguous, vanished or timed-out groups cannot become
eligible restart records. Remote machine names require a later explicit relaunch policy and
are excluded here. Repeated command text on different valid leaders does not merge independent
instances; multiple contradictory commands within one group are rejected. Unlike the source's
stale-command fallback after timeout, Hexface requires acknowledgement for participating save
clients. Partial/invalid capture prevents shutdown preparation, while the optional legacy X11
transport failing cancels that save without retiring the D-Bus manager or unrelated clients.
Durable serialization and actual legacy relaunch remain later checkpoint/restoration work.

SM22 completes the D-Bus protocol sequence through the same coordinator. A successful
`QueryEndSession(1)` response creates Prepared state only. The trusted coordinator must call
`commit_client_end_session(generation)` after fresh policy and legacy revalidation to enter
ShutdownPhase2 and send `EndSession(1)`. The method neither bypasses failed/missing query
responses nor treats a stale operation as current. `Stop()` is sent once, only after every
remaining D-Bus client accepted its end-session phase. A normal installed-SDK client's accepted
response followed by `UnregisterClient` is completion, rather than cancellation of its peers.

False responses retain a bounded diagnostic reason and cancel without Stop. Missing responses
expire under the absolute deadline, issue cancellation and retire only the unresolved protocol
registration; there is no PID-based kill. Foreign senders, duplicate/out-of-phase responses,
old object paths and expired operation receipts reject explicitly. `EndSessionResponse` is now
advertised as implemented; outside a valid receipt it returns the pinned
`org.xfce.SessionManager.Error.Failed` bad-state error. Cancelled outstanding responses drain
before another operation can reuse their registrations. Already-sent Stop cannot be cancelled.
Wire responses have no embedded generation ID, so dishonest historical-response attribution
remains a protocol limitation rather than an assumed capability.

EndSession is the friendly protocol commit point: an application may quit after accepting it,
and cancellation cannot resurrect a client that has already exited. This implementation does
not by itself send XSMP Die, force a hung process to exit, stop the manager or invoke OS power
actions. SM26/SM28 now cover durable storage/restoration, and SM32 adds public action intent
admission below. Final process/manager/OS execution remains SM33 and subsequent milestones. Acceptance runs an actual installed-SDK
Application in its own process and application main loop, independent D-Bus peers, real response
deadlines and private multi-screen Xvfb windows. The fixture application receives one query,
responds to EndSession, unregisters and quits normally. All checks remain separate from
implementation percentage credit.


### SM23–SM25: checkpoint admission, interaction and response recovery

The public `Checkpoint(s)` method now starts a named or current-session save through the
shared Rust coordinator. Empty input freezes the current name from fresh policy; nonempty
input freezes an explicit bounded UTF-8 name. Startup, shutdown, an active global/local save,
cancelled callbacks awaiting drain, denied kiosk policy and invalid names cannot replace an
operation. Busy/state failures use the frozen XFCE bad-state error. A successful empty-client
checkpoint still has one Checkpoint-to-Idle transition sequence and one completion result.

Admission freezes participant paths and transports plus policy revision. D-Bus participants
contribute their property snapshot immediately, since their protocol has no checkpoint signal.
XSMP participants contribute immutable properties when SaveYourselfDone succeeds. Property
changes after completion cannot rewrite earlier client snapshots. A later client cannot join
an in-progress checkpoint. The resulting typed `CheckpointResult` includes name, generation,
successful client metadata and completed legacy records. Only one bounded last result is kept;
`last_checkpoint` diagnostics report durable-write status separately from protocol success.
SM26 now serializes the handoff atomically; SM28 restores only a selected committed observation.
A checkpoint itself does not execute restart commands.

One interaction owner and a FIFO request queue serve all save operations. Error/normal style,
fast-save restrictions, duplicate requests and non-shutdown cancellation are checked before
mutation. Waiters and active dialogs suspend their client response timer. Completing interaction
restarts a full response window and grants the next current waiter. Shutdown cancellation fans
out once across both transports, clears interaction ownership/queue, returns the manager to Idle
and drains unresolved old callbacks before registration reuse. A checkpoint interactor which
vanishes is removed and releases the next waiter without abandoning successful peers. Late
internal tokens cannot cancel a future operation. Native dialogs remain outside the coordinator.

Phase two begins only after every remaining client has completed or requested phase two.
Waiting clients suspend their response timers; phase-two release starts a fresh response window.
Completed clients have no client timer. A checkpoint timeout/disconnect removes only the failed
participant, keeps successful snapshots, releases eligible phase-two peers and records one failed
completion after the remaining clients finish. No external process is killed. Shutdown response
failure retains conservative cancellation and cannot authorize EndSession/Stop.

XFCE 4.20.4 uses 60-second client timers, suspended during interaction/phase-two waits, with a
fresh timer on resumption. Hexface deliberately uses 30-second response windows and a five-minute
absolute recovery ceiling, including stalled interaction. Cancellation drain is bounded by the
remaining client window or 30 seconds and never outlives that ceiling. Prepared/end-session
phases retain their own 30-second bounds. Receipt retirement closes only the protocol registration.
Current state is checked again before publishing positive actions after a nested peer failure.

Acceptance mixes named/current and concurrent checkpoint requests, invalid states/names/policy,
reversed two-client libSM interaction, mixed D-Bus/XSMP cancellation, successful/phase-two/hung/
disconnected peers, restarted/suspended timers and stale callbacks. Native fixtures use private
Xvfb and D-Bus services and the installed HexTk SDK. Tests add no implementation percentage credit.


### SM26–SM28: durable sessions, chooser and admitted restoration

The native manager commits successful named/current checkpoints and permitted save-on-exit
snapshots to a versioned session store. SM30 extends version one to version two with optional
named WM layout data; version-one records remain readable with no layout. Its directory is the absolute manager configuration
path with extension `.sessions` (for example, `session-manager.json` becomes
`session-manager.sessions/sessions.json`). This isolates explicitly selected configurations and
temporary fixtures. The directory is mode 0700; manifest/import files are mode 0600. Open directory
descriptors anchor traversal and subsequent IO, each component rejects symlinks, and fixed
filenames never contain a session name. Hard-linked/nonregular/public manifest files are rejected.

One bounded manifest preserves other named sessions during replacement. Limits are 64 sessions,
4 MiB encoded manifest, 128 clients/legacy records per session, 16 screen workspaces and 128 KiB
per preview. Client properties retain typed restart, priority, working-directory, discard, resign,
shutdown and vendor metadata. Running RestartNever clients and invalid restart intent are omitted;
retained RestartAnyway/Immediate metadata survives a client disconnect. Historical ProcessID data
is removed from checkpoint records and never supplies termination authority. Last-access timestamps
and current root workspace indices are recorded. Checkpoint storage errors remain visible and
return the manager to Idle, preserving the old valid store rather than retiring session authority.

Writes validate the entire candidate, acquire a create-new writer lock, synchronize a private
temporary file, atomically rename it and synchronize the directory. Orphan temporary files never
become authoritative. Concurrent writers fail closed. An interrupted process can leave
`writer.lock`: reads still recover the last complete manifest, while further writes deliberately
remain blocked until that abandoned lock is explicitly removed with the writer stopped. No stale
lock is guessed safe from an untrusted PID. Disk/directory synchronization failure is reported;
these tests simulate interrupted files/held locks rather than claiming power-loss fault injection.

`SessionStore::import_key_file` explicitly imports the pinned XFCE key-file format, including
legacy commands, last access and workspace metadata. It preserves the exact original bytes in a
private `import-REVISION.keyfile` before committing. Existing same-name native sessions are retained;
malformed/excessive imports fail without changing either source or manifest. Discard/resign/shutdown
commands are passive during parsing/import. SM29 now admits their side effects under the explicit
lifecycle policy described below. Optional previews may be imported
from an explicitly supplied preview directory; traversal names cannot become preview paths.

The installed-SDK `SessionChooser` lists sessions by descending LastAccess, breaking ties by name.
It shows bounded decoded PNG previews when available and a textual fallback for missing/corrupt
images. Decode limits are 128 KiB input and 512×512 RGBA pixels, preserving embedded color metadata.
The native list and named buttons use SDK accessibility, scaling, focus and input handling. Up/Down,
Home/End, Enter, row activation, Restore, Start fresh and Escape/Cancel share one immutable chooser
model. Focused buttons retain their native keyboard behavior. Closing or failing the chooser
cleans up its native window. A preview never authorizes execution.

The chooser returns the exact observed record. Store selection checks the whole record and
revision again under the writer lock, then updates access time atomically. Replaced/deleted
entries cannot silently resolve by name or row index. The manager stays responsive to its private
D-Bus authority and policy while the chooser runs. A changed canonical SessionName lock is checked
again before launch; an unavailable selection stays visible as an error until another explicit
choice or cancellation.

Restoration requires `features.restore: true` and `startup.enabled: true`. Defaults remain false.
At login, `/chooser/AlwaysDisplay` presents saved choices; disabling it selects only the configured
current session or the admitted failsafe. `--saved-session NAME` supplies explicit saved selection.
The native store path uses the existing priority scheduler, owned process handles, registration
windows, retry budgets and generation-qualified pending client records. Literal saved arguments
are not expanded as variables or evaluated by a shell. Saved CurrentDirectory is used; saved
Environment values never replace the fresh selected display, bus, ICE endpoint or agent environment.
Remote host records are preserved as data and skipped with diagnostics. Legacy applications launch
on an available saved screen. Legacy desktop authority commands map to existing native roles.

Returning XSMP IDs require an authenticated local ICE session and a live admitted pending launch;
wrong/unknown IDs cannot claim that record. D-Bus registration additionally uses current daemon
PID/UID/start-time receipts. Missing executables/directories, expired registration and stale
selections produce bounded recovery. Imported prior IDs alone are never an arbitrary PID claim.
SM30 now coordinates named WM layout handoff below; SM29 supplies explicit command lifecycle
admission. Final session process/OS termination remains separate.

Examples with an explicitly selected manager configuration:

```sh
hextk-desktop-session --session-manager-list-sessions --session-manager-config /absolute/session-manager.json
hextk-desktop-session --session-manager --session-manager-config /absolute/session-manager.json --import-session-file /absolute/xfce4-session-cache --duration 0
hextk-desktop-session --session-manager --session-manager-config /absolute/session-manager.json --saved-session 'Work'
```

Listing does not launch applications or change access times. Explicit import does not execute
its commands; actual startup still follows enabled startup/restore configuration. Acceptance uses
private stores, Xvfb, D-Bus, real libSM clients and installed SDK widgets. The live/default retained
session is unchanged, and tests contribute no implementation percentage credit.


### SM29–SM30: command lifecycle and named WM layout handoff

Schema six adds `features.command_lifecycle`, defaulting false. Every older schema migrates with
this policy disabled. RestartCommand continues through the explicit SM28 restore scheduler.
Cleanup commands use validated literal argv and an absolute optional CurrentDirectory with the
fresh session environment; stored Environment and ProcessID never grant execution authority.
There is no implicit shell, imported command execution, or cleanup from Drop/status/preview calls.

| Property | Admitted lifecycle |
| --- | --- |
| RestartCommand | Selected committed session, through SM28 launch/registration/retry policy. |
| DiscardCommand | Old valid metadata after successful replacement, exited nonretained state, or committed saved-session retirement; delayed while live/named records still reference the resource. |
| ResignCommand | Explicit trusted `resign_retained_client` for exited RestartAnyway state, with saved references retired first; admitted state becomes RestartNever. |
| ShutdownCommand | Exited RestartAnyway state at a fresh, one-shot friendly end-session commit; cancelled preparation does not run it. |
| CloneCommand | Retained typed metadata; no clone UI/action is claimed. |

Idle successful discard-property replacement may release an unreferenced old resource. Edits
during a save stage cleanup until successful durable replacement; cancelled saves do not execute
that staged work. Atomic store retirement returns cleanup candidates only after the selected
record was removed, and other named sessions retaining the same vector/cwd keep it alive.
`retire_saved_session` and explicit resign use current policy/authority and reject stale records.

Before spawn, a bounded private `effects.json` durably claims the attempt under the same store
writer lock and atomic file protocol. Discard receipts identify the literal resource vector/cwd,
so replay/re-registration cannot run the same cleanup again. Resign/shutdown additionally use the
admitted client/event generation. Receipt capacity is 1024 and total storage stays bounded by the
store budget. A crash after claim but before completion can omit an effect; it never causes an
automatic duplicate retry. Applications recreating discarded state must supply a distinct resource
command/token rather than silently recycling a claimed cleanup vector. Failed attempts remain
observable for explicit recovery. This is a declared conservative execution policy.

The runner owns at most 16 child handles, uses a five-second deadline, reaps completed children
and terminates only its own timed-out child. Queued work resumes when a slot becomes available;
optional cleanup failures remain diagnostics rather than retiring desktop authority. No saved PID,
window ID, process group or imported environment is a cleanup target. Tests log literal arguments,
exercise failed/disabled/duplicate edits, cancellation, retained resign/shutdown and queue progress.

SM30 stores an optional validated SessionBook with each named application session. Capture happens
after shared client/legacy save completion and before the same atomic session-manifest commit.
Only matching saved SM client IDs, or admitted legacy argv/class/instance identities, survive the
snapshot filter. A failed store replacement cannot publish a new named layout or run its discard
work. Store version two reads version one with no layout; importing old metadata never launches
applications or fabricates geometry.

The native WM advertises `_HEXFACE_WM_SESSION_BRIDGE`. A dedicated requestor window carries a
bounded envelope with operation generation, fresh nonce and data-only layout. The current root
and supporting-window self-reference are pinned before/through receipt acceptance. The protocol
uses fixed chunks at the installed SDK's 16 KiB property limit, with a 128 KiB total envelope
budget, descriptor-last publication and qualified acknowledgements. Wrong/late receipts, changed
WM authority, malformed/changing chunks and unavailable acknowledgement cannot become geometry.
No filename, launch command or arbitrary file-write destination is sent to the WM.

On accepted restore, the manager arms the exact selected layout before spawning any application.
An acknowledged failure aborts that launch admission. Missing WM capability is reported as
application-only restoration; native bootstrap receives `HEXFACE_SESSION_MANAGED=1`, suppressing
unrelated legacy WM-file auto-restore. Already running windows consume matching slots without
being rearranged. New windows use existing one-use role/session matching, duplicate rejection,
current output density/workareas, capability and size constraints. Missing monitors are remapped
and kept reachable. Repeated handoff receipts do not reset consumed matches. Named manager layouts
do not overwrite the WM's independent legacy file. Snapshot failure can still preserve application
session data with an explicit missing-layout diagnostic.

Acceptance includes two independent D-Bus/X11 fixture applications saving a named layout, closing,
re-registering through owned restart tickets and restoring scaled geometry in a fresh WM. Other
native cases cover removed monitors, duplicates, late identity, no capability/no acknowledgement,
invalid envelopes and multi-chunk transfers. These are private displays and buses, not the live
desktop. Full upstream differential/release qualification remains separate.

### SM31–SM32: inhibition and end-session intent

Manager Inhibit/Uninhibit/IsInhibited now implement the frozen XFCE method signatures. Leases have
unique nonreused cookies, app/reason/window metadata, bounded owner/global quotas and exact unique
caller ownership. Unknown/foreign releases and invalid creation flags reject atomically; losing
the caller releases only its leases. Queries use any matching bit. Flags cover logout/restart/
shutdown, user switching, suspend and automatic idle; idle inhibition does not prohibit explicit
manual locking.

Logout/Restart/Shutdown now acknowledge serialized typed action intent, with a frozen request ID,
requested/effective save choice and current policy revision. Inhibitors and kiosk/SaveOnExit
preferences are re-observed at admission, confirmation, save start and friendly commit. The native
confirmation view has explicit accessible names, a policy-qualified save checkbox, focused native
buttons and Escape/Cancel. It confirms the requested action; it does not turn a Logout dialog into
an unrelated power action. While prompting, manager authority remains polled and the CLI duration
limit still applies. Original allow_save=false cannot be promoted by a later preference change.

The same save generation coordinates checkpoint/Prepared/EndSession states. A requested durable
save failing storage cancels preparation promptly. Late inhibitors, client refusal, stale dialog
results and repeated actions cannot commit another generation. One explicit trusted friendly
commit consumes the typed intent; cancellation after irreversible Stop is rejected. The diagnostic
manifest exposes admission separately from execution. SM33–SM35 below extend this prepared
intent into explicitly enabled termination and logind actions. With system_actions disabled,
CanShutdown/CanRestart remain false and no final manager/power action runs. Testing adds no
implementation percentage credit.


### SM33–SM35: bounded logout, authorized power and ordered sleep

Schema seven admits features.system_actions only with startup.enabled. It defaults false;
all older schemas, including a formerly unsupported true value, migrate to false. Enabling it
makes public Logout/Restart/Shutdown and global XSMP shutdown advance from the existing save
coordinator into final execution. Global XSMP shutdown means Logout; its original save parameters
are preserved. Local save requests cannot acquire shutdown authority. A busy save/end request or
active sleep excludes another end request.

After accepted query/save/durable preparation, fresh policy and inhibitor checks precede friendly
EndSession. All required EndSession responses must succeed before D-Bus Stop and XSMP Die.
Generation-qualified transport receipts then drain for the source's seven-second DIE_TIMEOUT.
A departing or replaced client cannot cause a replacement transport to be retired. At expiry,
external peers lose their protocol registration/ICE connection; the manager never signals a
borrowed PID. Startup and bootstrap processes are killed/reaped only through owned Child handles.
The host supplies bootstrap liveness so those children receive the same grace. Refused or failed
preparation never reaches this cleanup. The CLI finishes its owned bootstrap cleanup, completes
the one-shot action, drops owned service resources and releases manager authority. Library hosts
call finalize_end_session explicitly after their own bootstrap cleanup.

The initial OS adapter uses installed SDK D-Bus against org.freedesktop.login1. Typed CanReboot,
CanPowerOff and sleep capability strings preserve yes/challenge/no/na semantics. Capability is a
hint: final dispatch rechecks current capability, the original unique backend owner, fresh kiosk
policy and inhibitors, and invokes the interactive backend method for actual authorization.
Denied, malformed, missing and changed-owner results remain failures. Final dispatch attempts
are not retried automatically after an uncertain result. ConsoleKit, BSD and privileged helper
branches are explicitly unsupported; no shell or command fallback bypasses missing logind.
A backend acknowledgement reports method completion, not proof that physical power changed.

Suspend, Hibernate and HybridSleep leave the manager and clients live. If LockScreen requires
locking, the external ScreenSaver owner must acknowledge Lock and GetActive=true within a bounded
interval before the system call. Owner replacement, failed/inactive lock and newly required lock
policy reject sleep; the manager rechecks policy/inhibitors after locking. A matching unique logind
owner's PrepareForSleep(true) then false marks resume. False alone, foreign senders, missing
backend and bounded resume-observation expiry cannot end or restart session clients. The secure
locker remains external under U06; protocol acknowledgement is not optical/security certification.

Acceptance uses private buses/Xvfb, harmless owned children, independent libSM clients and fake
logind/locker services. It covers graceful and hung clients, foreign-process survival, real CLI
exit/authority release, authorization changes, capability challenge/denial, backend owner loss,
lock ordering/failure and resume while retaining clients. No host logout, reboot, shutdown or sleep
is performed. The installed SDK, Cargo dependency set and managed default-session choice remain
unchanged. Source-status implementation credit excludes every test. Full upstream differential,
real hardware power/resume and secure-locker release qualification remain separate gates.

### SM36–SM38: live actions, prepared updates and coordinated hooks

Explicit system_actions now admits manager Lock and SwitchUser while preserving the live client
registry. Lock returns the frozen boolean result after the same qualified external Lock/GetActive
acknowledgement used before sleep. A missing, failed, inactive or replaced owner produces false
and a diagnostic. No secure-locker implementation is claimed. SwitchUser reads the selected
session's XDG_SEAT_PATH, validates a display-manager object path, pins the standard display-manager
owner and checks Seat.CanSwitch before SwitchToGreeter. Missing seat/service, changed owner,
inhibitors, denied capability and backend failure are visible. No VT command/helper fallback runs.

The native GetActionCapabilities extension exposes live lock/switch availability and current
power captions without changing the frozen public XFCE signatures. The panel/session controls
consume that extension when present, route native Lock through the manager and require its true
acknowledgement. Legacy services without the extension retain their existing frontend discovery.
Native errors/timeouts cannot silently select a direct-lock fallback. Buttons and confirmation
text use current captions; a changed prepared-update caption invalidates a pending confirmation
and dispatch rechecks it. The installed HexTk renders these controls and accessible names.

PackageKit integration targets the installed, XFCE 4.20 namespace org.freedesktop.PackageKit.Offline.
Read-only UpdatePrepared observation pins its unique owner and exact variant(bool) signature.
Absent PackageKit exposes ordinary power actions with no update capability; malformed/denied
observations fail closed. Prepared update intent is frozen with the power request and confirmation
caption, then rechecked before client save/termination and final dispatch. Changed prepared state
or service owner requires a new choice. Restart and update queues Trigger("reboot") then Reboot;
Update and shut down queues Trigger("power-off") then Reboot so the offline updater can power off
when finished. The latter therefore requires reboot capability and authorization.

The queue attempt is claimed before its effect. Denied/malformed/lost trigger acknowledgement
prevents power dispatch and remains failed or uncertain. A successful trigger followed by denied
reboot is explicitly queued-awaiting-reboot with a separate final failure; the manager neither
claims successful power change nor silently cancels the prepared update. Finalization never
retries automatically or falls back to ordinary poweroff. Current PackageKit's renamed namespace,
upgrade transactions and ConsoleKit/BSD/helper backends remain unsupported capabilities.

SM10's owned autostart runner now receives accepted logout/restart/shutdown, sleep and switch
operations automatically when autostart is enabled. Fresh policy/capability admission and user
confirmation precede hook launch; launch precedes save queries or the live system operation,
matching the source action point. Configured sleep locking follows hook launch as in XFCE.
This deliberately rejects known denied/inhibited/unavailable requests before hooks; upstream can
launch before later backend denial. Hook generations are allocated from the shared runner, bound
to the save operation and never reused on replay. Cancellation/failure/resume results remain
visible; effects already launched are not undone. A new explicit request is a new operation.
Shutdown grants active owned hook children the same bounded drain as other owned children.

Sleep/switch failure or resume preserves Idle and existing registrations. If final power/update
execution fails after irreversible Stop/Die and owned-child cleanup, the coordinator closes its
save generation and returns through the public recovery states to Idle. It reports the final
failure, keeps manager authority and accepts a new explicit request. Already stopped applications
are not restored. The CLI retires reaped bootstrap handles so a required child's old exit cannot
abort this continuing manager. Real CLI fixtures observe failed update queueing, foreign-process
survival, stable ownership and a subsequent explicit successful logout.

Acceptance uses private buses/displays, fake display-manager/locker/PackageKit/logind services,
harmless logging hooks and independent clients. No host lock, user switch, update queue, sleep,
reboot or shutdown runs. System actions and autostart retain separate opt-in flags; managed login
selection, SDK source and Cargo dependencies are unchanged. Source-status implementation credit
excludes testing; upstream differential, physical power, secure locking and release qualification
remain separate evidence gates.

### SM39–SM41: logout compatibility and native session editors

The manager now owns the native logout action picker for Logout(show_dialog=true). A single
pending request serializes all callers while current capability, inhibitor, kiosk and update
labels refresh. Selection is revalidated before dispatch. Cancel, Escape, destroyed windows,
stale request IDs and changed update captions cannot execute an action. Power/live selections
are explicitly retargeted through the same coordinators; the original allow_save=false remains
false. Native panel controls hand the dialog to the manager on their existing bounded worker,
and reuse an existing local handoff window. Older external services retain frontend discovery.
Native windows use installed SDK controls, accessible names, scrolling and output-aware sizing.

The build adds hexface-session-logout and hexface-session-settings alongside the existing desktop
and scaling executables. The desktop image also accepts --session-logout and --session-preferences.
Existing selected-session xfce4-session-logout hard links enter the compatible CLI by invocation
name, and the workspace compatibility shim preserves that invocation when it execs the SDK build.
No host installation or login selection is performed by this change. Logout accepts the
source long/short flags --logout/-l, --halt/-h, --reboot/-r, --suspend/-s, --hibernate/-i,
--hybrid-sleep/-b, --switch-user/-u, --fast/-f and --version/-V, plus help. Without an action it
asks for the manager dialog; fast disables session saving and does not bypass authorization or
set the save-protocol fast bit. Information requests require neither display nor bus. Conflicting,
duplicate and unknown options reject before connecting instead of relying on upstream's silent
action precedence. Replies report accepted requests, not fabricated final power success.

Application Autostart is available in the settings dashboard and through
hexface-session-settings --autostart. Its observation model reuses SM09 precedence and command
validation. It shows the effective entry and event, supports new/edit/enable/disable/remove, and
writes only the selected user's autostart directory. System launchers are copied to user
overrides; removing one masks lower entries with Hidden=true. Unrelated keys, localized names,
comments and groups survive field edits, and system bytes stay unchanged. Enabling a foreign
OnlyShowIn launcher adds the XFCE override; explicit current-desktop exclusions are removed while
other desktops' exclusions remain. Saving validates literal command metadata without launching it.

Autostart writes compare the exact observed source/override identity and bytes, pin directory/file
handles, reject symlinks/hard links/nonregular or excessive files, and require an owner-writable
user directory without group/other write access. A cooperative writer lease, unique private
temporary file, atomic rename and file/directory sync preserve the last complete publication.
Stale, removed, replaced or newly shadowed observations and held leases reject. Filename/field/
entry/scan bounds are explicit. This is not a kernel compare-and-swap against uncooperative
writers: a final external race can be reported after publication. A crashed writer's lease needs
explicit recovery. Unsupported/malformed launcher records are diagnosed, never silently rewritten.

Running Applications is available in the dashboard and through --clients. Its bounded SDK client
pins the current manager and observes registry identities, properties, priority and restart style.
The live view polls for changes, preserves typed edits when the selected observation is unchanged,
and clears changed/disappeared selections and termination confirmation. Manager replacement
requires reopening the editor. Edits apply only the two chosen preferences to the same path/ID/
transport generation and observed priority/style, preserving unrelated client metadata. Current
same-user credentials, idle state and fresh save-policy authorization qualify native editor RPCs;
ordinary client property setters retain their original unique-owner restriction.

Friendly termination is a separately confirmed operation. It sends D-Bus Stop or XSMP Die,
suppresses restart of the exact owned launch generation, grants the declared seven-second grace,
then reaps only actual owned Child handles or retires an unresponsive borrowed protocol peer.
Explicit force is available only for an owned startup/restore child. No saved or client-reported
PID grants force authority. RestartStyleHint is not silently rewritten; users edit it separately,
an intentional difference from the source editor's automatic reset. Individual termination needs
the existing system_actions opt-in. Completion/failure diagnostics remain visible, and stale or
replayed selections cannot target another application.

Native keyboard tests cover action choice, cancellation, fast intent, accessible update captions,
new/edit/toggle/remove, live client additions without losing typed edits, stale selection and
confirmed termination. Private CLI fixtures cover every admitted long/short flag, real manager
window creation and Escape, installation-help compatibility, current owned XSMP force authority,
foreign-process survival and the legacy native action-controls regression. All displays, buses,
XDG roots and installations are fixture-owned. No host logout, lock, switch, power action or
session rollout is performed. Tests add no implementation credit; hardware/security/upstream
comparison and the remaining rollout/preferences milestones keep their separate evidence gates.

### SM42–SM44: saved sessions, general settings and shared session UI

Saved Sessions is available in the settings dashboard and with
`hexface-session-settings --saved` (or `hextk-desktop-session --session-preferences --saved`).
It shows the admitted store, names, last access, application counts and bounded PNG previews.
A blank save name uses the current session name. Save requests track their manager generation
until durable storage succeeds or failure is reported. Selecting a record for next login
publishes only the typed session-name preference after fresh policy and store comparison.

Removal first names the selected record or every displayed record, then requires confirmation.
Selection changes, cancellation and reload clear that intent. The manager checks current user
credentials and policy, and compares the entire observed catalog under the private store lease.
A batch changes only the owned manifest with one revision and atomic publication. Original
imports, unrelated cache files and lifecycle receipts survive. The editor never executes stored
DiscardCommand metadata. Symlinked or replaced paths, stale observations and held writer leases
fail without a partial batch. This intentionally avoids upstream's broad cache-directory clearing.

Session and Startup is available in the dashboard and through `--general`. Its typed controls
cover save-on-exit, session chooser, GNOME/KDE compatibility, assistive startup and lock-before-sleep.
Apply/reset affect one property and independently read back the result. Fresh manager policy,
Xfconf locks, kiosk permission and revision comparison fence every change. Unknown controls,
remote TCP transport and legacy logout prompting remain explicitly unavailable. Capability labels
distinguish a saved next-login preference from a running or missing optional service. Concurrent
policy/settings changes prompt reload without overwriting a draft. Xfconf provides no atomic
compare-and-swap across external writers: a final publication race can require reload after a
write has applied, and the UI reports that uncertainty.

All seven session forms share the application settings navigation/accessibility adapter and
bounded output-aware DialogFollower jobs: chooser, logout, end confirmation, autostart, running
applications, saved sessions and general settings. Outer scrolling keeps actions reachable on
small workareas. Tab/Shift+Tab reveal focused controls; names and label relations follow visible
context, and previews carry descriptions. Native backing scale and input remain SDK-owned.
PNG metadata is decoded once into sRGB working pixels; session views cache no display-converted
preview. Display profile changes therefore use the existing single compositor ICC stage, and
SDK generation checks retire stale scale-bound rendering. No native login or system package is
installed by these editor changes. Testing contributes no implementation percentage.

## Managed native session and capability inventory (SM45–SM46)

Managed installation now writes explicit native and retained X11 session entries,
manager/settings/logout aliases, and an ownership receipt. The initial selected
backend remains retained. Select the next-login backend with
`hextk-desktop-session --select-session-backend native --prefix PREFIX --config FILE`;
use `retained` to restore the retained selection. A native login creates a missing
private session profile without replacing an existing profile. Display managers
must be configured to discover the installed session-entry directory.

A cooperative installation/session lease blocks install, selection and uninstall
while a managed manager is running. The native child holds its own lease.
Foreign or redirected targets and changed installed images/aliases reject before
replacement. A returned install failure rolls back the desktop and session
overlay together. Uninstall preserves user preferences, native session profiles,
saved sessions and user-modified retained-session XML. These are cooperative
ownership transactions, not crash-atomic filesystem snapshots; interrupted
transactions may require recovery of the retained backup/temporary files.

`--session-capabilities` prints the typed configuration manifest without opening
a display, connecting to D-Bus, creating stores or launching services.
`--session-manager-capabilities` queries the pinned current manager owner. The
native `GetCapabilities` method and General Settings use the same inventory:
implemented support, configured enablement and current availability remain
separate. Optional services and kiosk policy are refreshed for observation;
actions still recheck their authorities when requested. Unknown helpers cannot
advertise support. Wayland startup, BSD privileged fallback, TCP ICE and GTK
modules are explicitly unsupported. Capability queries never dispatch a power,
lock, switch-user or update action.

The completed Linux/X11 contract inventory does not claim full upstream
behavioral equivalence or physical-hardware/release qualification. The latest
scoped evidence is in
`reports/hexface-session-deployment-capabilities-audit.json`. No host login or
managed-default selection is changed by building or running the acceptance
fixtures.
