# hexface-notications

Choose which applications can interrupt you and review missed alerts from the panel. The planned Hexface notification service will share Do Not Disturb and history settings across X11 and Wayland. The [U04 milestone report](../reports/hexface-notications-milestones.html) maps the port of xfce4-notifyd 0.9.7 to eight milestones.

## Current scope

The [existing notification host](../apps/xfce_session/notifications.rs) handles basic D-Bus requests, X11 bubbles, actions, dismissal and expiration. The session also supports the `--notifications` role. This folder is reserved for the standalone Rust component. The settings application, history service, panel plugin and native Wayland overlays are planned.

Start with **M01** for process startup, service ownership and the wire protocol. Open **Details** on a goal to inspect its source references, planned work and acceptance scenario. The [overview](../reports/xfce-rust-behavior-matrix.html#U04) tracks notifications as one component.

## Reference source

The [source inventory](../reports/hexface-notications-source-baseline.json) records the release checksum, all 273 regular files, D-Bus methods and signals, Xfconf keys and log locations. Hexface uses the installed HexTk development package. The upstream archive serves as reference material.

Run these commands from the Hexface repository root to restore the references and verify the report.

```sh
python3 tools/fetch_references.py
python3 tools/xfce_behavior_matrix.py --data reports/hexface-notications-milestones.json --output reports/hexface-notications-milestones.html --check
```

Edit the [milestone data](../reports/hexface-notications-milestones.json) and use `--render` to regenerate the HTML. Update the overview evidence when changing the report data. Tests and source discovery earn no implementation credit.
