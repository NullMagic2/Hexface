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

Readiness checked on 2026-12-11. The application changes are in local commit `a4e1afb`.
The native host color integration additionally captures an SDK color receipt before rendering,
uses `present_color`, invalidates presentation on color events and reports observed protocol
availability. That host integration requires the next installed development SDK; the currently
installed package is `libhextk-dev 0.5.0-1+hexface4`.

| Contract evidence | Independent checks | Result |
| --- | --- | --- |
| SDK working-color declaration and publication receipts | `tests/verify_wayland_color.rs` in the HexTk source: declared sRGB on two distinct output descriptions, native FD alpha bytes, output generation changes, retired surfaces, connection identity, shutdown, protocol absence and recoverable rejection | 3 passed |
| SDK optional desktop protocol lifetime | `tests/verify_wayland_desktop.rs` in the HexTk source: atomic done batches, staged capability denial, requests versus observations, server ID reuse, retired receipts, manager replacement and late finished events, owned proxy destruction, omissions and connection identity | 4 passed |
| Application working pixels | `apps/hexface/tests/hex_desktop_wayland_color.rs`: source sRGB preservation, Display P3 conversion, linear-light alpha composition, placement, fractional scales and all output transforms | 4 passed |
| Application managed platform selection | `apps/hexface/tests/hex_desktop_wayland_platform.rs`: explicit intent, version-one migration, upgrade persistence, activity exclusion, retained-backend refusal, pure query and information options | 4 passed |
| Existing managed desktop deployment | `apps/hexface/tests/hex_desktop_deployment.rs`: ownership, preservation, rollback, explicit retained executables and activity guards | 12 passed |

The two SDK suites were rebuilt and rerun against current toolkit source. Application helper
and deployment checks were built against the installed fourth SDK update before the new host
APIs were integrated; their existing test binaries were rerun successfully. This is evidence
for those helpers and installation paths, rather than a claim that the integrated application
already builds against that older package. Tests receive no implementation credit.

The remaining integration gate is to install the combined SDK update, rebuild the application
against that installed package and exercise its native inventory on a private compositor with
DISPLAY absent. Parent-owned seat, menu, transfer and workspace adapters supply that inventory.
Private protocol peers qualify declared color ownership and opaque mixed-output identities;
they do not certify a compositor's physical ICC transform or calibrated hardware output.

The current native wallpaper host explicitly reports per-output zoomed placement. Cross-output
spanning requires compositor logical-origin/union policy and remains unavailable. The managed
whole-session coordinator also retains its X11 panel/session boundary. Neither boundary is
hidden by an XWayland startup or an unavailable optional protocol.
