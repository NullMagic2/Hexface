# hexface-thunar

Browse, preview and manage local files in a native HexTk window on X11 or
Wayland. Connect to network folders and choose what happens when you plug in
a drive. By default, eligible removable drives mount without opening a
window. File manager service ownership remains opt-in.

From the Hexface root with the system development package installed, run

```sh
python3 tools/build_hexface.py
./target/debug/hexface-thunar "$HOME"
```

Pass paths or local file URIs, or omit them for the current directory. Files
in the same folder appear together in a tab. Invalid arguments produce warnings
when other locations are valid. Use `--` before a name beginning with a dash.
On a new profile, left-click once to open a file or folder. Right-click for
the context menu. Ctrl toggles selection, Shift extends a range and Enter
opens the selection. Existing profiles keep their saved click mode.

Preferences → Behavior lets you choose single-click, double-click or
single-click for folders only. Middle-click opens a folder in a new window
by default. Ctrl+middle-click reverses the tab or window preference.
Choose whether to switch to new tabs and close tabs with the middle button.
Resetting one section leaves the other sections and locked values alone.

The toolbar uses native Back, Forward, Up, Home and Search buttons. On X11
the desktop window manager supplies the frame. Without a window manager,
Thunar provides its own controls and Minimize folds the window to a strip.
Click Minimize again to unfold it. On Wayland, minimize and maximize depend
on the compositor accepting window management requests.

Brazilian Portuguese translations follow the message locale, with English
as the fallback. The numeric and time locales control decimal separators
and date order. Display preferences switch between binary and decimal sizes.

Scroll with the wheel, scrollbar, Page Up or Page Down. Back and Forward
remember the first visible file per view. Drag a column edge to resize it
or drag the header to move it. Compact view scrolls horizontally. Preview
opens a resizable image pane. Hidden toggles dotfiles and backup names.

Drag from empty space or the gutter beside the first column to select a range.
Drag selected files to another pane or a sidebar destination. Ctrl copies,
Shift moves and Ctrl+Shift links. Escape cancels the drag. Ctrl+F starts
a search. Stop keeps the results collected so far. Back
returns to the original selection and scroll position.

## Package boundaries

The package contains the browser, jobs, Trash, device and network services under
`src/`. The native views in `ui/` and the desktop clients in `desktop/` compile
with the Hexface host to share its window runtime and desktop icon types.
The host registers the command target in `apps/hexface/Cargo.toml`.
The desktop shortcuts and `hexface-thunar` share one launch path. Use `--show-trash` to open the recovery view. Existing
settings, session data and opt-in D-Bus names stay compatible.

The [porting report](../milestones/hexface-thunar-milestones.html) maps file
operations, desktop integration and the browser interface to Thunar 4.20.7.
The [native widget milestones](../milestones/hexface-thunar-native-widgets-milestones.html)
cover the file manager interface. HexTk supplies the widgets. Thunar owns the
file operations, keyboard shortcuts, drag handling and logical hit targets.
Details and Compact use TreeView on X11 at 100%. Scaled X11 and offscreen
Wayland use ListBox rows with native images to keep column geometry and
pixel density independent. Both hosts use FlowBox rows for the icon grid.
Each file has a centered image, a wrapped label and a single selection target.

## Navigation and views

