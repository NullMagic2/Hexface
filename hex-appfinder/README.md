# hex-appfinder

Find an installed application by name or run a command with quoted arguments. Start the finder after building Hexface with the installed HexTk development SDK.

```sh
./target/debug/hex-appfinder
./target/debug/hex-appfinder --collapsed --disable-server
```

The managed aliases `xfce4-appfinder` and `xfrun4` start the full finder and compact Run window respectively. The session host accepts `--applications` and `--collapsed`. All entry points use the same Rust service.

Both interfaces use HexTk’s SearchEntry for text and cursor movement. On X11, a ListBox and an IconView share the selected application across list and grid views. On Wayland, a ToggleButton switches between Find and Run. Both results and Run suggestions use ListBox rows, with the compositor positioning the popup.

## Choosing a display

On X11, both panel entries and the finder shortcuts use the same service. The managed installation adds an Application Finder desktop entry and a hidden Run entry. The commands share the session executable. Upgrading preserves user settings and refuses foreign replacements.

On Wayland, use the prebuilt **libhextk-dev 0.6.0-4** with **libhextk-wayland-dev 0.6.0-1**. A Wayland session selects native windows, including when XWayland is also available. Pass `--display "$DISPLAY"` to select X11 explicitly. A different display opens independently.

The native Wayland window supports search, Run, keyboard selection, a completion popup, desktop file drag offers and launching. F2 sends the selected URI to the editor. Activation tokens depend on compositor support. Use `--status-file PATH` to inspect protocol support, focus, scale and color handling. Keep this diagnostic file private because it includes the search text.

The full preferences editor, category pane and internal accessibility tree described below use the X11 interface. The external accessibility bridge and native Wayland editor parenting remain unavailable. The compositor handles final output conversion.

## Service behavior

- The first instance owns `org.xfce.Appfinder` on the session bus. Other clients use `OpenWindow`, `ToggleWindow` or `Quit` at `/org/xfce/Appfinder`. Each open replaces the startup ID, even when raising an existing window. A client targeting another X11 display opens independently there and leaves the service on its original display.
- With both `/enable-service` and `/single-window` enabled in the `xfce4-appfinder` Xfconf channel, opening again raises the current window in its existing mode. Use `-t` to close or reopen it. Both settings default to true. Disabling either permits independent windows, up to 32 per process.
- `--daemon` loads the catalog without creating a window. The first client selects the mode. Disabling the service retires the owner after the last window closes. `--quit` requests acknowledged shutdown and fails if there is no owner.
- `--disable-server` opens an independent window. A visible launch also works independently if the session bus is unavailable. As in xfce4-appfinder 4.20.0, `--replace` accepts the option without taking over another process.
- Help and version work without a display. A failed request after delivery is never replayed automatically.

## Applications and categories

The expanded finder shares one background catalog between windows. It reads XDG menu pools, groups nested entries under their outer category and retains each desktop ID once. Identically named applications remain distinct. Menu and desktop file changes are sampled every 900 ms, with a fresh check before activation. Search and category choices belong to each window.

The category pane starts hidden, following xfce4-appfinder 4.20.0. In the `xfce4-appfinder` Xfconf channel, set `/hide-category-pane` to false to show it. Set `/remember-category` to true to restore `/last/category` on open. Missing categories fall back to All Applications.

### History and bookmarks

Right-click an application to add or remove its bookmark. The Bookmarks category updates across open windows. Bookmarks use the desktop ID, so applications with identical names stay distinct. A hidden or missing launcher disappears from the list and can reappear if restored.

Run stores successful commands once, preserving the original quotes. Activate a Commands History row to run it again. **Clear history** asks for confirmation and leaves bookmarks and launch counts intact. Set `/save-history` to false on the `xfce4-appfinder` channel to stop recording new commands. The finder respects matching actions' save flags.

| Data | XDG location |
| --- | --- |
| Commands | `$XDG_CACHE_HOME/xfce4/appfinder/history` |
| Launch counts and timestamps | `$XDG_CACHE_HOME/xfce4/appfinder/frecency` |
| Bookmarked desktop IDs | `$XDG_CONFIG_HOME/xfce4/appfinder/bookmarks` |

