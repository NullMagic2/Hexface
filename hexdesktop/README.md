# Hexdesktop

Hexdesktop is Hexface's independent Rust desktop component, built against the installed
HexTk development package. It owns desktop surfaces and compatible desktop commands.
The current runnable backend is X11; native Wayland work is tracked separately in XD57–XD64.

## Outputs

Desktop identities combine the selected X screen, native output identity and connector name.
Enumeration positions are used only to interpret legacy configuration. Live reconciliation
preserves surviving windows and places them with the SDK's exact scale and physical bounds.
Outputs with the same logical origin form a mirror set: primary wins, then largest logical
area, with a stable identity tie break. Monitor changes retire open menus and queued callbacks.
With no active outputs, the process retains its desktop-manager lease and bus name, removes
its own root window identity and waits for reconnection.

The installed SDK rejects RandR's zero legacy screen-size records when every output is off.
Only that case uses the existing Rust RandR observer to qualify zero active CRTCs. Servers
without RandR retain the SDK's selected-screen fallback. No installed SDK files are patched.

## Configuration

The `xfce4-desktop` channel uses the existing Rust Xfconf client over installed-SDK D-Bus.
A worker reads typed properties and live locks without blocking the UI. Defaults remain
observations, not implicit writes. Optional or delegated widget defaults remain unset until
explicitly configured; their consuming library/feature still needs its own qualification.
Unsupported keys are preserved and reported. Invalid values retain the previous valid
observation or the source default and produce a diagnostic.

Legacy `/backdrop/screenN/monitorN/` properties migrate into named monitor/workspace paths.
Migration converts 16-bit colors to RGBA, maps `image-path` and `image-show`, and fixes the
source's renamed bundled wallpaper paths. Existing destination values win. Locked, failed,
concurrently edited or disconnected-monitor migrations retain recoverable legacy data and
leave the migration version unfinished. Successful destinations are read back before cleanup.
Reconnection retries incomplete migrations. Xfconf supplies no multi-property transaction or
compare-and-swap: a concurrent edit can still occur after the final check, and a failure can
leave a completed prefix of a migration or multi-output wallpaper update.

Explicit channel values currently drive native menu visibility, file-icon visibility/size,
tooltips/custom font size, and the current wallpaper/manual-next command. Wallpaper writes
check the observed owner, current value and live lock, then require readback. Complete
workspace/timer behavior, icon models/layout migration, file/device actions and menu-tree
parity remain their own milestone contracts. These settings are stored and validated without
claiming their future consuming feature is implemented.

The bounded `scales.hexdesktop.json` native action profile remains the fallback for actions
without an explicit Xfconf override. `scales.json` remains the separate exact-scale profile;
the desktop does not rewrite it. See the [milestone report](../reports/hexdesktop-milestones.html).
