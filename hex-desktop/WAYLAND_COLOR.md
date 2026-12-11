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
