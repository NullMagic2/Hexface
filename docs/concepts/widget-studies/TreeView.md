# Gemini Neon · HexTk TreeView

Implement the Classic appearance on the existing native `TreeView`. A caller should get a legible hierarchy, aligned columns and one continuous selection by using the standard widget. Keep this change independent of SearchEntry.

![Classic TreeView with Notes and Pictures expanded and Meeting notes.txt selected](tree-view.png)

## Visual target

At 100% scale the preview has a 518 × 396 logical pixel viewport. Use that size for comparison only. Let font metrics, available space, the model and caller settings determine the actual layout.

| Part | Classic Light reference |
|---|---|
| Surface | White, with a single square 1 px frame in `#bdc6d4` when framed. No row striping or heavy grid. |
| Header | About 38 px high, bold 15 px labels, 14 px leading inset. Vertical gradient from `#fafbfd` to `#e7ebf0`. Fine vertical separators and a slightly darker bottom edge. |
| Rows | Roughly 38 px tall with the reference font. Start with 7 px vertical text padding. Keep baselines aligned between columns and center icons vertically. |
| Branches | Small right-facing triangle when collapsed, downward when open. Fine, low-contrast guides meet at the middle of each child and end at the last sibling. Preserve an easy click target around the triangle. |
| Selection | Pale blue `#d1e4ff` across the whole row with `#173f74` text. No seams at column boundaries. Preserve the separate keyboard focus indicator. |
| Content | Dark `#233049` body text. In the sample, folders have weight 600 and 24 px icons. Files have weight 400 and 22 px icons. The model supplies those choices. |

## Implementation

1. Trace the current defaults in `src/theme.rs`. Reuse the surface, text, accent and border palette. Scope header styling to tree headers. Keep generic buttons, unrelated scroll containers and application overrides intact. Derive Classic Dark from its own palette.
2. In `src/tree_view_column.rs`, inspect header creation and `refresh_header`. The [sample](tree_view.rs) manually adds a column class and a margin. Provide the equivalent styling on default headers without requiring callers to repeat that setup. Keep custom headers, sort direction, column sizing and header visibility working.
3. In `src/tree_view.rs`, check `render`, `paint_lines`, `paint_branch`, `expander_slot` and `expander_hit`. Use the same geometry for painting and input, including after scrolling, resizing, scaling and changing text direction. Preserve selection, editing and visible-region clipping. Keep the existing model and cell renderers.
4. Check the allocation with `src/scrolled_window.rs`. Reserve space for a visible scrollbar so the last column remains readable. Ellipsize single-line cells when requested. Respect applications that enable wrapping or hide guides. Keep the tree usable with no headers, no icons, custom cells and flat lists.
5. Keep file names, folder bolding, SVGs, column widths and initial expansion in the example. The toolkit has no reason to assume a file hierarchy. Device Manager must be able to use the same control with repeated model names and distinct row identities.

## Acceptance checks

- Reproduce the reference using the stock themed widget without the preview stylesheet or its manual header class. Start with Books and Downloads collapsed, Notes and Pictures expanded, and Meeting notes.txt selected. Include Name and Type.
- Expand Books, collapse it, then use keyboard navigation at three nesting levels. Verify the arrow hit regions, connecting lines and focus after each step.
- Sort twice by Name. Check the actual order and direction indicator. Verify selection still points to the same item. Repeat with two siblings that have identical labels but different model identities.
- Resize across the scrollbar threshold with long names. Verify the final column and scrollbar stay separate and hit testing remains accurate. Test a headerless tree and flat list.
- Compare Classic Light and Dark at 100%, 150% and 200%. Include a right-to-left example. Check one real caller such as the file chooser and a large tree for scrolling regressions.

Start with `cargo test --lib default_tree_has_connected_branches_and_distinct_nested_arrow_targets` and `cargo test --test data_models` from the HexTk root. Check the number of tests actually run. Add targeted coverage for uncovered behavior. Report changes, test results, screenshots from the modified build and outstanding issues separately from the SearchEntry work.