| Action | How to use it |
| --- | --- |
| Menus | Select a title to open its menu and move to another title to change menus. F10 opens File. Alt with the underlined letter opens the other menus. Use the arrows and Enter to choose, and Escape to return to the pane. |
| Context menus | Right-click a file, an empty area, a sidebar entry, a tab, the toolbar or the status bar. Shift+F10 does the same for keyboard focus. |
| Toolbar and status | View → Edit toolbar shows, hides and moves the buttons. Reset restores Back, Forward, Up, Home, the address field and Search. View → Status bar controls totals, free space, metadata and zoom. Highlight a menu command to see a temporary hint. |
| Tabs and windows | Open a tab with File → New tab or Ctrl+T. View → Always show tabs keeps the strip visible with one tab. Ctrl+Tab and Ctrl+Shift+Tab cycle tabs. Drag to reorder or right-click a tab to move it into a new window. Ctrl+N opens a window and Ctrl+W closes the active tab. |
| Split view | F3 splits the window or closes the active pane. Each side has its own tabs. Tab switches sides and the underline follows focus. Drag the divider to resize, or drag a tab across it to move the tab. Escape cancels the drag. |
| Location | Ctrl+L selects the current address. Type a path, file URI or network address. Tab completes, Enter navigates and Escape cancels. View → Location selector keeps folder buttons instead. |
| Keyboard focus | F6 enters control navigation. Use Tab or Shift+Tab to move, Enter or Space to activate, and Escape to return to files. |
| Sidebar | F9 hides or restores the sidebar. Ctrl+B toggles shortcuts and Ctrl+E toggles the folder tree. Select a section heading to collapse it or right-click it to choose which entries appear. |
| Places | Ctrl+D bookmarks the current folder. The Bookmarks menu opens them. Drag bookmarks into order or right-click one to rename, move or remove it. |
| Tree | Use arrows to move and expand branches. Pause over a folder during a drag to expand it. |
| Trash | Choose Trash in Places to see original paths and deletion dates in the active pane. Use Back to return to the previous folder. |
| First launch | New profiles start in Icons at 100% zoom. View → Default for new folders selects a fixed view or the last view used. A saved folder choice takes precedence. |
| Zoom | Ctrl++ and Ctrl+− change the zoom from 75% to 175%. Ctrl+0 resets it to 100%. F12 toggles the preview pane. |
| View settings | Choose a view in the View menu or press Ctrl+1 for Icons, Ctrl+2 for Details or Ctrl+3 for Compact. Click a heading to sort. View → Configure columns changes visibility, relative width and order. View → Clear saved folder view returns a folder to the default. Name stays visible. Modified times use the local time zone. |
| Selection | Ctrl+click toggles an item. Shift extends a range. View → Multiple selection lets you toggle items without a keyboard. Ctrl+A selects all, Ctrl+I inverts and Ctrl+S accepts a pattern with `*` and `?`. |
| Search | Ctrl+F turns the address field into a search field for the current tab. Enter searches recursively by filename. Select a result to reveal it in its parent or press Escape to return to the folder. The search skips linked folders and stays on the starting filesystem. |

The shortcuts sidebar starts at 170 logical pixels. Drag its divider to save a
different width. Places uses existing XDG folders and reads local GTK bookmarks
until you first edit your bookmark list in Hexface. Computer, Recent and Browse
Network use the installed GIO providers. Recent also requires file history.
Open a location in the current tab and use Back to return.

Bookmarks, sidebar settings, toolbar choices, status fields and folder view settings live under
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
entries. See the
[U07 milestone report](../milestones/hexface-thunar-milestones.html).

## Volumes and network folders

Use the Places sidebar or File → Devices. A plus sign marks an unmounted drive. Select it
to request a mount and open the folder when UDisks2 confirms success. The
desktop authorization agent handles any permission request. Cancel closes
the pending action. An operation already sent to UDisks2 may still finish.

Use the menu beside a drive to unmount, eject or power it off when supported.
Finish file jobs first. Eject and power off unmount the listed volumes on
that drive in sequence. If a step fails, check which volumes remain mounted
before retrying. Removed locations return to Home. To copy files, select
them and choose a writable device under File → Send to or use Copy selection
here on the device menu.

Enter a network folder such as `smb://server/share/` or `davs://host/folder/`
with Ctrl+L. Network folders open in the current tab and share the local
file views, breadcrumbs, Back and Forward history. Select **Network actions**
in the status bar for transfers and file operations. If a listing fails,
choose Retry listing or Connect with GIO. Other tabs stay available.
Available operations
depend on the installed GIO backend and your server permissions. For interactive sign-in,
connect the share using your desktop first. Do not embed passwords in addresses.
The provider also accepts SFTP, FTP, FTPS, DAV and AFP where installed.

