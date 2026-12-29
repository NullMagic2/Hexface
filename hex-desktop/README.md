# Hex-desktop

Hex-desktop is Hexface's independent Rust desktop component, built against the installed
HexTk development package. It owns desktop surfaces and compatible desktop commands.
The complete managed desktop/session uses X11. The standalone native Wayland component uses admitted layer-shell compositors; its current support and limits are documented in [WAYLAND_COLOR.md](WAYLAND_COLOR.md) and the capability manifest.

## Outputs

Desktop identities combine the selected X screen, native output identity and connector name.
Enumeration positions are used only to interpret legacy configuration. Live reconciliation
preserves surviving windows and places them with the SDK's exact scale and physical bounds.
Outputs with the same logical origin form a mirror set: primary wins, then largest logical
area, with a stable identity tie break. Monitor changes retire open menus and queued callbacks.
With no active outputs, the process retains its desktop-manager lease and bus name, removes
its own root window identity and waits for reconnection.

The installed SDK rejects RandR's zero legacy screen-size records when every output is off.
Only that case uses the existing Rust RandR observer to qualify zero active CRTCs. Servers
without RandR retain the SDK's selected-screen fallback. No installed SDK files are patched.

## Session lifetime

Hex-desktop registers its desktop role with the native Hexface session manager using the
existing typed session properties and installed-SDK D-Bus transport. The client publishes
desktop priority 35, an absolute restart command and immediate-restart intent, and checks
property readback. Every call and session message is tied to the current unique manager owner
and returned client path. Manager replacement retires the old receipt before reconnecting.
Foreign or unavailable session managers remain authoritative; registration failure is diagnostic.
This native D-Bus client does not implement an XSMP client or take over an existing ICE manager.

Reload retains the session client and desktop windows while retiring menu callbacks and the
previous configuration worker generation. Explicit quit and duration expiry change restart
intent to normal before unregistering. Session `Stop` and SIGHUP/SIGINT/SIGTERM retain the
source's immediate-restart intent. An unexpected process loss cannot rewrite that intent;
actual respawn remains the native session supervisor's decision and requires owned provenance.

Shutdown cancels queued work, joins the configuration and session workers, retires owned
sources/windows/root identity and publishes one final stopped state. An in-flight backend call
may complete before the worker joins; the terminal state is published after that join. The SDK
has no POSIX process-signal adapter, so `signals.rs` contains a small isolated system-runtime
FFI boundary for installing/restoring handlers. Its handler only stores a lock-free atomic
signal number; native UI and cleanup run on the caller thread. No Cargo dependency was added.

## Configuration

The `xfce4-desktop` channel uses the existing Rust Xfconf client over installed-SDK D-Bus.
A worker reads typed properties and live locks without blocking the UI. Defaults remain
observations, not implicit writes. Optional or delegated widget defaults remain unset until
explicitly configured; their consuming library/feature still needs its own qualification.
Unsupported keys are preserved and reported. Invalid values retain the previous valid
observation or the source default and produce a diagnostic.

Legacy `/backdrop/screenN/monitorN/` properties migrate into named monitor/workspace paths.
Migration converts 16-bit colors to RGBA, maps `image-path` and `image-show`, and fixes the
source's renamed bundled wallpaper paths. Existing destination values win. Locked, failed,
concurrently edited or disconnected-monitor migrations retain recoverable legacy data and
leave the migration version unfinished. Successful destinations are read back before cleanup.
Reconnection retries incomplete migrations. Xfconf supplies no multi-property transaction or
compare-and-swap: a concurrent edit can still occur after the final check, and a failure can
leave a completed prefix of a migration or multi-output wallpaper update.

Explicit channel values currently drive native menu visibility, file-icon visibility/size,
tooltips/custom font size, and the current wallpaper/manual-next command. Wallpaper writes
check the observed owner, current value and live lock, then require readback. The live file model, metadata, thumbnails, visibility, grid and saved positions now use XD17–XD25. Full file/device actions and menu-tree parity remain their own milestone contracts. These settings are stored and validated without
claiming their future consuming feature is implemented.

## Workspace backgrounds

Backdrop keys combine the selected screen, admitted monitor name and a live workspace number.
Single-workspace mode uses the configured number while that workspace exists, then falls back
to the group's active workspace or lowest live number. Removing a workspace preserves the
configured number, so recreating it restores the user's selection. An empty admitted group has
no backdrop key and clears previous images; it also defers legacy configuration migration.
Monitor renaming uses the new monitor's namespace instead of a previous decoded image.

On the current X11 backend, all outputs on the selected screen share its EWMH workspace group.
Absent WM metadata retains the SDK's single-workspace fallback. Typed malformed or changing
metadata is diagnostic and clears selection until a consistent observation returns. Workspace
changes retire menus and queued callbacks before repainting. Native window IDs remain stable
when only workspace selection changes. Native Wayland workspace groups remain separate contracts.

The bounded `scales.hex-desktop.json` native action profile remains the fallback for actions
without an explicit Xfconf override. `scales.json` remains the separate exact-scale profile;
the desktop does not rewrite it. See the [milestone report](../milestones/hex-desktop-milestones.html).


## Background rendering

Explicit source color modes select solid RGBA, horizontal or vertical gradient, or transparent.
Colors are admitted finite sRGB working values. Solid retains alpha; transparent clears previous
background imagery. As upstream's RGB24 gradient canvases do, gradients ignore supplied alpha.
Coordinates use `position / axis_length`, so the final pixel approaches the second endpoint.
Exact sRGB linear-light interpolation and deterministic nearest quantization intentionally replace
upstream's approximate fast-pow and seeded random dithering. Gradients use a one-physical-pixel
strip; native SDK filtering can differ by one 8-bit channel step. The native preference color is
the fallback when no explicit source color mode exists.

Image modes are none, centered, tiled, stretched, scaled (fit) and zoomed (fill). A checked solver
uses physical bounds, source-style truncation and signed centering. JPEG/PNG embedded orientation
is applied before geometry, including all eight reflections/rotations. None skips source-file
I/O. Centered/tiled images use nearest samples; a small tile is one repeating texture with an
exact physical period. Other modes use encoded-source bilinear filtering. Large images use
independent bounded source crops with neighbor guards and destination clips, so the installed
renderer's per-draw texel cap does not downsample wallpapers or leave crop seams. Native Fixed
and DrawingArea widgets keep these layers behind desktop icons. Output resizing and exact
fractional scale changes recompute placement while retaining the desktop window.

Source reads/decoded rasters obey the installed codec's 16 MiB bounds. Geometry admits at most
16384 pixels per edge and 64 million output pixels. The image cache is bounded to 128 MiB/128 entries; gradient strips have a separate 128-entry,
128 MiB admission limit. Active unique image/gradient resources are bounded to 256 MiB and image layers to 4096 per output.
Decoded images stay working resources; the SDK owns the final output-profile conversion.
No output-sized wallpaper precomposition buffer or extra Cargo dependency is introduced.
Malformed resources, budget excess and native draw failures are diagnostic. Source file reads,
decode and orientation now run in the asynchronous pipeline below. Native Wayland remains a
separate milestone. These implementation percentages exclude testing.


## Spanning and image generations

The first source-enumerated monitor controls spanning when its selected workspace's image style
is 6. Its property prefix supplies the image and colors to every output, including when that
monitor is hidden by a mirror representative. The initial native controller identity is pinned
through enumeration and primary changes; removal elects the first remaining source monitor.
This explicit stability policy avoids changing wallpaper ownership merely by reordering outputs.

