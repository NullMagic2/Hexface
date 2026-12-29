//! Hexface Device Manager • native, read-only design study.
//! The sample data is local. No machine inventory or system services are accessed.
use hextk::widget::WidgetChange;
use hextk::*;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
#[allow(dead_code)]
#[path = "../../../apps/hexface/src/panel_navigation/artwork.rs"]
mod artwork;
#[allow(dead_code)]
#[path = "../../../apps/xfce_session/window_kit.rs"]
mod kit;
#[allow(dead_code)]
#[path = "../../../apps/hexface/src/panel_navigation/verano.rs"]
mod verano;
// The preview has no session daemon. Bind the desktop palette without reading user preferences.
mod appearance_policy {
    pub fn resolve_session_theme(_: Option<&std::path::Path>) -> hextk::Theme {
        super::verano::Verano::Ocaso.theme(hextk::ThemeVariant::Light)
    }
}
mod display_end {
    pub fn follow_default(runtime: &hextk::application::ApplicationRuntime) {
        let quit = runtime.main_loop();
        if let Some(d) = runtime.display_manager().get_default_display() {
            d.connect_closed(move |_| quit.main_quit());
        }
    }
}
fn session_style() -> String {
    kit::question_style()
}
mod hardware;
use hardware::DEVICES;
const WIDTH: i32 = 896;
const HEIGHT: i32 = 536;
const TITLE: &str = "Device Manager";
const HEADINGS: [&str; 3] = ["Overview", "Driver", "Details"];

fn put(pane: &Fixed, item: impl WidgetObject, x: i32, y: i32, w: i32, h: i32) -> Result<()> {
    let obj = OwnedWidget::new(item);
    obj.widget_state().set_size_request(w, h);
    pane.put(&obj, x, y)?;
    Ok(())
}
fn text(pane: &Fixed, s: &str, style: &str, x: i32, y: i32, w: i32, h: i32) -> Result<Label> {
    let label = kit::label(s)?;
    label.set_line_wrap(false)?;
    kit::class(&label.widget(), style)?;
    put(pane, label.clone(), x, y, w, h)?;
    Ok(label)
}
fn rule(pane: &Fixed, x: i32, y: i32, w: i32) -> Result<()> {
    put(pane, HSeparator::new(), x, y, w, 1)
}
fn info(page: usize) -> Result<(Fixed, Vec<(Label, Label)>)> {
    let pane = Fixed::new();
    let mut fields = vec![];
    for i in 0..4 {
        let y = 10 + i * 58;
        let key = text(&pane, "", "key", 12, y, 165, 56)?;
        let val = text(&pane, "", "value", 196, y, 325, 56)?;
        if i < 3 {
            rule(&pane, 12, y + 57, 505)?;
        }
        fields.push((key, val));
    }
    pane.widget().set_name(Some(&format!("page{page}")))?;
    Ok((pane, fields))
}
fn tree_view() -> Result<TreeView> {
    let tree = TreeView::new()?;
    tree.set_headers_visible(false)?;
    tree.set_enable_search(false);
    tree.set_activate_on_single_click(false);
    let col = TreeViewColumn::new()?;
    col.set_expand(true);
    let image = CellRendererPixbuf::new().renderer();
    image.set_padding(5, 3)?;
    col.pack_start(&image, false)?;
    col.add_attribute(&image, "pixbuf", 1)?;
    let label = CellRendererText::new().renderer();
    label.set_padding(6, 6)?;
    label.set_property("ellipsize", CellValue::I32(3))?;
    col.pack_start(&label, true)?;
    col.add_attribute(&label, "text", 0)?;
    col.add_attribute(&label, "weight", 3)?;
    tree.append_column(&col)?;
    Ok(tree)
}

fn device_at(tree: &TreeView, path: &TreePath) -> Result<Option<usize>> {
    let Some(model) = tree.get_model() else {
        return Ok(None);
    };
    let mut iter = ColumnIter::invalid();
    if model.get_iter(&mut iter, path)? {
        if let ColumnValue::I32(id) = model.get_value(&iter, 2)? {
            return Ok(usize::try_from(id).ok());
        }
    }
    Ok(None)
}

