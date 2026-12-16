# Hexface architecture

Hexface composes desktop behavior in Rust over the installed HexTk development
SDK. Both Cargo workspaces use the installed adapter under
/usr/lib/x86_64-linux-gnu/hextk to link the prebuilt HexTk archive statically.
The separate Wayland bindings come from libhextk-wayland-dev. The build records
the archive digest and rejects a dynamic HexTk dependency. Application dependencies use the locked
Cargo registry cache. The [migration report](milestones/hexface-migration-milestones.html)
tracks the move from the previous SDK to the streamlined system package.

## Component boundaries

`hexface-display/` owns scale preferences, RandR publication and readback,
physical panel geometry and color conversion. Decoded PNG pixels enter the
working space once. X11 uses the target profile at final output. On Wayland
the compositor handles device conversion.

`hexface-wayland/` has its own Cargo lockfile. Only this workspace resolves
the system `hextk-wayland` crate. The host owns layer and window lifetimes,
per-seat input, clipboard offers, popup grabs and presentation. App Finder
shares its launch adapter with the host. Each press authorizes at most one
activation request and Core scopes any returned token to the launched child.

`hexface-core/src/ui/` composes desktop layouts from installed HexTk boxes,
overlays and action proxies. The desktop feature exposes accessible controls
through AccessKit and AT-SPI. The configuration-only build omits this feature.

`hexface-wm/` builds independently. HexTk discovers outputs, shapes titles and
computes exact scale transforms. The manager owns X11 requests through x11rb,
including redirect ownership, RandR updates, framing and workspace focus.
The session and standalone manager share snap and reservation policy.
The existing session launcher retains its managed-session and checkpoint
paths until the remaining desktop integration is complete.

`hexface-session/` is the package's session-manager module. It owns session
admission, authenticated local ICE/XSMP and D-Bus client coordination, startup
supervision, save/end-session state machines, durable session records, optional
service policy, session settings, capability reporting and managed deployment.
It shares application policy with the desktop through the package facade.

`apps/hexface/src/` owns window-management and compositor policy, panel services,
device/settings policies and executable entry points. `apps/xfce_session/`
composes native desktop and settings interfaces; `apps/display_scaling/` hosts
the scaling controller. Shared installation, panel, settings and Xfconf
integration lives under `src/`.

HexTk supplies basic widgets, text, rendering, display/input primitives,
D-Bus and X11 transport APIs. Application policy uses those installed APIs.
Xfconf, the session bus, logind, a secure locker, display-manager switching,
PackageKit and supported optional agents remain independent external services.
Their capability observations do not authorize later actions: each operation
rechecks its current authority and policy.

## Display and color

HexTk owns native backing scale and input transforms. Hexface owns output policy,
workarea limits and desktop/dialog placement. Dialog followers observe native
scale generations and coherent geometry before fitting a window, preserving
logical size intent across density changes.

Working-color assets remain separate from device encoding. The compositor owns
the final output-profile conversion; preview and UI resources do not retain an
extra display-converted copy. Profile/output revisions retire obsolete final
transforms and resources.

## Installation and evidence

Managed deployment records exact owned files and executable identities. Native
and retained session selection is explicit and takes effect at the next login.
A cooperative manager lease blocks installation changes while it runs; returned
failures roll back owned changes. This does not provide crash-atomic filesystem
snapshots. User profiles, stores and unrelated files remain outside installer
ownership.

The behavior matrices record implementation scope and separate acceptance
results. Source acquisition and testing do not add implementation credit. Full
upstream differential, physical-system and release/deployment qualification are
separate gates. Downloaded upstream references are ignored data. Historical SDK citations
link to a pinned Git revision. Offline evidence validation needs that commit
in local history. Builds require only the installed SDK and application dependencies.