One checked physical desktop union includes gaps and negative origins, without applying any
output scale to that union. Spanning uses source zoom/fill geometry; every output clips its own
portion of the same image generation. Source color gradients share the same canvas and crops.
Each output then uses its own exact scale and SDK final color conversion. Mirrored outputs retain
the existing representative policy. An over-budget union is refused explicitly.

A single joined worker owns bounded image reads, installed-SDK decoding, orientation and the
128 MiB image cache. The UI submits immutable requests and builds native layers only after a
complete result arrives. Supported signatures are PNG, JPEG, GIF (first frame), XPM, SVG and
GdkPixdata. WebP, BMP, TIFF and HEIF are reported as unsupported installed capabilities; no
GdkPixbuf module or C binding is loaded. Stable decode failures publish the configured color
canvas and a per-output diagnostic in status and stderr. Cancellation publishes no replacement.
Manual-next validates on that same worker while the native main loop remains responsive.

Filesystem observation is separate from decoding and polls only current image paths every
100 ms on the worker. Device/inode, size, mtime and ctime revisions detect atomic replacements,
in-place edits with restored mtimes, deletion and recreation. Nonblocking open and regular-file
checks prevent a replaced FIFO from blocking the worker. Reads check cancellation between
64 KiB chunks, and file-handle/path revision checks bracket decoding. Changed revisions retry;
prior cache revisions, including failures, are retired. The installed SDK has no mid-codec
cancellation API: a bounded codec call must return before the worker can finish cancellation.

There is one running job, one newest pending request and one completion slot. Settings,
workspace selection, controller identity, output geometry/scale and reload change the request
receipt. File changes invalidate its generation. A final receipt guard covers UI publication,
so even an already-delivered result cannot replace a newer request. Pending work retains the
last valid surface; a current failed decode replaces only its image with the current color
canvas. Shutdown cancels requests and joins the worker before terminal cleanup can complete.
The status records desired/published generations, pending state, cancellation/invalidation
counts, codec capabilities and per-output image revisions/errors. No worker writes UI or status
files after retirement. Native Wayland and external wallpaper publication remain their own
milestones; cycling is described below.

## Wallpaper cycling

Each admitted output/workspace prefix owns a cycling state. A spanning prefix owns one state
shared by all of its viewports. The bounded native action-profile list remains an explicit,
ordered fallback; an explicit Xfconf image selects discovery from its parent directory.
Directory discovery runs on a joined worker and refreshes every 500 ms. It admits installed
PNG/JPEG/GIF/XPM/SVG/GdkPixdata signatures and filename MIME hints, as the source uses MIME
qualification rather than fully decoding every member. Full decoding and revision validation
happen before publishing a selected file. Unsupported codecs and non-images remain ineligible.
UTF-8 names without control characters are required. A scan admits at most 8192 directory
entries, 512 candidates, 1 MiB of names and a two-second enumeration budget; collation has
separate bounded token counts. A refused or replaced directory yields a diagnostic rather
than a truncated, order-dependent candidate list. Replacements during enumeration are rejected.

Sequential order gives dots their source filename precedence and compares ASCII digit runs
numerically, including the source leading-zero tie. Text chunks use the installed SDK's locale
collation through its public column model; equivalent locale keys have a stable literal tie.
Fixed C.UTF-8 fixtures were independently compared with the installed GLib filename-key API.
Empty directories do nothing. A removed current file selects the first surviving candidate;
add/remove/rename observations update candidate paths and file revisions. Inode identity keeps
random history attached to surviving files. Newly admitted files enter the unused set.

Random cycling keeps explicit used/unused identities and a generator seeded once per cycling
state. It finishes a round, recycles the used set and excludes the actual current path whenever
another candidate exists. The frozen source compares changing list indices and leaves its last
unused item in place; Rust intentionally fixes that last-item stall and enforces the intended
no-immediate-repeat behavior. A single candidate is a no-op. Disabling clears the catalog/round;
switching to sequential clears random history and uses sorted source order. Chronological mode
always takes precedence over random selection and maps the local hour to the first 24 sorted
images with `floor(hour * min(image_count, 24) / 24)`.

Seconds, minutes and hours use monotonic deadlines with timer values 0–65535. Zero stops
scheduled changes while manual next remains enabled. Startup arms one change after one second
per activation/reconfiguration; an internally published filename does not rearm it. Chronological
mode also begins after one second and then follows local hour changes. Hourly and daily modes
observe local calendar buckets rather than assuming every hour/day has a fixed UTC duration.
Clock steps and DST transitions coalesce to one current-calendar selection. Existing Hexface
resume observation accounts for suspended time in interval deadlines without replaying a backlog;
wall-clock changes alone do not advance interval schedules. Local timezone rules come from the
installed SDK and are refreshed on discontinuity/resume and at most every 30 seconds otherwise.
The source INT settings binding and UINT runtime period binding are both admitted. Image-none,
disabled groups, absent images and unavailable catalogs cannot advance.

Manual and scheduled changes use the same checked publication path. It reobserves workspace
and output geometry/scale, validates the selected file revision off-thread, and requires a
current catalog receipt. Xfconf publication checks owner, lock, expected current image and
scheduling/single-workspace preconditions, then requires readback. Cancellation retires a queued
write before it is issued; a backend call already in flight may still complete. Xfconf has no
atomic multi-property compare-and-swap, so these checks remain cooperative. The native fallback
profile similarly requires unchanged durable input before atomic replacement. Random state is
committed only after successful publication. A failed attempt keeps the previous image/round
and is diagnostic. Disabling, changing workspace/output membership, reload and shutdown retire
stale schedules; shutdown joins the catalog and resume workers before terminal publication.
Successful primary wallpaper installs, including automatic cycling, also feed XD16 publication.


## Root wallpaper and user background publication

After a current primary wallpaper is installed, a newest-only worker publishes the compatible
`_XROOTPMAP_ID` PIXMAP, root background pixmap and NUL-terminated STRING filename property.
The frozen source starts its filename monitor index at -1, so the first monitor uses
`XFDESKTOP_IMAGE_FILE_-1`, the second uses suffix 0, and so on. Hidden/non-primary outputs
never provide an independent publication. With no server-designated primary, the installed
SDK uses the first monitor, matching GDK; with no desktops, owned publication is cleared. Secondary-only changes do not republish an unchanged
primary. Spanning publishes the complete shared canvas, matching the source surface scope.
Removing or failing to decode an image removes its filename observation while retaining the
successfully rendered color canvas. No desktop icons or foreign windows are captured.

Compatibility pixels are opaque sRGB working content, composed on black for transparent
regions; they are separate from the installed SDK's per-output encoded desktop surfaces.
Colors/gradients, image placement, alpha, embedded source profiles and physical sizes use the
same qualified content. The worker composes at most the existing 64-million-pixel canvas limit
(256 MiB), uploads bounded scanline chunks outside the server grab and retains two alternating
owned pixmap IDs. No extra Cargo dependency, toolkit source patch or application C binding is
introduced. The existing SDK-authenticated Rust X11 adapter supplies missing pixmap operations.

A short server grab checks both desktop-manager selections and a loader receipt before root
commit. The receipt shares the image worker's invalidation lock. On primary removal or normal
shutdown, cleanup compares the owned marker, current pixmap and individual filename bytes;
a lost selection or replacement property prevents clearing successor state. Only this client's
pixmaps are freed. Shutdown retires image receipts and joins publication before releasing
selections or publishing terminal status.

