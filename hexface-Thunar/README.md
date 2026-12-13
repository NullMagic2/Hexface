# hexface-Thunar

Browse local folders in a native HexTk window on X11 or Wayland. This early
read-only preview runs independently of the installed file manager. It leaves
desktop defaults, volume handling and D-Bus ownership alone.

From the Hexface root with the system development package installed, run

```sh
python3 tools/build_hexface.py
./target/debug/hexface-thunar "$HOME"
```

Use one path or local file URI, or omit it for the current directory. A file
argument reveals the item in its parent. Select a folder to enter it or a file
to see its name and size. Back, Forward and Up restore selection where possible.
Use Previous and Next to page through ten entries at a time. Hidden toggles
dotfiles and backup names. Reload reads a fresh snapshot.

```sh
./target/debug/hexface-thunar --show-hidden .
./target/debug/hexface-thunar --list file:///tmp
```

The JSON listing uses escaped URIs to preserve raw names. Display text alone
may be ambiguous. The browser follows directory links to their physical paths,
keeps up to 100 history entries and limits each snapshot to 100,000 visible
entries. It currently has no file launching, mutations, automatic folder
monitoring, remote browsing or volume automation. See the
[U07 milestone report](../reports/hexface-Thunar-milestones.html).

## Development

The Rust library owns paths, folder snapshots and history. The Hexface
application package builds the command and hosts both window backends.
The upstream Thunar and thunar-volman archives are reference data only.
Restore them with `python3 tools/fetch_references.py` for report validation.

Run the model tests and the isolated X11 check from the repository root.
The latter needs Xvfb, xdotool and dbus-daemon.

```sh
cargo test --offline --locked -p hexface-thunar
python3 -B hexface-Thunar/test_browser.py target/debug
```

For Wayland, use the private Sway fixture. Set SWAY and SWAY_LIB to the
compositor binary and its library directory.

```sh
python3 -B tools/run_wayland_fixture.py --sway "$SWAY" --library-dir "$SWAY_LIB" -- /usr/bin/python3 -B hexface-Thunar/test_browser.py target/debug --wayland
```