- Choose New file or New folder to create an empty item. Choose a file or
  a folder's Actions button to rename or permanently delete it. Deletion
  requires confirmation, bypasses Trash and only removes empty folders or files.
- Select local files before opening the share and choose Upload selected,
  or use Upload file to enter a local path. Choose a remote file and Download
  to save it in the local folder you left when connecting. Both operations keep existing names
  intact. Choose a different name if there is a conflict.
- To update an existing file, select one local file before connecting. Choose
  the remote file, then Replace with selected file and confirm. This requires
  a version tag (ETag) from the provider. Remote changes cannot be undone here.

Listings are limited to 10,000 entries or 4 MiB. Transfers time out after
10 minutes per file and other requests after 20 seconds. After cancellation
or a disconnect, reload the folder before retrying. The server may already
have applied changes, including some files in a batch upload.

## Removable media

File → Media settings sets defaults. The menu beside a device lets you
override individual choices. Hexface saves them in the `hexface-thunar`
Xfconf channel under `/media/default` or `/media/devices`. Overrides use
the device serial when available and otherwise the hardware location.
The primary instance handles new insertions. Use `--daemon` to keep watching
when all windows close.

Mount automatically is on by default. Open mounted folders and Offer to run
software start off. Saved global and per-device settings take precedence.
The first device snapshot is a baseline, so starting Thunar leaves existing
drives alone. Automatic mounting skips system volumes and drives UDisks
marks for manual mounting. If authorization is required, select the drive
in Places to ask the desktop agent. Background requests never prompt.

Enable only browsing to wait for another service to mount the folder.
Software on a medium always needs explicit approval.
The browser checks executable regular files named `.autorun`, `autorun`
or `autorun.sh` when you enable software offers.

Configure a command for a disc, camera, player, printer or supported USB
input device. Leave it blank to disable that handler. Commands run only
after approval. Put each placeholder in its own argument. Use `%d` for
the device node, `%m` for its mounted folder, `%u` for the folder URI and
`%%` for a literal percent sign. The first configured match wins in the
order shown in settings.

## File actions

The File and Edit menus act on the selection in the active pane. These actions can
change real files. Use a temporary folder when experimenting.

| Action | How to use it |
| --- | --- |
| Open | Ctrl+O opens selected items. Ctrl+Shift+O groups recommended and other applications. Command runs a program once with each path as a separate argument. Set default changes the association for that type. |
| Preview | In Icons view, supported images load as they become visible. Oversized or unsupported files retain their icons. |
| Properties | Alt+Enter shows metadata and counts folder contents. Closing the panel stops the count. Enter a numeric group ID or three octal permission digits, using a dash to preserve a class. Check recursion before applying. |
| Create | Ctrl+Shift+N creates a folder. File → New document offers an empty file and the files of the Templates folder. Edit has Duplicate and Create link. |
| Rename | F2 selects the stem. Edit the extension if needed. The dialog checks names as you type. Escape discards edits. |
| Transfer | Choose Copy into or Move into. The destination starts at the opposite pane when split. Resolve conflicts separately or apply a choice to the current job. |
| Jobs | Ctrl+J opens the shared Transfers window. Expand a job for details, pause, resume or cancel it. Closing a browser leaves pending decisions in Transfers. |
| History | Ctrl+Z undoes and Ctrl+Y redoes reversible changes in this window, moves to the Trash included. A changed path can block replay. |

Right-click a file, a selection, empty space or a device for actions at that
location. Shift+F10 opens the menu for keyboard focus. Properties separates
metadata, permissions and provider details. Only Apply changes writes edits.