The defaults are `~/.cache` and `~/.config`. The collector checks for external edits, replacements and deletions. Each file is limited to 1 MiB. Invalid history records are skipped individually.

### Desktop files

- **Edit** opens the selected file in `exo-desktop-item-edit`. The finder passes the literal file URI and window ID.
- **Revert** asks before deleting a user override with a system launcher underneath it. The finder checks for a replacement again when you confirm.
- **Hide** writes `Hidden=true` under `$XDG_DATA_HOME/applications` (normally `~/.local/share/applications`). For a system application, remove the new override file to restore it. For an existing personal launcher, remove the added line. The confirmation identifies the exact path.

## Search and completion

Search by title, description, generic name, keyword or the command before its first percent sign. Application searches use Unicode normalization and case folding. Try two parts in order, such as `CReader` for Café Reader. Commands preserve case in the first part and ignore case in a lowercase suffix.

Patterns support groups, alternatives, character ranges, anchors and repetition. Lookaround and backreferences are unsupported. Pattern matching is limited to 96 bytes and split matching to 128 characters. Longer searches use literal matching through 1024 bytes.

Enable `/sort-by-frecency` to rank applications by launch count and age. Only successful desktop launches increase the count. Otherwise, matches in titles come first, with ties sorted by title and desktop ID.

Run completes the common prefix of visible commands. Select a row to fill the field or Ctrl-select to run it. Escape and Tab dismiss suggestions without launching. Set `/disable-completion` to true to hide the popup while keeping inline completion.

## Using the finder

On X11, the clear icon in the search field removes the current query. The adjacent Run and Find buttons switch the same window between command entry and application search. Switching to search keeps the typed prefix and drops an unaccepted completion. Drag the divider to resize the category pane. The expanded height is remembered separately from the compact window.

| Shortcut | Action |
| --- | --- |
| Ctrl+, | Open preferences |
| Ctrl+L | Focus the entry and select its contents |
| Up or Ctrl+P in the search entry | Switch to Run |
| Down or Ctrl+N in the entry | Expand Run or move to results when the suggestion popup is closed |
| Ctrl+1 or Ctrl+2 | Choose grid or list |
| Ctrl+plus, Ctrl+minus or Ctrl+0 | Increase, decrease or reset the item icon size |
| Left and Right | Move between categories and results or across grid cells |
| Escape | Dismiss suggestions, cancel a drag or close the window |

Double-click an application to launch it, or enable `/single-click-execute` in the `xfce4-appfinder` channel. Dragging an application offers its desktop file as a URI. Commands have no file to drag. Other settings include `/generic-names`, `/text-beside-icons`, `/always-center`, `/hide-window-decorations` and `/close-on-focus-lost`.

## Launching applications and commands

Press Enter or click Launch to start the selection and close the finder. With no selection, only a matching custom action can launch from search. Right-click to launch without closing, or choose a named action from the desktop file. The finder checks the desktop ID and action again before starting it. It passes the working directory, terminal preference, GPU environment and startup notification to the new program.

In Run, try `LANG=C printf '%s' "two words"`. Leading assignments apply only to that child. Use a letter or underscore first and letters, digits or underscores thereafter. Empty values and additional equals signs are allowed. Variable references such as `$HOME` and `${HOME}` expand outside single quotes, and an initial `~/` resolves to your home directory. Expansion preserves argument boundaries. Pipes, redirection, wildcards and command substitution have no shell behavior.

Run rejects missing programs, invalid assignments, unmatched quotes and undefined variables. This is stricter than the Xfce parser. Edit the input to clear the error and retry. A cache write failure after startup never repeats the launch.

## Preferences and custom actions

Open **Preferences** or press **Ctrl+,**. General settings apply immediately. Locked and invalid properties are disabled. **F1** opens Help. **Ctrl+N** starts a new action and **Ctrl+S** saves it. Closing the window returns focus to the finder.