Optional AccountsService uses the installed SDK's typed system-bus client on that worker.
`FindUserById` resolves the process UID observed through `/proc/self`, avoiding an untrusted
username environment variable. This is the UID equivalent of upstream `FindUserByName`.
The returned user path and unique service owner qualify the vendor extension's
`org.freedesktop.DBus.Properties.Set("org.freedesktop.DisplayManager.AccountsService",
"BackgroundFile", variant<string>)`; removal sends an empty string. Method replies and types
are checked, each call has a 400 ms deadline, and owner/desktop/receipt guards run between
steps. The SDK's connect/authentication boundary runs off-thread; its native connect syscall
has no cancellable deadline. An already issued Set may finish after cancellation, and its
acknowledgement is not a claim that a display manager applied the file. Missing service,
denial, malformed replies and timeouts remain optional diagnostics under
`wallpaper_publication.accounts`; root publication has its own status. Neither failure stops
the visible desktop, and optional user requests do not depend on root-pixmap success.


## Live file icons and presentation

XD17–XD19 use one joined observer with a newest configuration and snapshot slot. Directory
resolution, creation, enumeration and file metadata run off the UI thread. An explicit desktop
preference wins over `user-dirs.dirs`; `$HOME`/`${HOME}` quoted paths are parsed literally,
without a shell. Missing directories are created and diagnosed; a regular file at that path,
permission failures, replacement during enumeration and exceeded limits produce explicit
errors and retire stale file observations. The worker re-resolves XDG changes, sees renames,
create/delete/attribute bursts and removed/recreated directories, and stops before terminal
status. Disabling file-icon mode pauses observation. No arbitrary directory-event API exists
in the installed SDK, so this is a 200 ms polling observer that reconciles complete snapshots,
not a claim of inotify delivery or a log of every intermediate event.

A model record keeps its literal path/percent-encoded URI separately from its display name.
Non-UTF-8/control filenames retain distinct byte identities and sanitized labels. Stable record
IDs survive unambiguous inode renames; overwritten destinations reconcile once and hard links
retain distinct path records. Directory/file revisions and bounded image dependencies invalidate
cached metadata. Shared MIME database changes also invalidate cached types. Enumeration admits
512 regular-directory entries and 1 MiB of names within a three-second observation budget; a
refused snapshot is never an arbitrary truncated prefix. Custom art uses at most 2 MiB encoded,
4 MiB decoded per file and 128 MiB each for the active observation and cache. Native filesystem,
SDK MIME/volume and decoder calls have cooperative cancellation boundaries.

The pure visibility policy covers dotfiles, backup names, `.hidden`, launcher `Hidden`,
`OnlyShowIn` and `NotShowIn` with source XFCE membership. As upstream does for desktop files,
`NoDisplay` is not a desktop-file visibility filter. Separate switches gate home/filesystem/
trash and network/removable/fixed/unknown device inventories, including source mount-only
exceptions and ignored gphoto2/mtp/cdda schemes. Missing availability stays explicit. SDK
places discovery supplies read-only native mount/volume observations; attributes absent from
that SDK inventory stay unknown rather than implying an authorization or device capability.
XD41–XD44 now supply typed special/trash/device behavior and qualified operations.

Unassigned icons belong to the primary desktop; URI-keyed connector hints may assign another
admitted monitor. Primary-only mode overrides that placement without erasing the hint. Missing
connectors temporarily fall back to the current primary, and reconnect restores the retained
assignment. Hidden records remain in the model and arranging visible files preserves hidden
ordering hints. Source grids, position import, monitor matching and legacy migration are described below. Surviving unchanged cells are reused when the UI reconciles a batch.

Metadata presentation uses installed SDK MIME, image codecs, locale sorting and icon/theme
services. Localized `.desktop` Name/Comment text, type icons, bounded absolute custom icons,
standard folder art, symlink/unreadable/read-only emblems and current size/time/link tooltips
remain decorative. They never select a launch target or grant trust/execution permission.
Missing/invalid art retains themed fallbacks. Up to four visual emblems occupy icon corners;
the full bounded metadata list remains in diagnostic state. Logical icon dimensions retain
source pixels for fractional-DPI rendering. Live theme selection and installed-theme rescans
invalidate presentation; transparency keeps decoration layers over the wallpaper.

Optional native hints live beside the action profile in `scales.hex-desktop.metadata.json`
(for a `scales.json` display configuration), for example:

```json
{"version":1,"items":{"file:///home/user/Desktop/file.txt":{"emblems":["emblem-favorite"],"monitor":"DP-1"}}}
```

The 256 KiB schema permits 1024 URI records, eight emblem names per record and bounded monitor
names. Bad replacements retain the previous complete hints and report a diagnostic; removing
an entry removes its decorations. This is Hexface's native hint format. Importing GVfs binary
metadata trees/journals is not implemented, and the GVfs metadata D-Bus writer interface is
not presented as a read API. Native
model and visible-icon diagnostics expose record IDs, URIs, labels, emblems, resolved icon
names, current tooltip policy, monitor assignments and observation errors independently.


## Thumbnail previews

XD20 negotiates the standard `org.freedesktop.thumbnails.Thumbnailer1` service on the file
worker, including supported URI/MIME pairs, actual advertised flavors and schedulers.
Requests debounce for 300 ms and batch at most 32 files. Every delivery must match the
current unique service owner, exact interface/path, an active unreused handle, a requested
URI and the current file/link-target revision. Owner replacement, revision changes and
removed requests retire receipts and dequeue work. Zero/reused handles disable that owner
until replacement; missing services and malformed results keep the ordinary themed icon.

Ready images use the standard MD5-of-URI filename in the current thumbnail cache, with the
source legacy `$HOME/.thumbnails` fallback when the modern entry is absent. PNG dimensions,
encoded/decoded budgets, optional URI/mtime metadata and cache/link-target revisions are
checked before publication. Removed files use bounded `Cache1.Delete` requests; Hex-desktop
never directly unlinks another producer's cache entries. Preview changes retire the old
client, and shutdown dequeues owned pending work. Each bus call has a 400 ms deadline;
issued native connection/codec/filesystem calls have cooperative cancellation boundaries.
This service produces previews only, without granting file execution or device authority.

## Icon grid and saved positions

XD21 uses logical workareas reported by the native WM, intersected with each output.
Checked icon/font metrics, measured label height and source gravity bits determine the
row/column grid, distributed spacing and cell traversal. All eight gravity values are
supported. Saved valid cells have precedence; collisions and new files use deterministic
free cells. Out-of-range saved preferences survive temporary small workareas. Live scale,
font, workarea and output changes recompute placement without moving the desktop surface.

When a workarea cannot hold the inventory, additional scroll pages retain every admitted
item. The icon layer clips drawing to the workarea in the desktop window so wallpaper
updates remain visible. Wheel/smooth scrolling reaches the overflow; Shift-wheel scrolls
horizontally when even one full cell exceeds the workarea width. These runtime overflow
pages extend the source grid and do not invent out-of-range persistent source coordinates.
The layout admits 1024 unique records, workareas up to 32768 logical units per edge and
bounded 4096-unit cells. A zero-area output has no displayed grid until usable space returns.

XD22 reads and writes `$XDG_CONFIG_HOME/xfce4/desktop/icons.screenN.yaml`. Its bounded Rust
schema supports the source-emitted block YAML, flow collections, quoted identities, monitor
geometry, row/column positions and optional unsigned `last_seen` values. Duplicate keys,
invalid coordinates, unknown fields, aliases/tags and unsupported YAML constructs are
refused explicitly. This is a schema parser, not a general YAML library. The frozen upstream
parsing/saving programs are harnesses accepting input paths; independent fixtures exercise
the recorded source schema rather than claiming upstream supplied fixture files.

