# hexface-core

Hexface shares desktop settings through one Rust package. The library separates configuration storage from the Xfconf session service. Both commands start without a display.

**Development use only.** Run `hexconfd` on a private session bus. Its settings live in memory and disappear on exit. It does not read system policy or write XML. No activation file is installed. The daemon exits if another process owns `org.xfce.Xfconf`.

## Build and try it

From the Hexface repository root with the HexTk development SDK installed, run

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
```

The interoperability check needs Python with PyGObject, dbus-daemon, xfconf-query and xfconfd. Set `XFCONFD` if the reference daemon is installed outside the default Debian amd64 path. The check launches separate private buses and temporary profiles. It compares the interface and errors, races providers, tests typed data and observes change signals.

See the [Core milestones](../reports/hexface-core-milestones.html) for the remaining work.
