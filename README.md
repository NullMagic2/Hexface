# Hexface

Hexface is a Rust desktop environment built on HexTk. It brings familiar Xfce desktop behavior to native Rust components, with particular attention to window management, panels, session recovery, and consistent rendering across displays.

## Why Hexface?

A desktop should feel predictable when you move between monitors, arrange windows, customize a panel, or return to a saved session. Hexface brings these behaviors together in one desktop built around HexTk's native UI and display services.

- **A familiar desktop workflow.** Window snapping, workspaces, application launchers, configurable panels, and bundled plugins support everyday desktop use.
- **Display-aware interfaces.** Fractional and mixed-DPI handling keeps desktop controls and session dialogs usable across different outputs and small workareas.
- **A shared color pipeline.** Desktop components and previews use working-color assets, with output profiles handled by the compositor.
- **Session continuity.** The native session component coordinates application protocols, startup, saving, restore, logout, and optional system services.
- **Explicit control.** Managed native/retained selection, confirmed session editing, live policy checks, and capability reporting make the current behavior visible.

Hexface is a development project targeting **Linux/X11**. Its behavior matrices track implemented contracts and keep validation and release qualification separate. Wayland startup and BSD privileged fallbacks remain outside the implemented target.

## Build

Install the matching **HexTk 0.5.0 development SDK** first. The development package supplies the Rust dependencies under `/usr/share/hextk/rust-vendor`; Hexface builds against that installed SDK. See [HexTk](https://github.com/NullMagic2/HexTk) for the toolkit project.

The Rust workspace requires Rust 1.85 or newer. From this repository:

```sh
cargo build --offline
./target/debug/hextk-desktop-session --session-capabilities
```

The second command prints the build/configuration capability manifest and needs neither a display nor a session bus. A running native manager also exposes current observations:

```sh
./target/debug/hextk-desktop-session --session-manager-capabilities
```

The build produces the desktop/session host, display-scaling controller, session logout utility, and session settings utility. The `hextk-desktop-session` command name is retained for launcher compatibility.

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
| `hexface-session/` | Native session authority, application protocols, startup, save/restore, system policy, settings, capabilities, and deployment |
| `apps/hexface/` | Rust application package, desktop policies, compositor, and executable entry points |
| `apps/xfce_session/` | Native desktop, panel, settings, and window-management interfaces |
| `apps/display_scaling/` | Display-scaling controller and its interface |
| `src/` | Shared application integration and compatibility launchers |
| `tests/` | Shared independent fixtures used by the application tests |
| `reports/` | Behavior matrices, source inventories, and implementation evidence |

Read the [session milestone report](reports/hexface-session-milestones.html) and [desktop behavior matrix](reports/xfce-rust-behavior-matrix.html) for the current scope. Download/open the HTML reports locally to use their filters.

## Validation and references

The tests include private X11 displays, private D-Bus services, and independent protocol clients. Native integration suites require their documented system tools and fixture dependencies. Focused model checks can be run with:

```sh
cargo test --offline --test session_capabilities --test session_installation
```

Upstream reference archives are pinned by hashes and kept outside the build. To restore that optional reference material and regenerate the reports:

```sh
python3 tools/fetch_references.py
python3 tools/xfce_behavior_matrix.py --render
python3 tools/xfce_behavior_matrix.py \
  --data reports/hexface-session-milestones.json \
  --output reports/hexface-session-milestones.html --render
```

Review snapshots under `reference/sdk-review/` preserve audit context. Cargo continues to resolve HexTk from the installed SDK. The [repository validation record](reports/hexface-repository-validation.json) describes the checked build and acceptance scope.

## License

Hexface uses the GNU Library General Public License, version 2 or later. See [LICENSE](LICENSE). Source and reference files retain their provenance and attribution notices.
