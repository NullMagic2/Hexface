# hex-appfinder

Find an installed application by name or run a command with quoted arguments. Start the X11 finder after building Hexface with the installed HexTk development SDK.

```sh
./target/debug/hex-appfinder
./target/debug/hex-appfinder --collapsed --disable-server
```

The managed aliases `xfce4-appfinder` and `xfrun4` start the full finder and compact Run window respectively. The session host accepts `--applications` and `--collapsed`. All entry points use the same Rust service.

## Service behavior

- The first instance owns `org.xfce.Appfinder` on the session bus. Other clients use `OpenWindow`, `ToggleWindow` or `Quit` at `/org/xfce/Appfinder`. A new window receives the caller's startup ID.
- With both `/enable-service` and `/single-window` enabled in the `xfce4-appfinder` Xfconf channel, opening again raises the current window in its existing mode. Use `-t` to close or reopen it. Both settings default to true. Disabling either permits independent windows, up to 32 per process.
- `--daemon` loads the catalog without creating a window. The first client selects the mode. Disabling the service retires the owner after the last window closes. `--quit` requests acknowledged shutdown and fails if there is no owner.
- `--disable-server` opens an independent window. A visible launch also works independently if the session bus is unavailable. As in xfce4-appfinder 4.20.0, `--replace` accepts the option without taking over another process.
- Help and version work without a display. A failed request after delivery is never replayed automatically.

## Applications and categories

The expanded finder shares one background catalog between windows. It reads XDG menu pools, groups nested entries under their outer category and retains each desktop ID once. Identically named applications remain distinct. Menu and desktop file changes are sampled every 900 ms, with a fresh check before activation. Search and category choices belong to each window.

The category pane starts hidden, following xfce4-appfinder 4.20.0. In the `xfce4-appfinder` Xfconf channel, set `/hide-category-pane` to false to show it. Set `/remember-category` to true to restore `/last/category` on open. Missing categories fall back to All Applications.

Bookmarks and Commands History read existing Xfce files. Selecting a history row copies its text to the Run field. Use Run to execute it. Bookmark editing, history writing, the grid view and native Wayland support have separate goals in the [U03 milestone report](../reports/hex-appfinder-milestones.html).

## Search and completion

Search by title, description, generic name, keyword or the command before its first percent sign. Application searches use Unicode normalization and case folding. Try two parts in order, such as `CReader` for Café Reader. Commands preserve case in the first part and ignore case in a lowercase suffix.

Patterns support groups, alternatives, character ranges, anchors and repetition. Lookaround and backreferences are unsupported. Pattern matching is limited to 96 bytes and split matching to 128 characters. Longer searches use literal matching through 1024 bytes.

Enable `/sort-by-frecency` to rank applications by launch count and age. Only successful desktop launches increase the count. Otherwise, matches in titles come first, with ties sorted by title and desktop ID.

Run completes the common prefix of visible commands. Select a row to fill the field or Ctrl-select to run it. Escape and Tab dismiss suggestions without launching. Set `/disable-completion` to true to hide the popup while keeping inline completion.

## Check M01 through M03

Run from the project root with Xvfb, xauth, X11 utilities including xwd, xdotool, D-Bus, gdbus and Xfconf available. The fixture uses a temporary home, installation prefix, private buses and virtual display.

```sh
python3 apps/hexface/tests/fixtures/appfinder.py target/debug/hex-appfinder target/debug/hextk-desktop-session
python3 apps/hexface/tests/fixtures/appfinder.py target/debug/hex-appfinder target/debug/hextk-desktop-session --catalog
python3 apps/hexface/tests/fixtures/appfinder.py target/debug/hex-appfinder target/debug/hextk-desktop-session --search
```

## Reference source

The [source inventory](../reports/hex-appfinder-source-baseline.json) identifies the xfce4-appfinder 4.20.0 archive and every extracted file. Upstream code is reference material. Hexface uses the installed HexTk development package for its Rust components.

From the Hexface repository root, restore the reference files and verify the report with the following commands.

```sh
python3 tools/fetch_references.py
python3 tools/xfce_behavior_matrix.py --data reports/hex-appfinder-milestones.json --output reports/hex-appfinder-milestones.html --check
```

Edit the [milestone data](../reports/hex-appfinder-milestones.json) and use `--render` to regenerate the HTML. Keep the overview's evidence hashes and anchors current when changing the milestone data. Testing and source discovery earn no implementation credit.
