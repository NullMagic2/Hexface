# HexTk Classic device studies

Both use a fixed sample inventory. They never query the host hardware.

- Run `./run.sh store` to inspect the [device hierarchy](column-tree-store.png). The native TreeView presents a ColumnTreeStore. Expand groups or select individual devices. Identical displays have distinct rows and port names.
- Run `./run.sh icons` to compare the [device icons](cell-renderer-pixbuf.png). Each size column uses a native CellRendererPixbuf. The same eight SVG designs are rasterized separately at 16, 24, 32 and 48 pixels. Select rows to inspect icon contrast.

The examples require a graphical Linux session, Rust 2024 with a compiler compatible with the installed HexTk SDK, and HexTk 0.8.5. The launcher looks in /usr/lib/x86_64-linux-gnu/hextk by default. Set HEXTK_SDK for another installation. The ZIP includes the shared demo inventory and Hexface window helper.

The hierarchy preview uses two cached branch shapes in native image cells. They are sized for this two-level sample with 38 px rows. The shared TreeView renderer is unchanged.
