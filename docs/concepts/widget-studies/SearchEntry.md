# Gemini Neon · HexTk SearchEntry

Implement the Classic appearance on the existing native `SearchEntry`. Keep it independently usable in a toolbar, dialog or sidebar. The application owns filtering and results.

![SearchEntry at rest, focused with a query, and disabled](search-entry.png)

## Visual target

The screenshot presents three examples of the same widget. The labels are part of the demonstration. Focus and sensitivity must follow the actual widget state.

| Part | Classic Light reference |
|---|---|
| Geometry | 498 × 46 logical pixels in the preview at 100%. Radius 11 px. Adapt width to the layout and height to the font. |
| Default | White fill, 1 px `#abb6c8` border, 14 px horizontal and 8 px vertical padding. Use 16 px text in `#19263c` and a softer placeholder. |
| Focus | Crisp 2 px `#386ace` border. Offset the extra pixel with 13 px horizontal and 7 px vertical padding, or paint inward. Keep the same outer size, icon positions, baseline and caret origin. Avoid a doubled focus ring. |
| Disabled | Fill `#e5e8ec`, border `#cbd1d9`, text `#828b98`. Keep the field legible and noninteractive. |
| Search icon | Leading, optically centered, thin slate magnifier near `#647189`. Keep about 10 px between icon and text. |
| Clear action | Trailing filled slate circle near `#68758b` with a white ×. Show only for nonempty text. Aim for a 15–16 px visible mark with comfortable hit padding. Mirror placement in right-to-left layouts. |

## Implementation

1. Trace `SearchEntry::new`, `install_icons` and `observe_text` in `src/search_entry.rs`. Keep the existing Entry, primary and secondary icon slots, text-change handling, timer and signals. Use the existing search style class. Check that the chosen selector reaches the rendered entry.
2. Scope the visual changes in `src/theme.rs` to the search field and its image children. Use the theme's focus, text, inset surface and disabled colors, including Classic Dark. Honor caller styles. Leave ordinary Entry, password fields and SpinButton unchanged.
3. Inspect `icon_allocation_style`, `entry_icon_natural_size` and `allocated_icon_area` in `src/entry.rs`. Include spacing in measurement and reserve a usable clear target. Test the actual rendered size, since the entry caps icon dimensions. Keep text, selection and the caret clear of both icons.
4. The [sample](search_entry.rs) supplies SVG pixels and replaces the clear graphic after text changes. For production use the existing symbolic icon resolution with a matching fallback if necessary. Reuse resolved resources. Avoid an extra text listener, SVG parsing per keystroke or an overlay button. Keep the magnifier decorative and the clear action accessible.
5. Preserve the current 150 ms delay for nonempty edits, immediate empty notification and activation flush. Escape emits StopSearch. Ctrl+G and Ctrl+Shift+G request the next and previous match. Keep those actions under application control.

## Acceptance checks

- Reproduce all three states without loading the preview stylesheet or assigning demo icons. Use “Search files and folders” as the example placeholder and “Meeting notes” as the example query. Keep both strings application supplied.
- Focus and blur repeatedly. Compare field bounds and the first text pixel. Type, paste, select and clear. The × must disappear when empty, keep the field ready to type and produce one empty notification without a delayed duplicate.
- Use a controllable clock and `advance` to test changes before and at 150 ms, rapid edits, activation and clearing while pending. Verify signal counts and subsequent text. Exercise keyboard shortcuts and destruction with a pending timer.
- Verify disabled input rejects typing and clear clicks. Test long queries in narrow fields, accented input, composition, right-to-left text and large fonts.
- Capture both Classic themes at 100%, 150% and 200%. Check a plain Entry beside SearchEntry for unintended changes. Verify the field stays idle after pending edits finish.

Add focused Rust tests in the existing module or a registered test target. From the HexTk root, run `cargo test --lib search_entry` for module tests and confirm that the new tests actually ran. Include the test names, results, screenshots from the modified build and any unverified cases in a separate SearchEntry report.