A joined worker coalesces changes for one second and flushes its latest queued layout on
shutdown. Saves use pinned no-follow parent handles, an exclusive cooperative writer lease,
a private file, exact preimage checks, file sync and atomic rename. Returned precommit errors
preserve the prior file. Rename is the commit point: later directory-sync or receipt-metadata
failures report a committed result with a warning, never a false rollback. The lease and
preimage checks cannot exclude an uncooperative writer in the final check-to-rename gap.
Malformed, redirected, held or concurrently changed targets become read-only diagnostics;
explicit reload retries after the user corrects the target. A foreign lease is left alone until
it is a minute old; a program that died left that one, and it is removed.

Both logins show one arrangement. X11 and Wayland name the same monitor differently, so a list
whose monitors are all absent is shown on the connected screen of the same shape and role, or
else on the primary one. A list naming a connected screen counts first when two icons want the
same cell. A move by hand records every icon that is not at its saved cell, and a renamed file
keeps its place in both logins. **Arrange desktop icons** forgets all of these places, also the
one that a file shares with Ubuntu Desktop.

Monitor assignment and migration use XD23 below. Arrange/restart and pointer selection are
implemented; XD26–XD28 add configurable activation, keyboard actions and context menus.
Interactive drag placement and data transfer remain XD29–XD32. Testing contributes no implementation percentage.


## Layout assignment, legacy import and recovery

XD23 gives every live output at most one saved layout and reserves exact live monitor
identities before considering geometry candidates. A unique identity wins; otherwise a unique
width/height match, then a unique full geometry match, can be adopted. Ambiguous candidates
are ordered by source level and stable document order. The native chooser shows their monitor
names and saved-position counts. It can select an existing layout or create a new one. Cancel
keeps a temporary layout without changing any candidate; topology change or explicit reload
can ask again. This intentionally replaces upstream's silent auto-assignment on cancellation.
The explicit `always-auto-assign-layouts` preference still admits deterministic auto-assignment.
Chooser responses recheck the monitor, candidate contents and exclusive assignment before saving.

Legacy rc files are imported on a joined worker only when no modern candidate matches.
Normal dimensional filenames and the 4.18 sixteen-unit margin variant compete by modification
time; the old screen filename and bounded same-directory `latest` alias are fallbacks. The
selected X screen is used instead of the source migration's hard-coded screen zero. Source
floating-point slot metrics partition the union of workareas into monitor-local cells. Negative
origins are normalized before that mapping. Unknown/out-of-monitor cells are retained in the
untouched original, rather than written into another monitor's layout. Malformed or foreign/
redirected files are diagnosed and defer migration. Only owned user configuration is admitted;
system/foreign resource directories are not imported. A saved modern monitor identity makes
migration restart-safe without rewriting the separate legacy Xfconf marker list.

Source local paths are the canonical position keys. Nonlocal identities retain their URIs;
Hexface's earlier URI keys remain readable as aliases. Display names never select a file target.
Malformed owned YAML gets a private synced `icons.screenN.invalid-….yaml` backup. The original
stays intact and read-only until the user chooses Reset. Reset compares the original preimage
again and refuses a concurrent replacement. Cancel and failed recovery preserve the input and
backup. Position writes retain the cooperative transaction and durability limits described above.

## Icon modes and pointer selection

XD24 separates none, file and minimized-window managers. Window observation runs on its own
joined worker with bounded X11 calls and 250 ms complete snapshots. It filters skip-tasklist,
non-minimized, inactive-workspace and off-output clients; pinned windows follow the active
workspace. A source-style monitor override supersedes geometry while its output exists and
retires on output loss. Overrides and window cells are runtime state, separate from file YAML.
Destroyed/reused client identities and mode replacement retire selection and queued requests.
The public model admits monitor overrides for later cross-output drag placement; that drag
interaction remains XD29.

Titles, class hints, geometry and bounded ARGB window icons come from the current client.
Window icon properties are read in SDK-sized chunks; malformed/over-budget art keeps a generic
icon. Pixel conversion runs off the UI thread, and decoded images remain working-color assets.
Restore and Close go through current WM authority, with mode/output/receipt and fresh task
checks before dispatch. Restore uses the installed SDK multi-press controller; a narrow window
context menu supplies Restore/Close. XD26–XD28 extend this with configured activation, keyboard
input and current-selection context menus. An issued WM request is not a claim that the
application accepted it; unrelated window IDs cannot be made atomic with X11 request delivery.

XD25 maintains selection by stable model IDs, with source row-major Shift ranges independent
of gravity traversal. Ctrl adds a new item and toggles a selected item on release. Background
rubber bands support additive selection and shrinking; an icon drag is recognized separately
without moving or activating it. Logical cell hit regions and the workarea clip qualify input.
The native windowless overlay displays the band and selected backgrounds at the current exact
scale. Selection changes expose one newest immutable notification and a serial, rather than an
unbounded event history. Window mode uses single selection and file mode uses multiple selection.

Removed items, changed layout geometry, menu opening, focus/grab loss, release outside the usable
area, scroll and mode replacement cancel stale gestures. This selection layer performs no file
operation. Exact source icon/text ink-region differential qualification, accessibility selection,
and drag-and-drop remain separate UI/release work; complete cell hit regions
are the declared native interaction policy.

## Activation, keyboard and context menus

XD26 uses the installed SDK multipress controller for configured single/double clicks.
Only current, unmodified, non-drag selection receipts activate; repeat clicks and retired
identities do not launch a second request. Native label attributes underline hovered names
when the single-click hover preference is enabled, without interpreting filenames as markup.

XD27 shares a typed capability registry with menus. Source grid traversal, Home/End ranges,
Ctrl/Shift selection, select-all, cursor toggle and Escape operate on stable IDs. Committed
SDK IM text performs bounded Unicode prefix search with a 1500 ms inactivity timeout.
The installed accelerator scanner reads live, bounded `xfce4/desktop/accels.scm` overrides.
Home opening works independently of Home-icon visibility; Ctrl-H publishes a guarded Xfconf
edit. Future creation, clipboard, rename, properties and trash actions stay unavailable until
their separate file-operation contracts are implemented.

XD28 chooses file/window/background context or a secondary window list from pointer,
keyboard and remote requests. One popup captures its output, selected identities and literal
file receipts. It suspends desktop input while open, retires stale targets and returns focus
to the current desktop surface on dismissal. Existing logical popup placement and native
SDK grabs retain the target output's exact scale.

The activation client is a partial implementation of XD33/XD34. Its joined worker uses
qualified unique-owner `org.xfce.FileManager` DisplayFolder and LaunchFiles calls, literal
URIs, source display/startup context and file parent working directories. Queues, calls and
receipts are bounded. Missing services, denial, malformed completion, timeout and changed
owners/targets produce visible failure or uncertainty; an issued operation is never blindly
retried. The delegated file manager owns MIME/executable trust and dialogs. Full source
classification/fallbacks and remaining file-service operations are still separate work.

Public source, binary, report and build paths use `hex-desktop`; Rust identifiers use
`hex_desktop`. Existing action profiles and metadata retain a read-only old-name fallback
when the new path is absent. All new writes use the new name. Frozen upstream source and
standard Xfce protocol identities retain their compatibility names.

