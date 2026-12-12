# hex-appfinder

The Hexface application finder will let people browse installed applications, search by name or keyword, and run commands from a compact window. It will share preferences and launch behavior across X11 and native Wayland.

## Current scope

The [session launcher](../apps/xfce_session/launcher.rs) already filters application names, launches desktop entries and runs quoted commands. Both `--applications` and `--collapsed` open the same dialog today. The standalone Rust executable is planned.

The [U03 milestone report](../reports/hex-appfinder-milestones.html) covers AF01–AF48. Start with AF01–AF06 for the entry points, session bus and window lifetime. Expand **Details** on each row for references, implementation work and acceptance criteria.

## Reference source

The [source inventory](../reports/hex-appfinder-source-baseline.json) identifies the xfce4-appfinder 4.20.0 archive and every extracted file. Upstream code is reference material. Hexface uses the installed HexTk development package for its Rust components.

From the Hexface repository root, restore the reference files and verify the report with the following commands.

```sh
python3 tools/fetch_references.py
python3 tools/xfce_behavior_matrix.py --data reports/hex-appfinder-milestones.json --output reports/hex-appfinder-milestones.html --check
```

Edit the [milestone data](../reports/hex-appfinder-milestones.json) and use `--render` to regenerate the HTML. Keep the overview's evidence hashes and anchors current when changing the milestone data. Testing and source discovery earn no implementation credit.
