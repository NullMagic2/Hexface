use super::*;
const FOLDER: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#ce683b" d="M1 6Q1 3 4 3H9L12 6H21Q23 6 23 8V18Q23 21 20 21H4Q1 21 1 18Z"/><path fill="#fff1ce" d="M3 7H21V15H3Z"/><path fill="#ffac57" stroke="#d47839" d="M1.5 10Q1.5 8.5 3 8.5H21Q22.5 8.5 22.5 10V18Q22.5 20.5 20 20.5H4Q1.5 20.5 1.5 18Z"/><path stroke="#ffd691" d="M3 9.5H21"/></svg>"##;
const DOC: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M4 3Q4 1.5 6 1.5H14L20 7.5V21Q20 22.5 18 22.5H6Q4 22.5 4 21Z" fill="#eff6ff" stroke="#5884c0" stroke-width="1.4"/><path d="M14 2V8H20" fill="#b5d7ff" stroke="#5884c0"/><path d="M7 11H17M7 14H17M7 17H14" stroke="#4878bb" stroke-width="1.5"/></svg>"##;
const PHOTO: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect x="1" y="3" width="22" height="18" rx="3" fill="#729feb"/><circle cx="17" cy="8" r="2.6" fill="#ffe5a2"/><path fill="#6854a5" d="M1 17L8 9L17 18L20 14L23 17V18Q23 21 20 21H4Q1 21 1 18Z"/><path fill="#d593d1" d="M1 17L8 9L13 14L8 12L5 16Z"/></svg>"##;

pub fn build(pane: &Fixed) -> Result<()> {
    let store = ColumnTreeStore::new(&[
        ColumnType::String,
        ColumnType::Boxed(std::any::TypeId::of::<Arc<ImagePixels>>()),
        ColumnType::String,
        ColumnType::I32,
    ])?;
    let folder = pixels(FOLDER, 24)?;
    let doc = pixels(DOC, 22)?;
    let photo = pixels(PHOTO, 22)?;
    let add = |parent: Option<&ColumnIter>, name: &str, icon: &Arc<ImagePixels>, kind: &str| {
        store.insert_with_values(
            parent,
            -1,
            &[
                (0, ColumnValue::String(Some(name.into()))),
                (1, ColumnValue::boxed(icon.clone())),
                (2, ColumnValue::String(Some(kind.into()))),
                (
                    3,
                    ColumnValue::I32(if parent.is_none() { 600 } else { 400 }),
                ),
            ],
        )
    };
    let books = add(None, "Books", &folder, "Folder")?;
    add(Some(&books), "Reading list.txt", &doc, "Text document")?;
    let downloads = add(None, "Downloads", &folder, "Folder")?;
    add(Some(&downloads), "Release notes.txt", &doc, "Text document")?;
    let notes = add(None, "Notes", &folder, "Folder")?;
    add(Some(&notes), "Ideas.txt", &doc, "Text document")?;
    add(Some(&notes), "Meeting notes.txt", &doc, "Text document")?;
    let photos = add(None, "Pictures", &folder, "Folder")?;
    add(Some(&photos), "Mountains.jpg", &photo, "JPEG image")?;
    add(Some(&photos), "Sunset.png", &photo, "PNG image")?;
    let tree = TreeView::new_with_model(store.model())?;
    tree.set_enable_tree_lines(true)?;
    for (title, index) in [("Name", 0), ("Type", 2)] {
        let col = TreeViewColumn::new()?;
        col.set_title(title)?;
        col.set_expand(index == 0);
        col.set_min_width(if index == 0 { 280 } else { 190 })?;
        col.set_sort_column_id(index)?;
        let btn = col.get_button();
        kit::class(&btn.widget(), "column")?;
        if let Some(child) = btn.get_child() {
            child.widget_state().set_margin_start(14);
        }
        if index == 0 {
            let icon = CellRendererPixbuf::new().renderer();
            icon.set_padding(7, 4)?;
            col.pack_start(&icon, false)?;
            col.add_attribute(&icon, "pixbuf", 1)?;
        }
        let label = CellRendererText::new().renderer();
        label.set_padding(if index == 0 { 4 } else { 14 }, 7)?;
        label.set_property("ellipsize", CellValue::I32(3))?;
        col.pack_start(&label, true)?;
        col.add_attribute(&label, "text", index as usize)?;
        if index == 0 {
            col.add_attribute(&label, "weight", 3)?;
        }
        tree.append_column(&col)?;
    }
    tree.expand_row(&store.get_path(&notes)?, false)?;
    tree.expand_row(&store.get_path(&photos)?, false)?;
    tree.set_cursor(&TreePath::from_indices(&[2, 1])?, None, false)?;
    let scroll = ScrolledWindow::new()?;
    scroll.set_child(Some(OwnedWidget::new(tree)))?;
    put(pane, scroll, 22, 22, 518, 396)?;
    Ok(())
}