## Drag and drop

XD29–XD31 use installed public HexTk drag contexts, native selection transport, menus and
X11 operations. Stable source IDs, file stamps and group offsets qualify each placement;
occupied cells or out-of-grid groups reject the whole move. Groups must come from one
visible overflow page. A native metadata monitor pin remains authoritative. File placements
move to the destination's assigned YAML layout and acknowledge success after the existing
transactional position writer confirms the save. Window-icon placements use live window
identity and monitor ownership; they are not persisted as permanent window identities.
Leaving one output preserves the source drag; output retirement, mode changes and stale
receipts cancel it. Accepted saves may finish cooperatively during later reconfiguration.

Literal local `file:` URI lists are bounded to 512 entries and 1 MiB. Source offers, effective
kernel permissions, same filesystem, self/descendant paths, writable source parents and trash
constraints determine Copy/Move/Link/Ask. Mounted local directories use directory policy;
unmounted device discovery and mounting are supplied by XD42–XD43. Executable drops delegate trust and
execution to the file manager. Ask rechecks selection ownership, supported actions and file
receipts after the user chooses. Root desktop drops are suspended while an ordinary desktop
menu or layout chooser owns interaction. The X11 adapter reads the source action list because
the installed SDK's foreign context exposes only the suggested action. It also supplies typed
Private status and post-Ask completion through public native APIs. No SDK files are patched.

The typed backend client pins the current unique owner and sends exactly one CopyTo,
MoveInto, LinkInto, Execute or MoveToTrash call with literal URI arrays, display and source
event time. Backend admission acknowledges the request, not completed filesystem I/O.
Timeouts, malformed replies and owner loss are reported without retry. The external file
manager retains conflict, trust, progress, mount and operation policy. No source DELETE
conversion is requested: the move backend owns source deletion. This is a client contract,
not a Rust port of Thunar's file-operation engine.

XdndDirectSave0 negotiates a validated UTF-8 basename and a private staging URI inside the
chosen directory. `S` verifies the producer's bounded regular file; `F` requests the octet-stream
fallback; refusal or malformed status clears the negotiated property. Standalone octet-stream
drops are also accepted. Native INCR selection transport is bounded to 1 MiB and 35 seconds;
the whole receipt expires after 40 seconds. Stream writes run off the UI thread in 64 KiB
chunks. Sync and checked close precede atomic create-only publication; existing files are
never overwritten. Collision names are bounded, and cancellation/failure removes only this
receipt's staged file and empty private directory. Pinned directory/file descriptors reject
replaced parents and symlink results. Once publication succeeds, a later close/directory-sync
failure is a committed warning, not a false rollback. Shutdown cancels pending work and joins
the worker. Already-issued backend operations may complete; they cannot be undone by
retiring the desktop receipt. These local-only, bounded, staged rules are deliberate limits
relative to upstream; remote URI transfers and URL/launcher creation remain separate work.

## Launcher and URL editing

XD32 ports xfdesktop's external editor client. `/usr/bin/exo-desktop-item-edit` supplies
its launcher/link editor; `HEX_DESKTOP_LAUNCHER_EDITOR` can select another absolute,
executable, non-group/world-writable program with the same CLI contract. Rust qualifies
`--print-saved-uri` with a bounded two-second help probe, pins executable metadata, and
passes literal arguments without a shell. No GTK binding or editor source is imported.
Missing or incompatible editors produce visible unavailable results. This client is a
Rust port of the desktop integration, not a Rust port of Exo's editor UI.

Native `_NETSCAPE_URL` drops preserve bounded UTF-8 URL/title metadata and prefer that
format when a browser also offers a URI list. Link URLs require a valid absolute scheme;
malformed escapes, control characters, missing hosts and extra payload lines are refused.
Native completion acknowledges editor startup, matching upstream; saving, cancellation
and failure have separate editor receipts. Creating an entry never activates it. The
Create Launcher, Create URL Link and Edit Launcher menus use the same joined editor worker.

The helper receives a private staging directory or a copy of the selected entry. New
entries are checked for type, bounded regular-file contents and a saved URI confined to
that directory, then published through the create-only writer. Existing names receive
collision suffixes; newly created entries receive mode0600 without an executable bit.
The external editor owns fields, translations, comments and its dialogs. Editing preserves
its complete returned document and the original permission bits. A fresh original receipt
is required before atomic replacement, and an independent original-content backup remains
alongside the entry. POSIX rename is not compare-and-swap: an unrelated writer can still
race the last receipt check; the backup provides recovery. Extended attributes/trust
metadata are not copied onto a replacement, so activation may require fresh backend trust.

Each child has bounded output and a ten-minute editing deadline. Cancellation/reload/output
retirement terminates and waits for the owned child, cleans owned staging and retires queued
work. A child may have descendants outside that ownership; private staging and the final
publication receipt prevent a retired helper result from being published by Hexface. An
already committed entry remains committed if cancellation arrives later. Requested desktop
positions are recorded only in current, unoccupied admitted cells; failure to save a position
is reported separately from successful file creation. Direct drops onto folders create the
entry there without assigning a desktop cell.

## File-manager capabilities and activation

XD33/XD34 use typed installed-SDK D-Bus clients for FileManager1, org.xfce.FileManager,
org.xfce.Trash and source-selected org.xfce.Thunar methods. Open directories prefer
FileManager1.ShowFolders, batching folder groups. Definitively missing or unsupported
folder services can fall back to DisplayFolder, then the fixed preferred FileManager
launcher. Denial, malformed completion, timeout and owner loss do not trigger a second
operation. Reveal, Properties and Open With now have native menu/keyboard dispatch and
preserve current selected identities, literal filenames, display and event startup time.
Other operation clients remain gated by their separate creation/clipboard/trash UI contracts.

MIME classification uses installed SDK content-type lookup and bounded shared-MIME
inheritance. Effective kernel execute permission plus executable/shell-script MIME selects
Execute. Desktop entries use Execute with the literal Path working directory or the user's
Desktop fallback; regular MIME files use LaunchFiles with their parent directory. Launcher
Exec/URL fields, trust prompts, conflicts, progress and actual operation execution remain
backend-owned. No display label or entry command becomes a Hexface shell command. Source
method admission is recorded separately from completed I/O; unique-owner checks and accepted
prefix/uncertainty receipts preserve failures without blind retries.

The installed SDK's managed source can retain `Dragging` if release overtakes a pending
XDND status reply: its terminal path retires the grab before `drop()` refuses that pending
status. Native placement fixtures therefore qualify a settled, negotiated drop. Rapid-release
recovery remains an SDK timing limitation; successful scoped tests do not establish parity
for every source timing history. URL/editor receiving contracts do not replace that source
state machine.

## Chooser and properties dialogs

Open With and Set Default Application send the source's `open=true` chooser request,
with the default checkbox initially clear or selected respectively. They require one
current target and the qualified legacy service. A successful void response acknowledges
the dialog request; it does not establish that the user chose an application or saved a
default. Dialog cancellation and association persistence remain backend-owned. The desktop
never writes association files because a chooser request was acknowledged. The shared
settings editor separately protects its own association edits with readback and rollback.

Single-target Properties prefers the legacy interface; multiple targets, or absence of
that interface, use FileManager1. Only the selected service is qualified and owner-pinned.
Replacement of an unrelated service cannot veto a valid operation. Missing/denied/replaced
services and malformed or uncertain replies are reported without dispatching another
operation after issuance. Current path/URI/identity receipts remain mandatory.

## Creating files and renaming

