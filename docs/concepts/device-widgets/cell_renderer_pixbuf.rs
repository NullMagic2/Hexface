// Each column contains its own native renderer and a separately rasterized icon.
use super::*;
const SIZES: [u32; 4] = [16, 24, 32, 48];
pub fn build() -> Result<TreeView> {
    let mut types = vec![ColumnType::String];
    types.extend(SIZES.map(|_| image_type()));
    let store = ColumnListStore::new(&types)?;
    let mut seen = std::collections::HashSet::new();
    for d in &hardware::DEVICES {
        if !seen.insert(d.icon) {
            continue;
        }
        let name = match d.category {
            "Displays" => "Display",
            "Graphics" => "Graphics card",
            "Input devices" => {
                if d.name.contains("Keys") {
                    "Keyboard"
                } else {
                    "Mouse"
                }
            }
            other => other,
        };
        let mut row = vec![(0, ColumnValue::String(Some(name.to_owned())))];
        for (i, size) in SIZES.iter().enumerate() {
            row.push((i + 1, ColumnValue::boxed(pixels(d.icon, *size)?)));
        }
        store.insert_with_values(-1, &row)?;
    }
    let tree = TreeView::new_with_model(store.model())?;
    tree.set_show_expanders(false)?;
    tree.set_enable_tree_lines(false)?;
    let name = column("Device", 150, false)?;
    name.set_expand(true);
    let text = CellRendererText::new().renderer();
    text.set_padding(14, 6)?;
    name.pack_start(&text, true)?;
    name.add_attribute(&text, "text", 0)?;
    tree.append_column(&name)?;
    for (i, size) in SIZES.iter().enumerate() {
        let col = column(&format!("{size} px"), 96, true)?;
        let icon = CellRendererPixbuf::new().renderer();
        icon.set_alignment(0.5, 0.5)?;
        icon.set_padding(4, 6)?;
        col.pack_start(&icon, true)?;
        col.add_attribute(&icon, "pixbuf", i + 1)?;
        tree.append_column(&col)?;
    }
    Ok(tree)
}
