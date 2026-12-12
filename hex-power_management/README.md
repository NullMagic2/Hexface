# hex-power_management

Hexface brings power policy and screen locking together in one Rust package. A shared view of the two settings channels lets the desktop compare the user’s preferences without rewriting them. Power management and screen locking will run as separate services so a power service restart can leave the lock intact.

The current library exposes the 42 power settings and 19 screensaver settings named in the upstream headers. `Profile::read` reads both Xfconf channels through `hexface-core` on an explicit bus. `Profile::sleep_lock` reports the two preferences separately. Neither preference confirms that the screen is locked.

The package does not install an autostart entry, claim a service name, change power policy or replace the active locker. Keep the current desktop services enabled.

## Source references

Run these commands from the Hexface repository root.

```sh
python3 tools/fetch_references.py
cargo test --offline --locked -p hex-power_management
python3 tools/xfce_behavior_matrix.py --data reports/hex-power_management-milestones.json --output reports/hex-power_management-milestones.html --check
```

The restoration tool verifies the archives before extracting the original source trees under this package’s ignored `upstream/` directory. Cargo builds only Rust code. The reference projects retain their own copyright notices and GPL licenses in their respective source trees.

| Reference | What it supplies |
|---|---|
| [xfce4-power-manager 4.20.1](https://archive.xfce.org/src/xfce/xfce4-power-manager/4.20/) | Power daemon, device policy, settings and panel plugin |
| [xfce4-screensaver 4.20.2](https://archive.xfce.org/src/apps/xfce4-screensaver/4.20/) | Idle handling, themes, screen locking and authentication |

See the [milestones](../reports/hex-power_management-milestones.html) and [source inventory](../reports/hex-power_management-source-baseline.json) for scope, checksums and per-file provenance.
