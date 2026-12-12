# hex-power_management

Hexface brings power policy and screen locking together in one Rust package. A shared view of the two settings channels lets the desktop compare the user’s preferences without rewriting them. Power management and screen locking will run as separate services so a power service restart can leave the lock intact.

The current library exposes the 42 power settings and 19 screensaver settings named in the upstream headers. `Profile::read` reads both Xfconf channels through `hexface-core` on an explicit bus. `Profile::sleep_lock` reports the two preferences separately. Neither preference confirms that the screen is locked.

## Power service

Build from the repository root with `python3 tools/build_hexface.py`. Cargo uses the installed HexTk development package in `/usr/share/hextk/rust-vendor`. The demo leaves your existing power manager and locker running. No autostart entry is installed.

In a dedicated test session with its own power services, `target/debug/hex-power-manager --daemon` runs in the foreground. It claims both Xfce and freedesktop power names or exits. It can change the active power profile and request real power actions through the session manager. The screen locker remains separate.

* Query configuration through `org.xfce.Power.Manager` at `/org/xfce/PowerManager`. The same path offers `org.hexface.Power.Status.GetDevices` and `GetPolicy` for charge estimates, source, settings and profile status.
* Applications use `org.freedesktop.PowerManagement` for capabilities and actions. Inhibitors on its `Inhibit` child belong to the calling connection and expire on disconnect.
* The default warning and critical thresholds are 20% and 10%. Critical actions default to a prompt. An automatic request waits two seconds and rechecks the settings, system batteries, power source and permissions before dispatch. A peripheral cannot trigger system sleep.
* The manager watches both settings channels, UPower and the power profile service. Missing or invalid settings pause automatic power actions. Hardware buttons and backlight controls remain future milestones.

## Source references

Run these commands from the Hexface repository root.

```sh
python3 tools/fetch_references.py
python3 tools/build_hexface.py
cargo test --offline --locked -p hex-power_management
/usr/bin/python3 hex-power_management/test_services.py target/debug
python3 tools/xfce_behavior_matrix.py --data reports/hex-power_management-milestones.json --output reports/hex-power_management-milestones.html --check
```

The integration check uses Python Gio, two private D-Bus daemons, a temporary settings directory and simulated hardware and power actions.

The restoration tool verifies the archives before extracting the original source trees under this package’s ignored `upstream/` directory. Cargo builds only Rust code. The reference projects retain their own copyright notices and GPL licenses in their respective source trees.

| Reference | What it supplies |
|---|---|
| [xfce4-power-manager 4.20.1](https://archive.xfce.org/src/xfce/xfce4-power-manager/4.20/) | Power daemon, device policy, settings and panel plugin |
| [xfce4-screensaver 4.20.2](https://archive.xfce.org/src/apps/xfce4-screensaver/4.20/) | Idle handling, themes, screen locking and authentication |

See the [milestones](../reports/hex-power_management-milestones.html) and [source inventory](../reports/hex-power_management-source-baseline.json) for scope, checksums and per-file provenance.
