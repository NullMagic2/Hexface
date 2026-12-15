# hexface-core

Hexface shares desktop settings through one Rust package. The library separates configuration storage from the Xfconf session service. The configuration commands run without a display.

**Development use only.** By default, `hexconfd` reads and writes Xfconf channel files. Use `--memory` for a disposable demo. A private bus alone does not isolate files. Activation metadata is opt-in and scoped to a managed profile. The daemon exits if another process owns `org.xfce.Xfconf`.

## Storage and policy

The default `xfce-perchannel-xml` provider reads `xfce4/xfconf/xfce-perchannel-xml/CHANNEL.xml` under the XDG configuration roots. The first directory in `XDG_CONFIG_DIRS` has the highest system priority. User overrides come from `XDG_CONFIG_HOME` or `~/.config`. Only system files can lock channels and individual properties.

Policy uses the current account and explicit group members from `id` and `getent group`. Lists use semicolons and `@group` names. A nonempty `unlocked` list takes priority. Xfconf 4.20 treats `*` literally. Restart the daemon after changing policy or defaults.

Repeat `-b ID` to combine providers. Reads use the first available value and writes go to the first provider. All providers contribute locks and participate in resets. For example, `-b memory -b xfce-perchannel-xml` can reset disk overrides. Use `--memory` alone to avoid disk access.

## Changes and saving

A successful write is visible to clients immediately. The first pending edit starts a five-second timer shared by all XML channels. Later edits join that batch. The daemon saves only the latest user overrides. XML stores string vectors as arrays of strings.

Resetting a property reveals any inherited value. Recursive resets preserve locked settings and unrelated branches. Subscribers receive changes after the method reply. Children are reported before their parent, in sibling creation order.

The daemon writes a private sibling file, syncs it, checks the close and renames it over the original. Malformed or symlinked channels are rejected. If another process changes the file, the daemon reports a conflict on standard error. Pending changes stay readable and retry every five seconds. Resolve the conflict before stopping the daemon.

The service exits after 300 idle seconds when no saves remain pending. It flushes on session bus loss, name loss or a HUP, INT, QUIT or TERM signal. If the final flush fails, the daemon reports the error and exits unsuccessfully. A forced kill can lose pending edits.

## Shared settings

Hexface routes its Xfconf imports through `hexface_core::config`. Use `Channel::shared` to share one background connection per session and channel, or `Channel::independent` for a separate observer. A base such as `/panel` scopes reads, edits and subscriptions to descendants. Both `size` and `/size` resolve to `/panel/size`. Each subscription coalesces changes since its previous snapshot.

On the UI thread, retain a `Binding` and call `sync()` during updates. A check button submits changes automatically. Custom views call `change` on local edits and return false from their callback when the view is gone. Dropping or unbinding disconnects the control. RGBA values use four finite doubles from 0 to 1 including alpha.

Use `XfconfChannel` for synchronous workers and command line tools. Both APIs keep missing values distinct from false, zero and empty strings. Typed reads use the supplied default for missing or incompatible properties. Integers require the exact width and sign. A string list requires an array containing only strings. For mixed scalar arrays use `Vec<XfconfValue>`. Named layouts validate every field in order before writing a single array.

A live channel reports unavailability while loading or reconnecting. Edits return a receiver for the result. The worker checks the displayed value and provider before writing, then refreshes even after rejection. Xfconf has no atomic compare-and-set, so concurrent writers can still race. An interrupted edit can have taken effect on the old provider. Core never retries a write on a new owner. Explicitly supplied bus connections remain pinned.

## Build and try it

From the Hexface repository root with the HexTk development SDK, GLib and libxml2 development files installed, run

```sh
cargo build --offline --locked -p hexface-core --no-default-features
dbus-run-session -- sh -eu -c '
  target/debug/hexconfd --memory &
  pid=$!
  trap "kill $pid 2>/dev/null || true" EXIT
  gdbus wait --session --timeout 5 org.xfce.Xfconf
  target/debug/hexconf -c example -p /message -n -t string -s "Hello Hexface"
  xfconf-query -c example -p /message
  target/debug/hexconf -c example -p /panel/visible -n -t bool -s true
  target/debug/hexconf -c example -p /panel/visible -T
  target/debug/hexconf -c example -p /panel/size -n -t int -s 40 -t int -s 56
  target/debug/hexconf -c example -lv
  target/debug/hexconf -c example -p /panel -rR
'
```

## Command line

Use `hexconf -l` to list channels, `-c CHANNEL -lv` for sorted properties and values, and `-p PATH` to read one value. Add `-m` to monitor a channel, optionally filtering by literal path prefix. Interrupt with Ctrl+C. Monitoring stops if the provider or session bus disappears.

Create properties with `-n` and one `-t TYPE` per `-s VALUE`. Existing values supply the types when omitted. Use `-a` for a one-item array and `-T` to invert a boolean. Use `-r` to reset a value. Only `-rR` includes descendants. Selecting `/` resets the whole channel.

