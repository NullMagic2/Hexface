<!--
Module: hexface.hex_desktop.wayland_color_documentation
Purpose: Define native presentation ownership and explicit managed platform selection.
Created: 2026-12-11
Architecture: This contract connects application working pixels, installed SDK protocol
receipts and compositor output ownership; device qualification remains separate.
-->

# Native Wayland color and selection

Wallpaper source decoding retains its color metadata and alpha. The desktop composes a
working sRGB image in linear light and supplies premultiplied ARGB8888 pixels. Opaque sRGB
sources retain their original channel values. Centered and scaled images keep the configured
background outside their placement; tiled sources wrap inside the output's configured area.
The installed SDK owns surface transforms and the native buffer lifetime.

When color-management-v1 is advertised, the SDK admits the compositor's named sRGB transfer,
sRGB primaries, parametric-description support and relative-colorimetric intent before it
creates a working description. It sets that description on each surface before attaching
pixels. The compositor owns the final output conversion, output profile and calibration.
The desktop never applies an output ICC transform, installs an output LUT or publishes an
X11 root pixmap on this native path.

An output description is an opaque compositor observation. Distinct descriptions may
produce distinct physical output colors from the same declared working pixels. A receipt
includes the configured surface generation, working-description generation and output-color
generation. Reconfiguration, output-profile changes and surface retirement invalidate old
publication receipts. A late description for a superseded output generation cannot replace
the current observation.

Missing color protocols, unsupported working declarations and rejected descriptions are
recoverable. They remain visible as unavailable unified color support. Compositor-default
sRGB buffers provide compatibility but cannot prove physical output interpretation. A
protocol fixture qualifies declarations and mixed output identities; calibrated hardware and
independent physical capture remain release evidence, separate from implementation credit.

## Managed desktop platform

An owned installation stores `auto`, `x11` or `wayland` independently of its `native` or
`retained` implementation selection:

```
hextk-desktop-session --select-desktop-platform wayland --prefix /absolute/prefix
hextk-desktop-session --desktop-selection --prefix /absolute/prefix
```

Existing version-one desktop receipts migrate to `auto`. Selection changes use the existing
installation transaction and activity locks. Upgrades preserve explicit platform intent.
An explicit invocation that conflicts with stored platform intent fails before connecting to
any display or bus. `auto` follows an explicit backend argument, otherwise the session type.
Runtime compositor and feature admission still determine whether native startup is available.
A stored preference grants no compositor capability.

Retained xfdesktop is X11 compatibility only. It requires an explicit X11 selection when the
session is Wayland; the launcher never treats an XWayland process as a native Wayland port.
The managed whole-session coordinator still requires X11 panel/session components. Selecting
a native Wayland desktop enables the desktop role, rather than claiming that those other
components have native Wayland implementations. Information-only options stay usable without
DISPLAY, a Wayland socket or a session bus.

## Implementation and verification evidence

Readiness checked on 2026-12-11. Initial working-color/platform helpers are in `a4e1afb`; integrated native desktop interaction is in `f8ddb9b`, with independent native acceptance in `3a76768`.
The native host color integration additionally captures an SDK color receipt before rendering,
uses `present_color`, invalidates presentation on color events and reports observed protocol
availability. That host integration now builds against installed
`libhextk-dev 0.5.0-1+hexface5`; its installed-source build receipt was checked against the
current manifest and checksum hashes.

