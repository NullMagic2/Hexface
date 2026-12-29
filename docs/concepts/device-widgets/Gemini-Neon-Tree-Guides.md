# Gemini Neon · HexTk Classic tree guides

Implement the revised device hierarchy in the shared HexTk TreeView. This revision supersedes the branch placement and spacing in the earlier TreeView brief. Retain the existing headers, selection, typography and sorting behavior. SearchEntry and the separate icon-size preview are unchanged.

![Target showing two identical monitors and two drives](column-tree-store.png)

[Previous geometry for comparison](tree-before.png) · [Device icon sizes](cell-renderer-pixbuf.png)

## Visual target at 100% scale

| Element | Target |
|---|---|
| Vertical guide | Start below the center of the parent icon. Keep the disclosure arrow in its own clickable slot. |
| Intermediate child | Continue the vertical stroke through the row. Join a short horizontal branch at the child's vertical center. |
| Final or only child | Turn the stem toward the label in a smooth 7–8 px elbow with a rounded tip. Stop at that row. |
| Text | Leave about 8 logical pixels from the branch tip to the first letter. Line up text-only child labels with the parent caption in this two-level example. |
| Stroke | Thin, continuous, antialiased, approximately 1 logical pixel. Use the muted blue-gray reference #92A4BC in Classic Light. Derive the dark and selected variants from the theme. |
| Reference dimensions | Rows are 38 px tall and category icons are 24 px. These are comparison measurements. Actual geometry follows the allocated rows, icons, direction and scale. |

In the 598 × 572 reference, the first monitor branch starts near x=60, ends near x=76 and the text starts near x=85. These coordinates help compare a capture at the same size. Never use window coordinates in drawing code.

## Why the earlier design had a gap

The first design kept a 24 px category image slot with 7 px padding on each side even on text-only children. Hiding that renderer on child rows reclaimed 38 px. The remaining spacing came from the relationship between the expander slot and the text cell. The new concept reduces the overall gap from roughly 52 px to 8 px.

The preview in [column_tree_store.rs](column_tree_store.rs) demonstrates the appearance with two cached SVG shapes, fixed 38 px rows and native tree lines disabled. This works for a static two-level study. For the production implementation, enable native guides and generate their geometry from the current visible tree. Remove the demonstration guide cells, stored first/last decisions, and fixed-height assumptions from the production example.

## Implementation responsibilities

1. **ColumnTreeStore and its caller.** Keep categories, device identities and connections as data. Bind the category icon renderer's visibility to whether the row uses that icon. Retain independent identities for the two ASUS PA279 devices on HDMI-2 and DP-1. Never infer identity from a displayed name. No new model API is needed for line drawing.
2. **CellRendererPixbuf and cell layout.** Check visibility and allocation in `src/cell_renderer.rs`, `src/cell_area.rs` and `src/tree_view_column.rs`. Hidden cells should consume no unused image padding. Respect deliberately reserved icon columns, explicit sizing and application overrides. For a child with its own icon, terminate the branch before the first visible content. Preserve the icon's aspect ratio and baseline alignment.
3. **TreeView.** Start with `paint_lines`, `paint_branch`, `expander_slot`, `expander_hit` and the cell allocation code in `src/tree_view.rs`. Derive the branch anchor from the allocated parent icon center when present. For iconless parents, use the disclosure center. An expandable child needs clearance for its own arrow. Keep a separate indentation lane at each deeper level and retain ancestor stems only where siblings follow. Handle parents above the viewport.
4. **Rendering.** Keep shape placement consistent with scrolling, clipping and text direction. Use the existing vector painting path for smooth elbows. Align straight strokes to device pixels and avoid overlapping translucent joins. Preserve existing line visibility, width and pattern settings. Keep theme colors in `src/theme.rs` or the established style path. Avoid loading or rasterizing SVGs per row during painting.

## Verification and delivery

- Recreate the target with the modified toolkit, native lines enabled and no guide images. Check the selected HDMI-2 row, unselected DP-1 row and both storage devices. Confirm the 8 px gap and alignment in an actual capture.
- Test an only child, multiple siblings, nested branches at least three levels deep, iconless parents and children with icons. Verify arrow clicks, keyboard expansion and selection. Disabling lines must leave disclosure controls usable.
- Sort, filter, insert or remove the last sibling and collapse or reopen a parent. The last elbow must move to the correct row. Check a scrolled-off parent, different row heights, narrow widths and right-to-left layout.
- Check Classic Light and Dark at 100%, 150% and 200%. Verify the icon size reference at 16, 24, 32 and 48 px. Recheck a file browser tree and a headerless device tree. Compare available CPU and accelerated paths.
- Run `cargo test --lib default_tree_has_connected_branches_and_distinct_nested_arrow_targets` and `cargo test --test data_models` from the HexTk root. The existing branch test covers slots and visibility flags. Add tests for geometry, renderer visibility and final-sibling changes. Confirm the intended tests ran.
- Return the changed files, a before-and-after capture from the same fixture, focused test results and any unverified cases. Identify the toolkit build used. Running the bundled preview alone demonstrates the visual target only.

To view the original study, follow [README.md](README.md). Run `./run.sh store` for the hierarchy or `./run.sh icons` for the separate size comparison.
