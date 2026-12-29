# Gemini Neon · Preferences label alignment

Fix the default spacing of labeled HexTk checkboxes and radio buttons, then update the Preferences example in the widget report. Preserve the existing chrome, indicator sizes, theme colors.

![Target in Classic Light](preferences.png)

[Reproduction with centered captions](preferences-before.png) · [Alternate selection](preferences-toggled.png)

## Target geometry

All distances are logical pixels at 100% scale. Measure from the painted edge of the control to the layout box of the label. Glyphs can add a pixel of side bearing.

| Relationship | Target |
|---|---|
| Checkbox square or radio circle to its own caption | 8 px, invariant as the row widens |
| First radio caption to the next radio circle | About 30 px. Lay out each option at its natural width. |
| Form label to its field | 16 px, with labels aligned to the end of their shared column |
| Vertical alignment | Center every indicator with the first line of its caption. Center form labels with their fields. |

Align the leading edges of the profile entry, language selector, Home radio and Remember this choice checkbox. Mirror the layout in right-to-left languages. Preserve the full clickable area of each option. Let surplus space follow the caption.

## Shared widget behavior

1. Inspect `CheckButtonLayout::measure` and `allocate` in `src/check_button.rs`. RadioButton uses this path through `src/radio_button.rs`. The child gets the remaining width after the indicator. A centered caption consequently moves away from its indicator as the control grows. The problem also appears with a short label in a wide row.
2. In indicator mode, default the generated caption to logical start with vertical centering. Respect explicit caller alignment, custom children and changes to indicator mode. Check `apply_child_alignment` and `alignment_set` in `src/widget/button.rs`. Keep ordinary push buttons and indicatorless toggles centered by default. HexTk Label already mirrors its x alignment with direction.
3. Reserve the 8 px gap once, on the caption side of the indicator. Make the default theme-adjustable. Include it in minimum and natural widths, height-for-width and allocation, subtracting safely at narrow widths. Account for existing CSS gadget margins. An icon-only control needs no caption gap. Changing `DEFAULT_CHECK_INDICATOR_GAP` alone will not affect the current allocation path.
4. The [native preview](preview.rs) demonstrates the result in left-to-right mode with `button().set_xalign(0.0)` and [local indicator spacing](spacing.css). These are example overrides. Verify the production default with both removed. Use the shared style and layout paths so all applications inherit the change.

## Preferences example

Use a measured form grid with a shared label column sized to the longest translated label and an expanding control column. Keep Home and Last tab together in a start-aligned row. Allow them to wrap or stack if the available width is too small. Put the checkbox in the same control column. The fixed positions in the preview are for visual comparison only. Place Apply on the left and Cancel on the right. Center each caption in its button. Regenerate the report's Preferences capture so its close-up and thumbnail show the new layout.

## Verification

- Compare short and long captions at narrow, normal and wide allocations. Measure the gap between each indicator and caption, including when the widget expands to fill a row.
- Click the words Last tab and Remember this choice. Confirm mutual exclusion and a single checkbox toggle. Verify Tab, Space, radio arrow navigation and focus visibility.
- Check both text directions, disabled and mixed states, explicit alignment, indicatorless buttons, and a control with no caption. Check accented or translated strings, including Portuguese.
- Compare Classic Light and Dark at 100%, 150% and 200%. Include a stock widget outside the example. Report actual test results and screenshots from the modified toolkit, plus anything still unverified.

## Running the design reference

Run `./run.sh` for the revised example or `./run.sh --before` for the spacing reproduction. Both are native HexTk previews using local sample values. Cancel and Apply close the preview without saving anything. Use a graphical Linux session with the HexTk 0.8.5 SDK and a compatible Rust compiler supporting edition 2024. The launcher accepts HEXTK_SDK for an alternate SDK location.