The desktop supplies native filename prompts for folders, empty files and XDG templates.
Template discovery reads literal user-directory configuration without shell evaluation,
preserves a directory hierarchy and excludes hidden/backup/symlink entries. Discovery is
bounded to depth 8 and 2048 entries, with a default 256 files; a positive configured template
limit is capped at 512. The frozen source declares that preference without consuming it;
using it here is a native extension. Templates are regular files bounded to 64 MiB and copied
in 64 KiB chunks on a joined worker. Folder/empty-file defaults honor the kernel umask and
default ACLs; template copies preserve ordinary source mode bits. Creating a file never
executes its contents.

Suggested names use the source's numbered space suffix. The final create is atomic and
create-only: a raced collision reports failure and preserves the existing file. Pinned
parents and template receipts reject replacement, cancellation retires queued work and
owned prompts, and sync/close/publication failures remove only owned staging. A committed
creation remains committed if a later durability step or position save fails. Position
errors are recorded separately from file creation. General remote/VFS providers and
unbounded source directory behavior are outside this local bounded adapter.

F2 and Rename filter supported current directory entries, then delegate one RenameFile
or a source BulkRename request. Dialog naming, conflicts and actual rename remain backend
owned. Symlink rename receipts validate the link entry without following a broken or
retargeted destination. Backend admission is not a completed rename. File observation
retains stable inode identities and moves saved position keys from a preimage, including
batch swaps; unrelated saved destination keys reject the whole hint update. Read-only or
failed position publication is explicit and does not undo an admitted backend rename.

## Clipboard, transfer results and deletion

Copy and Cut publish immutable selected local entries through the installed SDK clipboard,
with `text/uri-list`, `UTF8_STRING` (literal local paths), and
`x-special/gnome-copied-files` (`copy`/`cut` header) representations. The copied-files parser
bounds data to 1 MiB and 512 distinct local URIs; it rejects NULs, malformed headers,
remote providers and path traversal. File representations recheck entry receipts, including
broken symlink entries. Cut opacity follows the owned offer and current model identities;
owner replacement restores normal opacity even when the new owner stalls target discovery.
Hexface does not request clipboard-manager persistence for cuts.

Ctrl+V and Shift+Insert paste into the desktop; Paste Into Folder uses the captured selected
writable directory. Retrieval is asynchronous and has a three-second UI request deadline.
A joined worker checks the clipboard owner again immediately before dispatch, along with
source/destination receipts and the current desktop generation. Explicit copy intent stays
CopyTo on the same filesystem; Cut uses MoveInto. CopyTo receives full target URI arrays;
MoveInto/LinkInto receive a destination directory. DND and paste share qualified dispatch
and distinguish admission, explicit service error and uncertain transport/owner outcomes.
No issued request is retried or redirected. A backend error can follow partial I/O; an
admitted void return also does not prove completed filesystem operations. Backend dialogs,
conflict/progress policy and cross-filesystem I/O remain file-manager-owned, as upstream.
Only an admitted local cut consumes its still-owned offer; failed paste keeps it, and an
external owner's clipboard is never cleared. Reload, mode/output retirement and shutdown
cancel pending work; an already issued request may still complete in the backend.

Delete/KP_Delete and Move to Trash ask first and then use the Trash. Shift+Delete/Shift+KP_Delete
asks first and then deletes for good. Both run in Hexface's own session process, whichever file
manager is installed. The configured Delete menu routes to UnlinkFiles, where the file manager
asks. Only eligible local file entries with writable parents are
admitted; Home, Filesystem, Trash and device icons cannot become deletion targets. For the
built-in icons (Home, Computer, Documents, Settings and Trash) the same keys, and Delete in
their menu, only turn off their `show-*` setting, which both logins honor. The Icons
section of Desktop Settings shows them again. They return to their former places. Broken
links refer to their entries, and stale/replaced selections reject. Missing or
denied Trash never falls back to permanent deletion. Trash icon
state/empty-trash and restore behavior remain their separate contracts.

## Special places and media

Home, Filesystem, Trash and media have semantic identities separate from their target URI.
They coexist with ordinary entries for the same location; model ids, saved position keys
and selection survive a volume acquiring or losing a mounted root. Earlier path/URI position
hints remain readable. Home/root metadata failures mark those locations unavailable rather
than turning them into ordinary files. Special/device icons cannot enter file deletion,
rename or clipboard mutation paths.

Trash counts use bounded user-owned local trash directories, including observed mounted
volumes. A pinned file-manager QueryTrash observes aggregate fullness. A disagreement leaves
the exact count unknown; denied/malformed/replaced-owner queries never assert an empty
aggregate. Live polling updates the empty/full icon and tooltip. Empty Trash is enabled only
for a full observed service, then rechecks the owner and fullness before delegating the
backend confirmation/I/O. Cancellation remains distinct from successful emptying; Hexface
never directly deletes the user's trash contents.

Media inventory uses typed, bounded UDisks2 ObjectManager snapshots on the system bus,
plus bounded kernel mount-table and user-mountable fstab observations. Unique UUIDs provide
persistent keys; ambiguous UUIDs retain distinct object identities. Block/device/drive/media
epoch receipts reject replacement. Mounted roots suppress duplicate mount-only observations.
Removable, fixed, network and unknown-type preferences filter presentation without erasing
retained identities. Missing optional services produce diagnostics independently of ordinary
files. Polling coalesces changes; it does not promise every native event history.

UDisks2 owns authorization and Mount/Unmount/Drive.Eject. Operations run on a joined worker,
with current capabilities, unique-owner checks and a 15-second request bound. An activation
mounts and opens exactly the verified returned/current root once; explicit Mount does not
open it. Denial, busy, disappearance, replacement, reload/output/mode retirement and uncertain
results never open a successor or retry an issued operation. Eject refuses mounted siblings
and reports a selected pre-eject unmount separately if the later drive operation fails.

User fstab entries use qualified root-owned /usr/bin/mount and /usr/bin/umount, literal
mount-point arguments after --, no shell or privilege fallback, bounded worker execution,
and post-operation fstab/kernel-state verification. The OS helper retains its normal user
permission policy. Other observed mount providers are open-only unless an operation authority
is available. General GVfs remote providers and encrypted-volume unlock UI remain separate
adapters. Progress/errors are native desktop notices; optional notification-daemon support is
explicitly disabled and cannot be mistaken for operation completion. Real hardware, polkit
agent interactions and the OS helper's actual mounting require separate deployment qualification.

## Trash and desktop menus

XD44–XD46 implement the desktop-facing Trash, applications and window-list policy. TrashChanged
has an empty body in the frozen XML. Only the current FileManager owner's signal invalidates the
cache; a new owner-qualified QueryTrash establishes aggregate fullness. Owner changes also
invalidate cached observations. If aggregate authority is lost, last-known artwork is retained with
an unavailable-state emblem; current count/fullness/owner stay unknown and cannot authorize emptying. EmptyTrash still rechecks owner/fullness and delegates confirmation
and filesystem effects to the backend. A successful request never fabricates a zero count.

Application inventories refresh off the UI thread using the shared bounded Rust XDG loader, forced
to Garcon's XFCE visibility environment. Blank no-icons desktops use the applications root; icon
context menus append an Applications submenu with separators and the configured icons. Hiding
applications leaves file context actions available. Missing menu data is explicit, and
`--no-default-features` disables the desktop applications backend. Catalog/tree revision and entry
membership are rechecked before launch; literal argv, working directory, display and the event's
startup timestamp survive dispatch. Application changes retire an open stale menu.

