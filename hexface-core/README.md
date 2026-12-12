# hexface-core

Hexface shares desktop settings through one Rust package. The library separates configuration storage from the Xfconf session service. Both commands start without a display.

**Development use only.** By default, `hexconfd` reads and writes Xfconf channel files. Use `--memory` for a disposable demo. A private bus alone does not isolate files. No activation file is installed. The daemon exits if another process owns `org.xfce.Xfconf`.

## Storage and policy

The default `xfce-perchannel-xml` provider reads `xfce4/xfconf/xfce-perchannel-xml/CHANNEL.xml` under the XDG configuration roots. The first directory in `XDG_CONFIG_DIRS` has the highest system priority. User overrides come from `XDG_CONFIG_HOME` or `~/.config`. Only system files can lock channels and individual properties.

Policy uses the current account and explicit group members from `id` and `getent group`. Lists use semicolons and `@group` names. A nonempty `unlocked` list takes priority. Xfconf 4.20 treats `*` literally. Restart the daemon after changing policy or defaults.

Repeat `-b ID` to combine providers. Reads use the first available value and writes go to the first provider. All providers contribute locks and participate in resets. For example, `-b memory -b xfce-perchannel-xml` can reset disk overrides. Use `--memory` alone to avoid disk access.

Current saves are synchronous. The daemon refuses malformed channels, symlinked channel files and writes over externally changed files. Deferred saves and shutdown handling belong to M03. XML stores string vectors as arrays of strings.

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
```

The interoperability check needs Python with PyGObject, dbus-daemon, xfconf-query and xfconfd. Set `XFCONFD` if the reference daemon is installed outside the default Debian amd64 path. The check launches separate private buses and temporary profiles. It compares the interface and errors, races providers, tests typed data and observes change signals.

See the [Core milestones](../reports/hexface-core-milestones.html) for the remaining work.
