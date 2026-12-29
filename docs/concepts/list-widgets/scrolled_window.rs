// A real scrollable list with a fixed column header. The window can resize freely.
use super::*;
pub fn build() -> Result<TreeView> {
    let store = ColumnListStore::new(&[ColumnType::String, image_type(), ColumnType::String])?;
    for d in &hardware::DEVICES {
        store.insert_with_values(
            -1,
            &[
                (0, ColumnValue::String(Some(d.caption()))),
                (1, ColumnValue::boxed(pixels(d.icon, 26)?)),
                (2, ColumnValue::String(Some(d.status.to_owned()))),
            ],
        )?;
    }
    let tree = TreeView::new_with_model(store.model())?;
    tree.set_show_expanders(false)?;
    tree.set_enable_tree_lines(false)?;
    let name = column("Device", 230, false)?;
    name.set_expand(true);
    let icon = CellRendererPixbuf::new().renderer();
    icon.set_padding(12, 8)?;
    name.pack_start(&icon, false)?;
    name.add_attribute(&icon, "pixbuf", 1)?;
    let text = CellRendererText::new().renderer();
    text.set_padding(1, 6)?;
    text.set_property("ellipsize", CellValue::I32(3))?;
    name.pack_start(&text, true)?;
    name.add_attribute(&text, "text", 0)?;
    tree.append_column(&name)?;
    let status = column("Status", 148, false)?;
    let text = CellRendererText::new().renderer();
    text.set_padding(14, 6)?;
    status.pack_start(&text, true)?;
    status.add_attribute(&text, "text", 2)?;
    tree.append_column(&status)?;
    tree.set_cursor(&TreePath::from_indices(&[2])?, None, false)?;
    Ok(tree)
}