Window menus use stacking order and the discovered libxfce4windowing defaults: icons, workspace
names, workspace actions and all workspaces enabled; submenus, sticky-once and the urgent section
disabled. All seven preferences have live consumers. Empty workspaces remain visible, pinned
clients follow sticky policy, skip-pager/tasklist clients are omitted, and minimized/shaded/urgent
or active clients retain distinct captions/style. Native icons keep their source raster for DPI
scaling. Activation requests the selected workspace before the window. Workspace removal targets
the last workspace and requires a native Cancel/Remove confirmation. Fresh WM selection/self-proof,
capabilities, workspace topology and selected-client receipts fence every native action. One immutable window snapshot is shared by menu callbacks, action receipts exclude decorative
ARGB arrays, and each window raster is decoded once per popup. A 4096-item bound refuses oversized
menu graphs explicitly. Workers
are joined on exit and retired requests are never retried. EWMH issuance is not WM completion.

The [menu source baseline](../reports/hex-desktop-menu-baseline.json) pins Garcon 4.20.0 and
libxfce4windowing 4.20.7 as reference data. Golden cases are source-derived, with independent Rust
private native/protocol fixtures; they are not an executed comparison against the complete legacy
engines. No C bindings, legacy fallback, additional dependency or installed SDK change was added.
XD57–XD64 cover native Wayland desktop adapters and managed startup on an external compositor. Implementation percentages exclude testing.

## Native desktop preferences

Run `target/debug/hex-desktop-settings` in the standalone checkout, or choose **Desktop Settings**
on a blank file-icon desktop. `--section background|icons|menus|shortcuts` opens a particular page.
On Wayland there is no Background page, since that desktop does not use its settings.
The window uses installed HexTk controls, named keyboard navigation and a focus-following scroller;
Tab/Shift+Tab moves between controls, arrows select choices, and Enter/Space activates them.

The Background, Icons and Menus pages select one setting at a time. **Apply setting** publishes that
control immediately to the running desktop; **Reset this setting** removes only its user override.
**Reload / cancel draft** discards its uncommitted draft. Types, ranges, enum values and parent/mode
availability come from the runtime schema. Fresh locks, service owners and raw stored preimages
fence writes, including repair of malformed imported values. A dirty draft survives a concurrent
change and is refused until reload. Nothing saves an entire settings page or rewrites unrelated
properties. Multi-setting shared-workspace changes preflight all selected controls; Xfconf has no
transaction, so a later failure reports the applied prefix without claiming rollback.

Background controls bind the selected screen, connector and workspace. Preferences and runtime
share selected-screen/RandR/all-off output admission. Removing a selected binding cancels pending
preview/edit authority. Folder catalogs and image decoding use the same joined, bounded workers
as runtime; optional thumbnail services are not required. Selecting a folder image previews it
without changing the desktop until **Apply selected image**. Cancel retires the catalog/codec
generation and preserves the saved image. Revision checks reject replaced preview files. Colors,
placement and cycling controls use the existing runtime values, and sharing a background writes
the source single-workspace mode plus selected workspace number. Spanning is available for the
first display of a multiple-display layout.

Keyboard shortcuts use the runtime source action IDs/defaults and installed SDK accelerator
parser. Source sections show their availability for the current icon mode; actions without a
shortcut consumer are explicitly unavailable. Conflicts are refused without silently clearing
other actions. Individual saves/resets preserve literal unrelated/unknown file entries and
comments, compare the owned file preimage, acquire a cooperative editor lease and atomically
publish with readback. External file changes refresh an unedited selection; dirty drafts remain
visible and must be reloaded. The running desktop imports the changed accelerator file. This is
application-owned settings/shortcut policy, not a replacement for every libxfce4kbd-private API,
Xfconf server persistence, a legacy ABI or native Wayland.


## Accessible desktop and display integration

Icon cells publish their full labels, icon roles, selected state and active cursor through
installed HexTk accessible objects. Menus expose captions, menu roles and actual unavailable
states. Model replacement retires old descendants even when a logical icon ID survives.
Creation, workspace and layout dialogs use the same keyboard navigation, focus revelation
and workarea fitting as preferences. This adopts the SDK object services; the installed SDK
does not supply an external AT-SPI bus bridge, so screen-reader bus interoperability is not
claimed by these local object checks.

The SDK owns output scale, native backing, popup placement and physical input transforms.
Desktop vector assets request physical detail at the current exact scale while widget/grid
sizes stay logical. Native scale notifications retire queued drag/drop and raster work,
including a round trip between application polls. Density-only model updates preserve icon
identity and selection. Thumbnail requests choose an advertised standard flavor for the
physical target; unsupported flavors fall back to the largest available, with bounded
original-image/vector decode where possible. File reads remain bounded at 16 MiB; wallpaper
vector rasters have a separate 64 MiB decoded limit (bitmap codecs retain their installed
16 MiB decoded limit) and shared cache/active budgets.

Wallpapers, custom icons and previews share declared sRGB working assets. Supported embedded
PNG ICC metadata is decoded once by the installed SDK; alpha survives import. Output profiles
are applied only by the existing Hexface compositor, after composition, including spanning
and mixed-output windows. Source caches contain working pixels and never baked output pixels.
JPEG ICC and unsupported PNG intents are explicit recoverable image errors: the desktop paints
the configured color canvas, preferences clears an obsolete preview and shows a diagnostic,
and a valid file replacement recovers without restarting. No decoder failure is a panic or
process-exit policy. Full accessibility-bus and hardware/Wayland qualification remain separate.


## Managed deployment and desktop selection

The managed Hexface installer now publishes `hex-desktop`, `hex-desktop-settings`, an owned
`xfdesktop` compatibility alias, and a Desktop settings entry. The existing
`xfdesktop-settings` alias opens the selected desktop's settings. The native desktop is the
default for a new deployment; upgrading preserves an explicit desktop selection. The session
manager's native/retained choice remains independent from the desktop choice.

Use the installed `hextk-desktop-session` to select the next managed login:

```sh
hextk-desktop-session --select-desktop-backend native
hextk-desktop-session --select-desktop-backend retained --retained-desktop /usr/bin/xfdesktop --retained-desktop-settings /usr/bin/xfdesktop-settings
hextk-desktop-session --desktop-selection
```

A build-tree command can use `--prefix /absolute/managed/prefix` with these selection/query
actions. Retained commands must be explicit absolute regular executables outside the managed
bin directory. Their observed identities are checked again before launch; missing/changed
optional settings never fall back to an unrelated PATH command. `xfdesktop` preserves the
ported command precedence and remote-only actions. Information queries acquire no desktop.
Current D-Bus, X11 selections and live desktop identity properties refuse a second desktop;
external retained programs still own their final protocol claim.

The managed login coordinator owns independent panel, notification, color-policy and desktop
children. Normal desktop quit leaves the other components running. Session teardown forwards
termination and joins owned children, with a bounded forced-stop fallback. Restored commands
for the owned native desktop route through the selected role and deduplicate with managed
bootstrap; a foreign absolute `hex-desktop` path is preserved.

Companion images, aliases, one settings entry and a strict deployment receipt extend the
existing installation transaction. Exact owned record/executable metadata preimages and
separate desktop/settings/coordinator activity leases guard upgrade, selection and removal.
Returned failures restore prior owned targets; interrupted or changed deployments are refused
for explicit recovery. This cooperative protocol is not crash-atomic or an OS compare-and-swap.
Desktop directories, Xfconf values, scale preferences, imported layout originals and saved
layout/session data are outside removal ownership. User-edited launchers/binaries are refused
and preserved. Reinstalling from the installed image cleans only its own staging links.

