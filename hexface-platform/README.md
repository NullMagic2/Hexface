# Hexface platform

Use `hexface-platform` to inspect a display or compare installed panel plugin descriptors with the source catalog. Each command writes JSON. Choose a display explicitly so that a working X11 connection cannot hide a failed Wayland connection.

Build from the Hexface root with the system HexTk development package installed.

```sh
python3 tools/build_hexface.py
target/debug/hexface-platform catalog
target/debug/hexface-platform plugins
```

| Command | What it checks |
| --- | --- |
| `plugins [directory]` | Compares the additional plugin names and module identifiers. The default directory is `/usr/share/xfce4/panel/plugins`. No modules are loaded. |
| `x11` | Connects to the selected X display and rejects a server advertising the XWAYLAND extension. |
| `xwayland` | Requires an X server advertising XWAYLAND. This check covers guest detection only. |
| `wayland` | Lists registry versions, outputs and managed login blockers. Returns a failure status if the required protocols, seat or data device are unavailable. |

The managed Wayland login and the probe use the same checks in `protocols.rs`. The current dedicated login uses Sway and Swaybar. The [U08 milestones](../milestones/hexface-platform-milestones.html) track the Rust compositor, window management, optional guest integration and the 23 additional plugin ports independently.

## Reproduce the catalog

The report pins the upstream archives and SHA-256 digests for six display packages and 23 plugin packages from Ubuntu's source archive. The build embeds the checked-in catalog. Restoring the source archives is only necessary for source review and catalog validation.

```sh
python3 tools/fetch_references.py
python3 -B hexface-platform/catalog.py
cargo test --offline --locked -p hexface --bin hexface-platform --test hex_desktop_wayland_platform
python3 -B hexface-platform/test_platform.py target/debug
```

The last command launches a private Xvfb server. To exercise Wayland on a private two-output compositor, set `SWAY` to the Sway binary and `SWAY_LIB` to its library directory. The optional guest check requires Xwayland.

```sh
python3 -B tools/run_wayland_fixture.py --sway "$SWAY" --library-dir "$SWAY_LIB" -- \
  python3 -B hexface-platform/test_platform.py target/debug --wayland
```
