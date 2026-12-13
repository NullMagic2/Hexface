# hexface-Thunar

Browse, preview and manage local files in a native HexTk window on X11 or
Wayland. Hexface runs alongside your installed file manager and leaves volume
handling and D-Bus ownership with the existing desktop.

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
entries. Desktop integration, remote browsing and volume automation remain
for later milestones. See the
[U07 milestone report](../reports/hexface-Thunar-milestones.html).

## File actions

The File menu acts on the selection in the active pane. These actions can
change real files. Use a temporary folder when experimenting.

| Action | How to use it |
| --- | --- |
| Open | Ctrl+O opens selected items. Ctrl+Shift+O offers compatible applications. Open once leaves associations alone. Explicitly choose to save a default to change it for that file type. |
| Preview | In Icons view, supported images load as they become visible. Oversized or unsupported files retain their icons. |
| Properties | Alt+Enter shows metadata and counts folder contents. Closing the panel stops the count. Enter a numeric group ID or three octal permission digits, using a dash to preserve a class. Check recursion before applying. |
| Create | Ctrl+Shift+N creates a folder. File also offers empty files, symbolic links and new files from a selected template. |
| Rename | F2 edits the name. For files, enter the part before the final extension. |
| Transfer | Choose Copy into or Move into. The destination starts at the opposite pane when split. Resolve conflicts separately or apply a choice to the current job. |
| Jobs | Ctrl+J shows progress and pause, resume and cancel controls. Hiding the panel keeps jobs running. Closing the window cancels unfinished work. |
| History | Ctrl+Z undoes and Ctrl+Y redoes reversible changes in this window. A changed path can block replay. |

HexTk looks up file types and applications. The system `/usr/bin/gio` launches
desktop entries, checks trust metadata and saves requested associations.
Opening a program or launcher prompts before running it, even when trusted.

**Replace permanently overwrites the old file.** Replacements and permission
changes cannot be undone. Cancellation preserves already completed items.
Cross-filesystem moves verify copied data before removing the source.
Copies preserve basic Unix permissions and timestamps for regular files and
folders. Do not rely on them to retain ACLs, extended attributes or ownership.

## Clipboard, drag and Trash

| Action | How to use it |
| --- | --- |
| Copy or cut | Ctrl+C copies and Ctrl+X marks files for moving. Cut markers clear when another application takes the clipboard. |
| Paste | Ctrl+V uses the active pane. Ctrl+Shift+V uses the selected folder. On partial success, failed cut items remain available. |
| Drag | Drag onto a folder, sidebar location or pane heading in the same window. Hover over a folder to open it. Release to choose an action or hold Ctrl to copy, Shift to move or Ctrl+Shift to link. Escape cancels. |
| Move to Trash | Delete sends the selection to the current volume’s Trash. If the bin is unavailable, the original stays in place. |
| Restore | Choose File → Browse Trash. Check the original path and deletion time, then choose Restore. Confirm missing folders or resolve a conflict if prompted. |
| Permanent removal | Shift+Delete bypasses Trash after confirmation. Empty Trash applies only to the items listed for that volume. Both operations are irreversible. |

The clipboard offers local file URIs, GNOME copied files and the KDE cut marker.
Clipboard transfers between clients use the native display service. Dragging
is currently confined to the browser window. If the installed Wayland SDK
rejects a reused compositor handle, the browser reconnects once and keeps
panes and jobs. Clipboard ownership ends with the old connection.

Trash uses the freedesktop layout under the XDG data directory or a private
bin on the source filesystem. Deletion times use local time from
`/usr/bin/date`. Invalid metadata is reported and skipped during emptying.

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

To test cross-filesystem moves, undo and cancellation, supply a writable second
filesystem distinct from the temporary directory.

```sh
THUNAR_TEST_SECOND_FS=/dev/shm cargo test --offline --locked -p hexface-thunar --test files cross_volume_move -- --ignored --exact
```

For Wayland, use the private Sway fixture. Set SWAY and SWAY_LIB to the
compositor binary and its library directory.

```sh
python3 -B tools/run_wayland_fixture.py --sway "$SWAY" --library-dir "$SWAY_LIB" -- /usr/bin/python3 -B hexface-Thunar/test_browser.py target/debug --wayland
```