## Capability inventory

`hex-desktop --capabilities` and `hex-desktop-settings --capabilities` return the same typed
support inventory without a display, bus connection or service activation. `--require-feature
ID` requires compiled support before desktop startup can acquire ownership. Live desktop
status and native settings expose that inventory with their own admitted configuration and
observations. Implemented support, enabled intent and observed availability are separate;
unknown stays unknown. Backend name ownership/activation intent does not prove that a file
operation works. Thumbnail support is qualified through advertised types/flavors/scheduler,
and owner replacement retires the observation. Every actual operation retains its own fresh
owner, lock and target receipts; the manifest is never mutation authorization.

Native Wayland, external AT-SPI bridging, unavailable codecs and Thunarx C/GTK binary plugins
are explicit unsupported entries. Installed decoder limits and recoverable image errors from
XD50–XD52 remain unchanged. Full upstream retained-engine differential and hardware qualification
are separate from the private routing and ownership fixtures.

## Retirement and acceptance boundary

The desktop checks its bus and X11 ownership before consuming completed jobs or
queued actions. A stop invalidates callback/render/file generations, joins producers,
flushes the last accepted position document, and then releases only its own desktop
windows, root properties and selections. Final status includes `phase: stopped`,
`lifecycle.error`, and `desktop_actions.retirement`. A failed position save preserves
the last complete document and reports a read-only/error state; a fresh generation
can reload after the conflict is resolved. Zero outputs suspend surfaces while
retaining the desktop service, and reconnecting outputs create a new surface generation.
These are cooperative generation and ownership checks, without an atomic transaction
across a bus, an X server and external services.

The fixed acceptance inventory keeps upstream contracts, HexTk extensions,
implementation status and release qualification separate. Regenerate/check it with:

```sh
python3 tools/qualify_hex_desktop.py
python3 tools/qualify_hex_desktop.py --check
python3 tests/test_hex_desktop_qualification.py
```

The [acceptance inventory](../reports/hex-desktop-acceptance.json) links every contract
to verified source/code/test anchors and records remaining release gates. Its
[independent lifecycle traces](../reports/hex-desktop-acceptance-traces.json) exercise
native Rust and an explicitly identified installed upstream executable on separate
private displays, buses, Xfconf instances and XDG roots. They cover ownership,
reload, quit and user-data preservation. The executed upstream is version 4.20.1;
the frozen source baseline remains 4.20.3. Upstream information-only queries require
a display in that installed build; Rust queries work headlessly. No complete frozen
engine/visual differential, physical-hardware or actual-login qualification is implied.
Testing never adds implementation credit. XD57–XD64 cover native Wayland desktop adapters and managed startup on an external compositor.

## Native Wayland desktop and outputs

Install libhextk-dev 0.6.0-4 and libhextk-wayland-dev 0.6.0-1. On an admitted layer-shell compositor,
the standalone component can run without DISPLAY:

```sh
hex-desktop --backend wayland --config /absolute/path/scales.json
hex-desktop --backend wayland --capabilities
```

The installed SDK owns the native connection, protocol/version discovery, background
layer surfaces, output identities, configure acknowledgement and bounded SHM buffers.
Logical sizes and physical pixels are distinct; fractional-scale plus viewporter
negotiation supplies per-output scales in 120ths, with explicit integer fallback when
optional protocols are absent. Current configure/scale generations gate every commit.
Output removal, closed surfaces and compositor loss retire receipts. Zero outputs
suspend surfaces; reappearing outputs receive new surfaces. Compositor reconnection
requires a fresh process and registry admission. Working sRGB images decode through
the existing bounded worker and retain recoverable errors for unsupported metadata.

Native seats use current connection/focus/serial receipts, logical hit targets and constrained
nested popups. The menus have the entries, order and look of X11: `wayland_menu.rs` measures and
draws a real HexTk menu with the X11 stylesheet into the popup, and a menu taller than the monitor
scrolls. A click with the middle button opens the window list. Create Folder and Create Document
ask for the name in a process of the session, because the desktop has no window of its own.
Under Sway, icons keep clear of the panel, as on X11; elsewhere they use the whole output.
File models, selection, shortcuts, applications catalogs and guarded icon-mode settings reuse
shared Rust policy. Clipboard and URI drops use bounded native data-device streams; backend
admission is distinct from filesystem completion. DND completion witnesses preserve source
preimages, inspect literal local file/directory/symlink results and never delete source files.
Conflicting destinations, ambiguous renames, unsupported special files and exceeded bounds
are recoverable refusals. Privileged clipboard, DirectSave and XWayland bridges are unqualified.

Optional foreign-toplevel and workspace protocols supply observations and qualified requests.
Unknown geometry, workspace membership and global usable areas stay unknown; absent controls
are disabled. Working images retain alpha and declare sRGB only when the compositor admits
the color protocol; otherwise unified color is explicitly unavailable. The compositor owns
output profiles, LUTs and the final encode. Physical calibration is not claimed.

## Managed Wayland login

The dedicated **Hexface (Wayland)** entry runs the installed manager with
`--start-wayland-session`. It launches Sway with a private configuration. Windows float,
and their title bar buttons minimize, maximize, restore and close them. A double-click on
the title bar also maximizes or restores. Drag a window to an edge or corner, or press Super
with an arrow, Home, End, Page Up or Page Down, to snap it as in the X11 session.
An X11 window without a title bar that covers the monitor becomes fullscreen, as games expect.
A fullscreen window gets every pixel of the monitor and keeps its size: what it asks for
meanwhile is done once it leaves that state. Minimized, it comes back fullscreen.
The panel reserves its own height. Use Super+1 through Super+9 to
switch workspaces, Super+Shift+number to move a window, Super+Shift+Q to close
the focused window and Super+Shift+E to end the session. XWayland runs X11 programs. Both logins
name themselves `Hexface:ubuntu`, because confined programs cannot read the desktop's settings
and choose their defaults, such as the title bar buttons, by a name they know.
The panel's Log out, Restart, Shut down and sleep buttons work here too. The supervisor
answers them on D-Bus as `org.hexface.Wayland.Session`; switching users is not available.
An absolute `HEXFACE_SWAY` path selects another Sway executable for private runs.

With a named Wayland socket, a native managed selection and the Wayland platform,
`--start-session` attaches to the existing compositor. Its bar and bindings stay unchanged.
The supervisor checks required globals before launching the desktop and the child checks
them on its own connection. Use `--status-file /absolute/path/status.json` to inspect
`managed_session.ready`, the compositor mode, child PID and restart generation.
A configured output must receive a commit before readiness. A failed desktop can restart
twice in a row after readiness; one that ran for a minute starts counting again. Explicit quit ends the session. The supervisor owns only the
children it started.

The X11 panel, plugins, XSMP manager and general preferences stay outside this path.
Native arrangement persistence, layout import, media and thumbnail consumers, an external
accessibility bridge and a Hexface compositor remain open. Testing adds no implementation credit.

Private qualification uses `tools/run_wayland_fixture.py` with an explicitly selected
headless Sway and optional library/Grim paths. The fixture disables XWayland and owns
a disposable bus/runtime/XDG profile; its ignored native tests require that explicit
environment. SDK protocol tests include missing globals, integer fallback, stale
configure/scale receipts, hotplug/closure, malformed frames and disconnect.
