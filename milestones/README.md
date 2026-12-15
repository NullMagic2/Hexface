# Hexface milestones

Open a report locally to browse the implementation goals and source references.
Each HTML report has a matching JSON inventory. Tests are tracked separately
and do not contribute to implementation percentages.

| Component | Report |
| --- | --- |
| Project-wide | [Native widget migration](hexface-native-widgets-milestones.html) |
| Hexface Thunar | [Native HexTk widgets](hexface-thunar-native-widgets-milestones.html) · [U07 file manager](hexface-thunar-milestones.html) |
| System libraries | [HexTk migration](hexface-migration-milestones.html) |
| U01 | [Session](hexface-session-milestones.html) |
| U02 | [Desktop](hex-desktop-milestones.html) |
| U03 | [Application finder](hex-appfinder-milestones.html) |
| U04 | [Notifications](hexface-notifications-milestones.html) |
| U05 | [Core services](hexface-core-milestones.html) |
| U06 | [Power management](hex-power_management-milestones.html) |
| U08 | [Platform support](hexface-platform-milestones.html) |

The [desktop behavior matrix](../reports/xfce-rust-behavior-matrix.html)
summarizes the project. The native widget report tracks UI implementation
separately to avoid counting Thunar twice in that matrix.

Run this command from the repository root to validate the widget report.
Add `--render` after editing its JSON inventory to regenerate the HTML.

```sh
python3 -B tools/xfce_behavior_matrix.py \
  --data milestones/hexface-thunar-native-widgets-milestones.json \
  --output milestones/hexface-thunar-native-widgets-milestones.html
```