struct Preview {
    tree: TreeView,
    query: RefCell<Option<String>>,
    expanded: RefCell<std::collections::HashSet<&'static str>>,
    selected: Cell<usize>,
    icons: Vec<Image>,
    title: Label,
    status: Label,
    fields: Vec<Vec<(Label, Label)>>,
    empty: Label,
    details: Fixed,
}
impl Preview {
    fn select(&self, n: usize) -> Result<()> {
        let d = &DEVICES[n];
        self.selected.set(n);

        self.title.set_text(&d.caption())?;
        self.status.set_text(d.status)?;
        for (i, img) in self.icons.iter().enumerate() {
            kit::set_shown(&img.widget(), i == n)?;
        }
        for (page, fields) in self.fields.iter().enumerate() {
            for ((key, val), (k, v)) in fields.iter().zip(d.info(page)) {
                key.set_text(k)?;
                val.set_text(v)?;
            }
        }
        Ok(())
    }
    fn search(&self, query: &str) -> Result<()> {
        let q = query.trim().to_lowercase();
        if self.query.borrow().as_deref() == Some(&q) {
            return Ok(());
        }
        let store = ColumnTreeStore::new(&[
            ColumnType::String,
            ColumnType::Boxed(std::any::TypeId::of::<std::sync::Arc<ImagePixels>>()),
            ColumnType::I32,
            ColumnType::I32,
        ])?;
        let mut parents = Vec::new();
        let mut choices = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for d in &DEVICES {
            if !seen.insert(d.category) {
                continue;
            }
            let matches: Vec<_> = DEVICES
                .iter()
                .enumerate()
                .filter(|(_, dev)| dev.category == d.category && dev.matches(&q))
                .collect();
            if matches.is_empty() {
                continue;
            }
            let name = format!("{} ({})", d.category, matches.len());
            let parent = store.insert_with_values(
                None,
                -1,
                &[
                    (0, ColumnValue::String(Some(name))),
                    (
                        1,
                        ColumnValue::boxed(std::sync::Arc::new(
                            svg::SvgDocument::parse(d.icon.as_bytes())?.render(22, 22, None)?,
                        )),
                    ),
                    (2, ColumnValue::I32(-1)),
                    (3, ColumnValue::I32(600)),
                ],
            )?;
            parents.push((d.category, store.get_path(&parent)?));
            for (i, dev) in matches {
                let child = store.insert_with_values(
                    Some(&parent),
                    -1,
                    &[
                        (0, ColumnValue::String(Some(dev.caption()))),
                        (2, ColumnValue::I32(i as i32)),
                        (3, ColumnValue::I32(400)),
                    ],
                )?;
                choices.push((i, store.get_path(&child)?));
            }
        }
        let selected = choices
            .iter()
            .find(|(i, _)| self.selected.get() == *i)
            .or(choices.first());
        self.query.replace(Some(q.clone()));
        self.tree.set_model(Some(store.model()))?;
        kit::set_shown(&self.empty.widget(), selected.is_none())?;
        kit::set_shown(&self.details.widget(), selected.is_some())?;
        if let Some((device, path)) = selected {
            for (name, row) in parents {
                if !q.is_empty()
                    || name == DEVICES[*device].category
                    || self.expanded.borrow().contains(name)
                {
                    self.tree.expand_row(&row, false)?;
                }
            }
            self.tree.set_cursor(path, None, false)?;
            self.select(*device)?;
        }
        Ok(())
    }
    fn open_group(&self, path: &TreePath) -> Result<()> {
        self.tree.expand_row(path, false)?;
        let child = TreePath::from_indices(&[path.indices()[0], 0])?;
        self.tree.set_cursor(&child, None, false)?;
        Ok(())
    }
    fn remember(&self, path: &TreePath, open: bool) -> Result<()> {
        if self.query.borrow().as_deref() != Some("") {
            return Ok(());
        }
        let child = TreePath::from_indices(&[path.indices()[0], 0])?;
        if let Some(id) = device_at(&self.tree, &child)? {
            let name = DEVICES[id].category;
            if open {
                self.expanded.borrow_mut().insert(name);
            } else {
                self.expanded.borrow_mut().remove(name);
            }
        }
        Ok(())
    }
}
fn main() -> Result<()> {
    let host = kit::Host::open()?;
    host.load_fonts()?;
    let _wallpaper = if std::env::args().any(|a| a == "--backdrop") {
        let desktop = Window::with_environment(&host.runtime.window_environment())?;
        desktop.set_title(Some("Ocaso preview"))?;
        desktop.request_decorated(false)?;
        let size = geometry::PixelDimensions::new(1040, 664)?;
        let art = Image::new_from_surface(verano::render(size, false)?, color::RgbProfile::Srgb);
        desktop.set_child(Some(&OwnedWidget::new(art)))?;
        desktop.set_default_size(1040, 664);
        desktop.widget().show_all()?;
        Some(desktop)
    } else {
        None
    };
    let win = host.window(
        "device-manager-preview",
        "HexfaceDevices",
        include_str!("style.css"),
    )?;
    win.set_title(Some(TITLE))?;
    let header = HeaderBar::new()?;
    header.set_show_close_button(true);
    header.set_title(Some(TITLE))?;
    header.pack_start(&OwnedWidget::new(kit::icon(hardware::LOGO, 28)?))?;
    win.set_titlebar(Some(&OwnedWidget::new(header)))?;
    win.set_default_size(WIDTH, HEIGHT);
    win.set_resizable(false);
    let pane = Fixed::new();
    let search = SearchEntry::new(|| 0)?;
    let glass=svg::SvgDocument::parse(br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20"><circle cx="8" cy="8" r="6" stroke="#67617e" stroke-width="1.8" fill="none"/><path d="M12.5 12.5L18 18" stroke="#67617e" stroke-width="2" stroke-linecap="round"/></svg>"##)?;
    search.entry().set_icon_from_pixbuf(
        EntryIconPosition::Primary,
        Some(std::sync::Arc::new(glass.render(18, 18, None)?)),
    );
    search
        .entry()
        .set_placeholder_text(Some("Search devices"))?;
    put(&pane, search.clone(), 19, 22, 254, 41)?;
    let tree = tree_view()?;
    let scrolled = ScrolledWindow::new()?;
    scrolled.set_child(Some(OwnedWidget::new(tree.clone())))?;
    put(&pane, scrolled, 14, 78, 264, 398)?;
    let mut icons = vec![];
    for d in &DEVICES {
        icons.push(kit::icon(d.icon, 88)?);
    }
    put(&pane, VSeparator::new(), 292, 0, 1, 486)?;
    let details = Fixed::new();
    for icon in &icons {
        put(&details, icon.clone(), 8, 15, 94, 94)?;
    }
    let title = text(&details, "", "model", 122, 29, 408, 38)?;
    put(&details, kit::icon(hardware::STATUS, 14)?, 122, 75, 14, 14)?;
    let status = text(&details, "", "status", 144, 66, 376, 32)?;
    let stack = Stack::new();
    let mut fields = vec![];
    for (page, name) in HEADINGS.iter().enumerate() {
        let (body, values) = info(page)?;
        let body = OwnedWidget::new(body);
        body.show_all()?;
        stack.add_titled(body, name.to_string(), name.to_string())?;
        fields.push(values);
    }
    let tabs = StackSwitcher::new()?;
    tabs.set_stack(Some(&stack))?;
    put(&details, tabs, 9, 143, 523, 40)?;
    put(&details, stack, 0, 196, 540, 255)?;
    put(&pane, details.clone(), 326, 13, 548, 460)?;
    let empty = text(&pane, "No matching devices", "model", 365, 174, 420, 60)?;
    let app = Rc::new(Preview {
        selected: Cell::new(0),
        tree: tree.clone(),
        query: RefCell::default(),
        expanded: RefCell::default(),
        icons,
        title,
        status,
        fields,
        empty,
        details,
    });
    let weak = Rc::downgrade(&app);
    tree.get_selection().connect_changed(move |ev| {
        if let (Some(ui), Some(path)) = (weak.upgrade(), ev.selected.first()) {
            match device_at(&ui.tree, path) {
                Ok(Some(n)) => {
                    if let Err(e) = ui.select(n) {
                        eprintln!("{e}")
                    }
                }
                Ok(None) => {
                    if let Err(e) = ui.open_group(path) {
                        eprintln!("{e}")
                    }
                }
                Err(e) => eprintln!("{e}"),
            }
        }
    });
    let weak = tree.downgrade();
    tree.connect_row_activated(move |event| {
        if let Some(tree) = weak.upgrade() {
            if event.path.indices().len() == 1 {
                let path = &event.path;
                if let Err(e) = tree.row_expanded(path).and_then(|open| {
                    if open {
                        tree.collapse_row(path)
                    } else {
                        tree.expand_row(path, false)
                    }
                }) {
                    eprintln!("{e}")
                }
            }
        }
    });
    let weak = Rc::downgrade(&app);
    tree.connect_row_expanded(move |event| {
        if let Some(ui) = weak.upgrade() {
            if let Err(e) = ui.remember(&event.path, true) {
                eprintln!("{e}")
            }
        }
    });
    let weak = Rc::downgrade(&app);
    tree.connect_row_collapsed(move |event| {
        if let Some(ui) = weak.upgrade() {
            if let Err(e) = ui.remember(&event.path, false) {
                eprintln!("{e}")
            }
        }
    });
    let weak = Rc::downgrade(&app);
    let entry = search.entry().downgrade();
    search.entry().connect_property_notify(move |_| {
        if let (Some(ui), Some(e)) = (weak.upgrade(), entry.upgrade()) {
            if let Ok(q) = e.get_text() {
                if let Err(e) = ui.search(&q) {
                    eprintln!("{e}")
                }
            }
        }
    });
    win.set_child(Some(&OwnedWidget::new(pane)))?;
    let event_loop = host.runtime.main_loop();
    let quit = event_loop.clone();
    win.widget().connect_changed(move |ch| {
        if matches!(ch, WidgetChange::Destroyed) {
            quit.main_quit();
        }
    })?;
    win.widget().show_all()?;
    app.search("")?;
    kit::set_shown(&app.empty.widget(), false)?;
    if let Some(e) = win.take_native_error() {
        return Err(e.into());
    }
    event_loop.main()?;
    win.widget().destroy();
    Ok(())
}