The command rejects conflicting actions, overflowing values and locked reset selections before writing. Use `double` for floating point. The 16-bit integer options preserve the number supplied, including on systems where the reference client converts it to zero. For parity with Xfconf 4.20, verbose monitors show `(null)` for arrays. Read the property or use `-lv` for the elements.

## GSettings and existing clients

`hexface_core::config::gsettings::Backend` uses the `gsettings` channel and absolute schema keys. Pass a definite GLib signature and GVariant text to `write`. Basic values, variant arrays and string vectors use native Xfconf types. Tuples and dictionaries use the original module’s serialized text format. Missing, incompatible or default-only reads return `None` so the caller can apply the schema default.

`write_tree` validates all values and locks first, then applies keys in order. A transport failure can leave earlier keys committed. `sync` orders messages without forcing a disk save. Retain one subscription token per listener. A local change omits its originating token. Unsubscribing clears queued deliveries for that listener. Drop the backend on shutdown or provider loss and open a fresh one to reconnect.

Existing applications keep using libxfconf and the optional Xfconf GIO module. They communicate with `hexconfd` over the Xfconf D-Bus interface. Core exports a Rust API and installs no replacement C library or GIO module. Keep the distribution’s provider active for sessions outside the managed profile.

## Resources and RC files

Use `utils::resources::Resources::from_environment()` for XDG lookups. A temporary search path stays at the end of its resource list until its guard is dropped. Saves use the user directory, even during an override.

Use `utils::rc::RcFile::layered` to edit user values over system defaults. Select a group before reading or writing. Deleting a user entry reveals its inherited value. Call `flush()` or `close()` explicitly to save. A failed flush leaves the edits available for retry. Calling `rollback()` restores the last saved values immediately. Dropping the handle discards pending edits.

`utils::locale::Languages` selects localized entries, files, directories and singular gettext messages without changing the process locale. Missing or unreadable catalogs and unsupported encodings fall back to the source string when no usable translation remains.

## Kiosk permissions

```sh
target/debug/hexface-kiosk-query xfce4-session Shutdown SaveSession
```

The query and session manager share the same policy reader. It uses the current OS account and supplementary groups. Under `/etc/xdg/xfce4/kiosk`, ungrouped entries in `MODULE.kioskrc` override the module section of `kioskrc`. Missing entries inherit `[General]` → `Default`, which defaults to `ALL`. Rules accept `ALL`, `NONE` or comma-separated users and `%group` names. Malformed files and duplicate entries raise an error. Xfconf property locks remain independent.

## Files and launching applications

Use `utils::desktop::Exec::parse` on the unescaped Exec value. Pass file URIs, labels and icons through `Fields` so these values remain separate arguments. The panel uses `launch_plans` for single-file fan-out and selection validation. Appfinder uses `parse_arguments` for Run commands. Simple configuration strings use the separate Xfce rules in `utils::text::expand_variables`.

`utils::launch::spawn` applies the selected display and fresh startup context. Appfinder obtains Wayland activation tokens through the installed HexTk client. Startup feedback ends at exit, on launch failure or after 30 seconds. Each successful spawn has one completion receiver. The watcher reaps the child even when the caller drops the receiver.

`utils::files` provides personal thumbnail cache names and shared paths for local files. Use `utils::trust::checksum` to identify reviewed launcher content, then pass that digest to `set_trusted`. The GVFS backend uses the same metadata key as XFCE. Only `Ok(true)` from `is_trusted` indicates approval. A missing metadata backend returns an unsupported error. The trust helpers never execute a launcher.

## Shared HexTk controls

Keep the handles in `hexface_core::ui` on the UI thread. Use `dialogs::Prompt::show_on` with the application runtime to track work areas. Check `answer()` for an explicit decision before closing tabs or applying a destructive operation. Escape, window dismissal and parent loss cancel the operation. Use `help::Help::begin_on` and poll for browser completion. The online manual preference lives in `xfce4/help.rc`.

Keep one `actions::Actions` owner for a window’s commands. Recreate menu and toolbar widgets from the owner as needed. The desktop Create dialog uses `filename::FilenameInput` for validation, Ctrl+Z and delayed whitespace warnings. File operations still validate the final name independently.

Collect `about::SystemInfo::current()` off the UI thread. Build `about::About::hexface(info).view(...)` on the UI thread and call `placement::present` once. The window follows changing work areas and keeps its logical size. HexTk provides scale and icon resources. The compositor handles the final output color conversion.

## Keyboard shortcuts

Use `shortcuts::Registry::session()` on a worker or use `Registry::at` with a private bus. Register `commands` or `xfwm4` to initialize a provider. The registry reads `xfce4-keyboard-shortcuts`, preserves custom settings and reports revisions through `poll`. A provider can be unregistered without erasing the saved bindings. The application and window manager can read older profiles without changing them.

Use `edit` or `reset` to preview a change, then `apply` the proposal with an explicit decision. Passing an old accelerator with no replacement clears it. Use `OverlapGroups` only for mutually exclusive contexts. Reopen a stale proposal before confirming it. Xfconf writes one property at a time, so a transport failure during a multi-key change can require reloading the profile.