Transfers compares incoming and existing files by name, date and size.
Supported images include previews. Keep both generates a free name.
Apply to all lasts for the current job. Each destination is checked again
before replacement. Closing the entire process ends the queue.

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
| Move to Trash | Delete asks, then sends the selection to the current volume’s Trash. If the bin is unavailable, the original stays in place. |
| Restore | Choose File → Browse Trash. Check the original path and deletion time, then choose Restore. Confirm missing folders or resolve a conflict if prompted. |
| Permanent removal | Shift+Delete and the menu entry **Delete permanently…** ask first. Empty Trash applies only to the items listed for that volume. Both operations are irreversible. |

The clipboard offers local file URIs, GNOME copied files, the KDE cut marker and
the paths as text. What was copied stays available after the last window closes,
until another program copies something.
Clipboard transfers between clients use the native display service. Dragging
is currently confined to the browser window. If the installed Wayland SDK
rejects a reused compositor handle, the browser reconnects once and keeps
panes and jobs. Clipboard ownership ends with the old connection.

Trash uses the freedesktop layout under the XDG data directory or a private
bin on the source filesystem. Deletion times use local time from
`/usr/bin/date`. Invalid metadata is reported and skipped during emptying.

## Desktop and session integration

The first process owns `org.hexface.Thunar` on the session bus. Additional
launches on the same display normally open tabs. Use `--window` for a new window,
`--standalone` for an independent browser or `--daemon` to keep the service alive
after the last window closes. Use `--quit` to stop the primary instance.

Start the first process with **`--file-manager`** to serve FileManager1, the
supported Thunar methods and a Trash indicator. Startup fails if another
process already owns a required name. This option leaves desktop defaults
unchanged. FileManager1 can reveal items, open folders and show properties.
The [compatibility methods](src/service.rs) cover folder and file dialogs,
preferences, transfers, Trash, bulk rename and termination.

Run `hexface-thunar --save-session` while the primary instance is open. Use
`--restore` on the next launch to reopen locations, split panes and active
tabs. The session manager can also request a save on logout. The snapshot at
`$XDG_CONFIG_HOME/hexface/thunar/session.json` stores up to 32 windows and
128 panes. Drag the separator beside the sidebar to resize it. The snapshot
keeps its width, the split ratio, each tab’s view mode and scroll position,
and the window size. X11 restores the position within an available work area.
Wayland leaves placement to the compositor. Missing local folders fall back
to a reachable parent. Offline network tabs offer a retry. Restoring a session
never replays file operations.

Edit → Preferences groups display, side pane, behavior, advanced options and
shortcuts. Edit Reload, Rename, Split view, Sidebar or Preview with F2–F5,
F7–F9, F11 or F12. Confirm a shortcut swap or keep both previous bindings.
Locked preferences show their policy state. F6 focuses the controls. Move with Tab, Shift+Tab
or the arrows, press Enter to activate and Escape to leave. The main controls
include Portuguese and Arabic translations. Right-to-left locales mirror
the layout and pointer targets.

## Bulk rename

Select items in one directory and choose Edit → Bulk rename. You can also
run `hexface-thunar --bulk-rename first.txt second.txt`. Reorder the list
by dragging the original names. Click the proposed name to edit it. Changing
the order recalculates the rule. To add another batch from the same folder,
select candidates above the table and drag one onto a row or use Add selected.
Duplicate names and occupied targets appear next to the affected rows.

| Rule | Effect |
| --- | --- |
| `number 1 3 File-` | Begin at File-001 and keep each file extension. |
| `lower`, `upper`, `title` | Change the case of the name. |
| `date` | Prefix the UTC modification date. |
| `insert 0 New-`, `remove 0 1` | Insert text or remove characters at a zero-based Unicode position. |
| `replace old=>new` | Replace literal matches. |

Apply rename becomes available when names are valid and free of conflicts.
A collision during execution stops the job. Inspect the current paths and
choose Retry or Roll back while the window is still open. Recovery never
overwrites items placed at those paths by another program.

