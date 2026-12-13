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
Previous and Next move through pages sized to the window. Hidden toggles
dotfiles and backup names. Reload reads a fresh snapshot immediately.

## Navigation and views

| Action | How to use it |
| --- | --- |
| Tabs and windows | Ctrl+T opens a tab. Ctrl+Tab cycles tabs. Use the tab arrows to reorder, Detach to move a tab into a new window, Ctrl+N for another window and Ctrl+W to close. |
| Split view | F3 adds a pane or closes the active pane. Tab or a pane heading changes focus. |
| Location | Ctrl+L edits a local path or file URI. Tab cycles completions, Enter goes there and Escape cancels. Use the breadcrumb buttons to visit ancestors. The ellipsis reveals earlier segments. |
| Places | Ctrl+D bookmarks the current folder. Use the menu beside a bookmark to rename, move or remove it. The sidebar button cycles between places, a folder tree and a hidden sidebar. |
| View settings | Choose Details, Icons or Compact. Click a column heading to sort. Use Columns to change visibility, relative width and order. Name stays visible. Modified times are UTC. |
| Selection | Ctrl+click toggles an item. Shift extends a range. Multi toggles items without a keyboard. Ctrl+A selects all, Ctrl+I inverts and Ctrl+S accepts a pattern with `*` and `?`. |
| Search | Ctrl+F starts a recursive filename search. Enter submits, selecting a result reveals it in its parent, and Escape returns to the folder. The search skips linked folders and stays on the starting filesystem. |

Bookmarks and folder view settings live under
`$XDG_CONFIG_HOME/hexface/thunar` or `~/.config/hexface/thunar`.
Only those settings change on disk during ordinary browsing. Active panes
reconcile snapshots about every 1.2 seconds. Search results reflect the scan
and can be refreshed by submitting the query again.

```sh
./target/debug/hexface-thunar --show-hidden .
./target/debug/hexface-thunar --list file:///tmp
```

The JSON listing uses escaped URIs to preserve raw names. Display text alone
may be ambiguous. The browser follows directory links to their physical paths,
keeps up to 100 history entries and limits each snapshot to 100,000 visible
entries. File launching, file edits, remote browsing and volume automation
are planned for later milestones. See the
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
