# HexTk Classic · Device list concepts

Two independent, resizable native previews share the same sample device inventory. They use no live hardware data.

## CellRendererText

Run `./run.sh text` for [names and counts](cell-renderer-text.png). Expand or collapse the categories. Category names and counts use weight 600. Device names use regular weight, and a port suffix distinguishes repeated models. Counts come from each group's children and remain visible when a group is collapsed. The rounded guides reuse the earlier two-level study with 38 px rows.

## ScrolledWindow

Run `./run.sh scroll` for the [scrollable list](scrolled-window.png). Scroll with the wheel or drag the thumb. The headers stay in view. Resize the window until [all ten rows fit](scrolled-window-fit.png), then reduce its height to test the automatic scrollbar. Each scrollbar has its own space outside the list cells.

## Requirements

Use a graphical Linux desktop and the HexTk 0.8.5 SDK with a compatible Rust compiler supporting edition 2024. The launcher uses /usr/lib/x86_64-linux-gnu/hextk by default. Set HEXTK_SDK to the directory containing libhex_toolkit.rlib and deps for another installation. The ZIP includes the window helper and sample data. These are design prototypes. No installation or changes to toolkit defaults are needed.