Keep a `capture::Capture` handle alive on the UI thread while the editor has focus. On X11 the keyboard lease ends on acceptance, cancellation or device loss. On Wayland use focused input for recording and the [GlobalShortcuts portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.GlobalShortcuts.html) for global requests. The compositor decides which shortcuts it grants. The worker reports an unavailable portal and does not attempt an XWayland grab.

## Checks

```sh
cargo test --offline --locked -p hexface-core --no-default-features
/usr/bin/python3 hexface-core/test_service.py target/debug
/usr/bin/python3 hexface-core/test_deployment.py target/debug
/usr/bin/python3 hexface-core/test_storage.py target/debug
/usr/bin/python3 hexface-core/test_lifecycle.py target/debug
/usr/bin/python3 hexface-core/test_query.py target/debug
```

The launch checks use Python 3, dbus-run-session, GLib, GIO and GVFS. They use temporary profiles for both the metadata daemon and the local-only backend.

The utility checks use libxfce4util.so.7, the pt_BR.utf8 locale and /usr/sbin/xfce4-kiosk-query. They also compile the pinned libxfce4util 4.20.1 query tool with its policy directory redirected to a temporary profile.

The GSettings integration test builds the original Xfconf 4.20.0 module in a temporary directory with a C compiler, pkg-config, GIO development files, glib-compile-schemas and libxfconf-0.so.3. It runs a disposable schema against both providers.

The private client test needs dbus-run-session, Python 3 and libxfconf. It checks controls, typed reads and a daemon restart with an edit pending. The interoperability check needs Python with PyGObject, dbus-daemon, xfconf-query and xfconfd. Set `XFCONFD` if the reference daemon is installed outside the default Debian amd64 path. The check launches separate private buses and temporary profiles. The suites compare the interface and errors, race providers, observe two subscribers, reopen XML with xfconfd and exercise retry and shutdown. Rust tests advance the idle clock and inject write and rename failures.

See the [Core milestones](../milestones/hexface-core-milestones.html) for implementation coverage and verification scope.

## Desktop services

Use `services::session::Endpoint::environment` and `connect_async` for an optional local ICE/XSMP connection. Leave startup independent of the worker. Pass complete argument vectors to `publish`, including the assigned client ID in the restart command. Drive `Client::run` on that worker. On Save, write state with `save_state` and call `done`, or request phase two. Cancellation ends the pending save. Reconnect with the last ID after a disconnect. Only filesystem Unix sockets and the Hexface manager’s little-endian protocol are supported.

For an X11 session without an existing clipboard manager, run `hexconfd --clipboard-x11 "$DISPLAY"` as a separate process. SAVE_TARGETS stores transferable formats in memory until ownership changes or this process stops. The limits are 128 target IDs, 1 MiB per format, 8 MiB total and five seconds for conversion. The X11 service does not control native Wayland selections. That requires compositor support.

`services::power::discover` queries logind and uses ConsoleKit when logind is absent. Only the session manager dispatches power actions. Use `services::signals::Guard` for process signals and retain its watch for the main loop lifetime. On a bus worker, balance each `Inhibitors::acquire` with `release` and call `refresh` after owner changes and every ten seconds while presenting. Lock requests require a positive active-state reply. The locker and power manager remain external services.

## Managed profiles and rollback

Use an absolute private directory per managed session. To try the switch on disposable settings, run this example from the build directory containing the binaries. Set `XFCONFD` when the distribution daemon is elsewhere.

```sh
(
  set -eu
  sandbox=$(mktemp -d)
  export XDG_CONFIG_HOME="$sandbox/config" XDG_CONFIG_DIRS="$sandbox/defaults"
  managed="$sandbox/provider"
  ./hexconfd --profile "$managed" select-xfce "${XFCONFD:-/usr/lib/x86_64-linux-gnu/xfce4/xfconf/xfconfd}"
  ./hexconfd --profile "$managed" select-core
  ./hexconfd --profile "$managed" run ./hexconf -c demo -p /name -n -t string -s Hexface
  ./hexconfd --profile "$managed" rollback
  ./hexconfd --profile "$managed" run xfconf-query -c demo -p /name
)
```

Each selection writes one activation entry in a new directory and switches the `current` link atomically. Keep previous directories and binaries available for rollback. The optional `--user-unit` flag on either selection also stages a matching systemd user unit under `current/config/systemd/user`. The private runner uses direct D-Bus activation. It never installs or enables a host unit.

`run` holds the profile lock, creates a bus with just the selected activation directory, verifies the owner executable and starts the command. Use one foreground command for the session lifetime. `verify` checks an existing bus without starting or replacing a service. An external session integrator must choose a single activation entry for org.xfce.Xfconf before launching clients. Keep unrelated session services in their own search paths.

For migration, stop writers and back up the entire configuration tree first. Try a copy with the same XDG defaults and account. Selection and startup preflight the XML files. If validation fails, keep the original files and repair a copy of the named channel. Rollback reselects the previous provider and retains compatible edits. Restore the backup separately to undo data changes. Never run both daemons against the same writable files. Existing libxfconf, GTK and GIO clients can stay installed.
