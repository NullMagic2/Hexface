// Each device has its own model row, even when two labels are identical.
use super::*;
use hardware::DEVICES;
// Native icon cells show the branch guides in this two-level device study.
// Anchor each guide underneath its category icon and stop just before the label.
fn guide(last: bool) -> Result<Icon> {
    let path = if last {
        "M3.5 0V12Q3.5 19.5 11 19.5H19"
    } else {
        "M3.5 0V38M3.5 19.5H19"
    };
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="22" height="38" viewBox="0 0 22 38"><path d="{path}" stroke="#92a4bc" stroke-width="1" stroke-linecap="round" fill="none"/></svg>"##
    );
    Ok(Arc::new(
        svg::SvgDocument::parse(svg.as_bytes())?.render(22, 38, None)?,
    ))
}

pub fn build() -> Result<TreeView> {
    let store = ColumnTreeStore::new(&[
        ColumnType::String,
        image_type(),
        ColumnType::String,
        ColumnType::I32,
        ColumnType::I32,
        ColumnType::Bool,
        image_type(),
        ColumnType::Bool,
    ])?;
    let (branch, elbow) = (guide(false)?, guide(true)?);
    let mut open = Vec::new();
    let mut selected = None;
    for group in [
        "Displays",
        "Graphics",
        "Sound",
        "Wi-Fi",
        "Bluetooth",
        "Storage",
        "Input devices",
    ] {
        let members: Vec<_> = DEVICES
            .iter()
            .enumerate()
            .filter(|(_, d)| d.category == group)
            .collect();
        let Some((_, first)) = members.first() else {
            continue;
        };
        let parent = store.insert_with_values(
            None,
            -1,
            &[
                (
                    0,
                    ColumnValue::String(Some(format!("{} ({})", group, members.len()))),
                ),
                (1, ColumnValue::boxed(pixels(first.icon, 24)?)),
                (3, ColumnValue::I32(600)),
                (4, ColumnValue::I32(-1)),
                (5, ColumnValue::Bool(true)),
            ],
        )?;
        if matches!(group, "Displays" | "Storage") {
            open.push(store.get_path(&parent)?);
        }
        let last = members.len() - 1;
        for (index, (id, d)) in members.into_iter().enumerate() {
            let overview = d.info(0);
            let connection = overview
                .iter()
                .find(|(key, _)| matches!(*key, "Connection" | "Interface" | "Bus"))
                .map(|(_, s)| *s)
                .unwrap_or(match group {
                    "Sound" => "HD Audio",
                    "Wi-Fi" => "PCI Express",
                    _ => "—",
                });
            let row = store.insert_with_values(
                Some(&parent),
                -1,
                &[
                    (0, ColumnValue::String(Some(d.name.to_owned()))),
                    (2, ColumnValue::String(Some(connection.to_owned()))),
                    (3, ColumnValue::I32(400)),
                    (4, ColumnValue::I32(id as i32)),
                    (
                        6,
                        ColumnValue::boxed(if index == last {
                            elbow.clone()
                        } else {
                            branch.clone()
                        }),
                    ),
                    (7, ColumnValue::Bool(true)),
                ],
            )?;
            if selected.is_none() {
                selected = Some(store.get_path(&row)?);
            }
        }
    }
    let tree = TreeView::new_with_model(store.model())?;
    kit::class(&tree.widget(), "devices")?;
    tree.set_enable_tree_lines(false)?;
    for (index, title, width) in [(0, "Device", 300), (2, "Connection", 183)] {
        let col = column(title, width, false)?;
        col.set_expand(index == 0);
        if index == 0 {
            let icon = CellRendererPixbuf::new().renderer();
            icon.set_padding(7, 3)?;
            col.pack_start(&icon, false)?;
            col.add_attribute(&icon, "pixbuf", 1)?;
            col.add_attribute(&icon, "visible", 5)?;
            let line = CellRendererPixbuf::new().renderer();
            line.set_padding(0, 0)?;
            col.pack_start(&line, false)?;
            col.add_attribute(&line, "pixbuf", 6)?;
            col.add_attribute(&line, "visible", 7)?;
        }
        let text = CellRendererText::new().renderer();
        text.set_padding(if index == 0 { 6 } else { 14 }, 8)?;
        text.set_property("ellipsize", CellValue::I32(3))?;
        col.pack_start(&text, true)?;
        col.add_attribute(&text, "text", index)?;
        if index == 0 {
            col.add_attribute(&text, "weight", 3)?;
        }
        tree.append_column(&col)?;
    }
    for path in open {
        tree.expand_row(&path, false)?;
    }
    if let Some(path) = selected {
        tree.set_cursor(&path, None, false)?;
    }
    Ok(tree)
}
