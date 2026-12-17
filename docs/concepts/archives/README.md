# Browsing a ZIP in Thunar

Open [the interactive concept](index.html) locally. It starts inside **Verano.zip** with a wallpaper selected. Click **Up** to return to Downloads, then click **Verano.zip** once to reopen it. To start in Downloads directly, use [this link](index.html#downloads).

- Drag an image or a folder to **Desktop** in the sidebar. Open Desktop to inspect the copy.
- Select files with Ctrl or Shift. Press **Ctrl+C**, open **Documents** and press **Ctrl+V**. The context menu provides the same actions.
- Choose **Extract to…** for the selection or **Extract All…** for the complete archive. The latter opens the destination folder when finished.

All destinations and clipboard operations are simulated in this page. Reloading resets the sample. The prototype reads the bundled Verano images for previews. It does not parse a real archive, access the system clipboard or write files.

[Archive view](archive.png) · [Extraction dialog](extract.png)

## Native integration proposal

1. In Thunar’s activation path, open recognized ZIP files as a location in the current tab. Honor existing click preferences and keep **Open With** available. Store the archive path and the internal directory separately so Up at the archive root returns to its containing folder. Preserve history and selection through the existing workspace.
2. Index the ZIP directory on a worker and populate the existing HexTk file views. Keep entries read-only initially. Use stable entry identifiers and invalidate the index when the source changes. Decode bounded previews only on demand.
3. Give drag and clipboard transfers a shared archive source in the exchange and jobs layers. Within Thunar, stream only selected entries into the requested destination. Advertise copy semantics and reuse ordinary conflict, progress and cancellation dialogs. For external targets that require file URIs, offer only completed files in a private temporary directory with a managed lifetime.
4. Route **Extract All** through the same copy job and destination checks. Reject absolute and escaping paths, symlinks, special files and duplicate normalized targets. Enforce output limits while streaming and clean up partial output on cancel or failure. Never run extracted files automatically.
5. Keep archive-specific controls in the contextual strip and preview pane. Reuse the prebuilt system HexTk controls and Thunar’s localization and scale handling. Test transfers on X11 and Wayland with nested folders, duplicate names, corrupt archives, interrupted reads and a source changed during a copy.