## Actions and extensions

Right-click the selection or choose File → All file actions. Available choices depend
on file types, Send To entries and the installed mail handler. For a supported
image, choose an output to update its first workspace through Xfconf.
Properties shows image dimensions or launcher details when available.

Put one version 1 JSON file per provider in
`$XDG_CONFIG_HOME/hexface/thunar/providers/`. For example, a rename provider
can offer a preset for travel photos.

```json
{"version":1,"kind":"rename","name":"Trip photos","value":"number 1 3 Trip-"}
```

Use `property` or `preference` with a text `value` for read-only information.
A `menu` provider takes an `argv` array and optional `pattern` and `types` filters.
Native ThunarX shared libraries are unsupported. Incompatible providers appear
in Preferences and leave other providers available.

The browser also reads basic actions from `$XDG_CONFIG_HOME/Thunar/uca.xml`
with a name, command, patterns and file type tags. Placeholders `%f`, `%d`,
`%n` and `%u` expand to a file path, parent, name or URI. Use uppercase
placeholders as separate arguments for a list and `%%` for a percent sign.
Commands run directly with literal selection arguments. Only install actions
you trust.

## Development

The Rust library owns paths, folder snapshots and history. The Hexface
application package builds the command and hosts both window backends.
The upstream Thunar and thunar-volman archives are reference data only.
Restore them with `python3 tools/fetch_references.py` for report validation.

Run the model tests and isolated desktop checks from the repository root.
The native tests use Xvfb, xdotool and dbus-daemon. The service fixture also
uses Python GI, gdbus, dbus-monitor and xfconf-query on a private bus.
The storage check uses a simulated UDisks2 service and the system DAV
backend with a private in-memory WebDAV share on loopback. It verifies
binary transfers, stale versions, denied writes, conflicts and disconnects.
The simulated drive verifies silent mounting and interactive authorization
requests, cancellation, retry and the saved opt-out. The test also checks
for X11 worker queue errors. No physical drive is mounted or powered off.

```sh
cargo test --offline --locked -p hexface-thunar
python3 -B hexface-thunar/test_browser.py target/debug
python3 -B hexface-thunar/test_browser.py target/debug --input
python3 -B hexface-thunar/test_browser.py target/debug --locale
python3 -B hexface-thunar/test_browser.py target/debug --chrome
python3 -B hexface-thunar/test_browser.py target/debug --views
/usr/bin/python3 -B hexface-thunar/test_view_pixels.py target/debug
python3 -B hexface-thunar/test_browser.py target/debug --dialogs
python3 -B hexface-thunar/test_browser.py target/debug --queue
python3 -B hexface-thunar/test_browser.py target/debug --preferences
python3 -B hexface-thunar/test_browser.py target/debug --sidebar
/usr/bin/python3 -B hexface-thunar/test_services.py target/debug
/usr/bin/python3 -B hexface-thunar/test_storage.py target/debug
```

To test cross-filesystem moves, undo and cancellation, supply a writable second
filesystem distinct from the temporary directory.

```sh
THUNAR_TEST_SECOND_FS=/dev/shm cargo test --offline --locked -p hexface-thunar --test files cross_volume_move -- --ignored --exact
```

For a read-only inventory check, supply one or more already mounted USB
filesystem nodes on a machine running UDisks2. Replace the example node
with a device from your machine. The test requests no drive changes.

```sh
THUNAR_TEST_MOUNTED_USB='/dev/sdb1' cargo test --offline --locked -p hexface-thunar --test storage mounted_usb_inventory -- --ignored --exact
```

For Wayland, use the private Sway fixture. Set SWAY and SWAY_LIB to the
compositor binary and its library directory.

```sh
python3 -B tools/run_wayland_fixture.py --sway "$SWAY" --library-dir "$SWAY_LIB" -- /usr/bin/python3 -B hexface-thunar/test_browser.py target/debug --wayland
```
