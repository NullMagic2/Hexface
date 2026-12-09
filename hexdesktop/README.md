# Hexdesktop

Hexdesktop is Hexface's independent Rust desktop component, built against the installed
HexTk development package. It owns desktop surfaces and compatible desktop commands.
The current runnable backend is X11; native Wayland work is tracked separately in XD57–XD64.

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

Hexdesktop registers its desktop role with the native Hexface session manager using the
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
check the observed owner, current value and live lock, then require readback. Automatic
wallpaper timers, icon models/layout migration, file/device actions and menu-tree
parity remain their own milestone contracts. These settings are stored and validated without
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
when only workspace selection changes. Automatic cycling and native Wayland workspace groups remain separate contracts.

The bounded `scales.hexdesktop.json` native action profile remains the fallback for actions
without an explicit Xfconf override. `scales.json` remains the separate exact-scale profile;
the desktop does not rewrite it. See the [milestone report](../reports/hexdesktop-milestones.html).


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
decode and orientation now run in the asynchronous pipeline below. Automatic cycling and native
Wayland remain separate milestones. These implementation percentages exclude testing.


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
files after retirement. Native Wayland, automatic cycling and external wallpaper publication
remain their own milestones.
