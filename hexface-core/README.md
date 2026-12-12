# hexface-core

Hexface shares desktop settings through one Rust package. The library separates configuration storage from the Xfconf session service. Both commands start without a display.

**Development use only.** By default, `hexconfd` reads and writes Xfconf channel files. Use `--memory` for a disposable demo. A private bus alone does not isolate files. No activation file is installed. The daemon exits if another process owns `org.xfce.Xfconf`.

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

From the Hexface repository root with the HexTk development SDK and libxml2 development files installed, run

```sh
cargo build --offline --locked -p hexface-core
dbus-run-session -- sh -eu -c '
  target/debug/hexconfd --memory &
  pid=$!
  trap "kill $pid 2>/dev/null || true" EXIT
  gdbus wait --session --timeout 5 org.xfce.Xfconf
  xfconf-query -c example -p /message -n -t string -s "Hello Hexface"
  target/debug/hexconf -c example -p /message
'
```

`hexconf` currently reads one property with HexTk. The full query and editing interface is planned for M05. The daemon accepts scalar values, mixed arrays of basic values and string vectors. The installed HexTk channel client reads scalars and mixed arrays. Use a D-Bus client for the distinct string-vector type.

## Checks

```sh
cargo test --offline --locked -p hexface-core
/usr/bin/python3 hexface-core/test_service.py target/debug
/usr/bin/python3 hexface-core/test_storage.py target/debug
/usr/bin/python3 hexface-core/test_lifecycle.py target/debug
```

The private client test needs dbus-run-session, Python 3 and libxfconf. It checks controls, typed reads and a daemon restart with an edit pending. The interoperability check needs Python with PyGObject, dbus-daemon, xfconf-query and xfconfd. Set `XFCONFD` if the reference daemon is installed outside the default Debian amd64 path. The check launches separate private buses and temporary profiles. The suites compare the interface and errors, race providers, observe two subscribers, reopen XML with xfconfd and exercise retry and shutdown. Rust tests advance the idle clock and inject write and rename failures.

See the [Core milestones](../reports/hexface-core-milestones.html) for the remaining work.