In **Custom actions**, select a rule or choose **New**. Choose Prefix or Regular expression, enter a pattern and command, then click **Save**. Reload discards a draft if another editor has changed the rules. Confirm removal by pressing **Remove** again. An empty list disables all actions. **Restore defaults** resets the list after confirmation.

A missing list on the `xfce4-appfinder` channel enables five `exo-open` actions. They handle file and web URIs, terminal commands (`$`), Wikipedia (`!w`), manual pages (`#`) and absolute paths (`/`). Prefix rules take priority over expressions. Both groups use reverse pattern order. Run and saved history use the same rules. Only the original input is eligible for history, subject to both save settings.

- Prefix commands substitute `%s` for the suffix without leading whitespace, `%S` for the full input and `%%` for a percent sign. A final percent sign is literal. Unknown pairs are discarded.
- Expressions support anchors, alternation, groups, character ranges, `\w`, `\s`, `\d` and greedy repetition. Use `\0` for the match and `\1` or `\g<1>` for a group. The bounded Rust matcher omits lookaround, named groups, lazy repetition and pattern backreferences. Invalid references and match limits stop dispatch.
- Quote substitutions that should stay in one argument. The result goes through the Run argument parser. Input, patterns and templates allow 4096 bytes each. Expansion allows 16 KiB. The limits are 256 rules, 32 capture groups, eight nested groups and 2048 compiled instructions per expression.

## Check M01 through M08

Run from the project root with Xvfb, xauth, X11 utilities including xwd, xdotool, D-Bus, gdbus and Xfconf available. The window test uses PyGObject and GTK 3 for its independent drop receiver. The fixture uses a temporary home, installation prefix, private buses and virtual display.

```sh
python3 apps/hexface/tests/fixtures/appfinder.py target/debug/hex-appfinder target/debug/hextk-desktop-session
python3 apps/hexface/tests/fixtures/appfinder.py target/debug/hex-appfinder target/debug/hextk-desktop-session --catalog
python3 apps/hexface/tests/fixtures/appfinder.py target/debug/hex-appfinder target/debug/hextk-desktop-session --search
python3 apps/hexface/tests/fixtures/appfinder.py target/debug/hex-appfinder target/debug/hextk-desktop-session --windows
python3 apps/hexface/tests/fixtures/appfinder.py target/debug/hex-appfinder target/debug/hextk-desktop-session --launch
python3 apps/hexface/tests/fixtures/appfinder.py target/debug/hex-appfinder target/debug/hextk-desktop-session --storage
python3 apps/hexface/tests/fixtures/appfinder.py target/debug/hex-appfinder target/debug/hextk-desktop-session --actions
python3 apps/hexface/tests/fixtures/appfinder.py target/debug/hex-appfinder target/debug/hextk-desktop-session --integration
```

Run the native checks with Sway installed. The limited run omits drag, activation and color protocols. The separate XWayland check also needs Xwayland and xauth.

```sh
for mode in "" --limited --xwayland
do
  python3 tools/run_wayland_fixture.py --sway "$(command -v sway)" -- \
    python3 apps/hexface/tests/fixtures/appfinder_wayland.py target/debug/hex-appfinder $mode
done
```

## Reference source

The [source inventory](../reports/hex-appfinder-source-baseline.json) identifies the xfce4-appfinder 4.20.0 archive and every extracted file. Upstream code is reference material. Hexface uses the installed HexTk development package for its Rust components.

From the Hexface repository root, restore the reference files and verify the report with the following commands.

```sh
python3 tools/fetch_references.py
python3 tools/xfce_behavior_matrix.py --data milestones/hex-appfinder-milestones.json --output milestones/hex-appfinder-milestones.html --check
```

Track remaining list, grid and Wayland controls in the [project-wide native widget milestones](../milestones/hexface-native-widgets-milestones.html).

Edit the [milestone data](../milestones/hex-appfinder-milestones.json) and use `--render` to regenerate the HTML. Keep the overview's evidence hashes and anchors current when changing the milestone data. Testing and source discovery earn no implementation credit.