| Contract evidence | Independent checks | Result |
| --- | --- | --- |
| SDK working-color declaration and publication receipts | `tests/verify_wayland_color.rs` in the HexTk source: declared sRGB on two distinct output descriptions, native FD alpha bytes, output generation changes, retired surfaces, connection identity, shutdown, protocol absence and recoverable rejection | 3 passed |
| SDK optional desktop protocol lifetime | `tests/verify_wayland_desktop.rs` in the HexTk source: atomic done batches, staged capability denial, requests versus observations, server ID reuse, retired receipts, manager replacement and late finished events, owned proxy destruction, server namespace validation, omissions and connection identity | 5 passed |
| SDK seat, popup and transfer lifetime | `tests/verify_wayland_interaction.rs` in the HexTk source: current proxy and focus ownership, queued descriptor draining, server offer reuse and namespace, cross-client/seat receipts, one-use implicit drag grabs, popup ordering and late configure, accepted MIME before finish, expiry, bounded yielding streams, numeric keysym normalization and non-ASCII no-panic rejection | 19 passed |
| Application working pixels | `apps/hexface/tests/hex_desktop_wayland_color.rs`: source sRGB preservation, Display P3 conversion, linear-light alpha composition, placement, fractional scales and all output transforms | 4 passed |
| Application managed platform selection | `apps/hexface/tests/hex_desktop_wayland_platform.rs`: explicit intent, version-one migration, upgrade persistence, activity exclusion, retained-backend refusal, pure query and information options | 4 passed |
| Application native capability semantics | `apps/hexface/tests/hex_desktop_wayland_capabilities.rs`: compiled support versus fresh protocol observations, disabled or unwired consumers, owner presence, backend authority and startup requirement consistency | 5 passed |
| Headless native command admission | Ordinary tests in `apps/hexface/tests/hex_desktop_wayland.rs`: pure native inventory and unavailable feature rejection before display/bus acquisition | 2 passed |
| Installed-SDK5 native background application | Three ordinary-gated cases in `hex_desktop_wayland.rs`, executed on private Sway/Grim without DISPLAY or XWayland: independent pixels across fractional scales/rotations, recoverable invalid images, large-output fairness, output removal/new receipts and remote quit | 3 passed |
| Native interaction safeguards | `hex_desktop_wayland_interaction.rs`: immutable content fingerprints, bounded/cancelled observation, source/destination replacement, collisions, symlinks and actual SDK caption rasters at five scales/eight transforms | 8 passed |
| Integrated native inventory | `hex_desktop_wayland_native_interaction.rs`: private Sway nested menus/Escape, readable captions, native clipboard and separate copy/move drops with delayed actual backend I/O and no premature completion | 1 passed |
| Existing managed desktop deployment | `apps/hexface/tests/hex_desktop_deployment.rs`: ownership, preservation, rollback, explicit retained executables and activity guards | 12 passed |

All three focused SDK suites passed 27 cases; including foundational geometry/wire and real
compositor cases, the published SDK validation contains 35 cases. The final application run
passed 35 focused Rust cases and four separately executed private compositor cases. The native
inventory uses an independent raw protocol peer and a disposable backend that records both
method admission and actual filesystem work. Captions are inspected through independent Grim
pixels. Evidence is summarized in [the desktop audit](../reports/hex-desktop-wayland-desktop.json).
Tests receive no implementation credit.

Seat, menu, file transfer, optional window/workspace and color consumers are integrated in the
native host. XD60–XD63 are implemented; XD64 remains partial because the complete native session,
general preferences and several desktop consumers are unfinished. Native capabilities retain
those absences even when a background surface is active. Private protocol peers qualify declared
color ownership and opaque mixed-output identities; they do not certify physical ICC transforms
or calibrated hardware output.

The current native wallpaper host explicitly reports per-output zoomed placement. Cross-output
spanning requires compositor logical-origin/union policy and remains unavailable. The managed
whole-session coordinator also retains its X11 panel/session boundary. Neither boundary is
hidden by an XWayland startup or an unavailable optional protocol.


Seat and offer receipts refer to current native proxy identities. A retired keyboard's queued
keymap descriptor is drained even when its event is ignored, so it cannot become a later data
source descriptor. Capability loss and re-admission cannot let an old pointer, keyboard or data
device update the new owner. Clipboard reads require current keyboard focus; dragging additionally
requires a live implicit button grab and consumes that grant once. A dropped offer cannot issue
finish until a MIME and action have been admitted. Expired, oversized and retired transfers return
recoverable errors. Popup requests enforce topmost ordering and never acknowledge a configure on
a locally retired role. Resolved hexadecimal and Unicode keysyms use the shared semantic names;
unsupported unquoted non-ASCII keymap tokens return errors without slicing inside UTF-8 scalars.


The installed-SDK5 Sway run advertises no color-management protocol. Its captured status therefore
reports compositor-default-unqualified encoding, unified color unavailable and physical output
unqualified, while retaining compositor output ownership and disabling client output ICC encoding.
This is a successful explicit compatibility boundary, rather than evidence of physical profile
conversion. The independent protocol peer separately qualifies explicit sRGB declarations and
mixed opaque output-description identities when the color protocol is provided.
