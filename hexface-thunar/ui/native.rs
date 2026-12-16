//! Translate the visible slice of the file model to native HexTk widgets.
//! Shared by the X11 window and Wayland's scaled, offscreen widget pass.
use super::*;
use crate::{BoxOrientation, ColumnType, ColumnValue, ListSelectionMode, TreePath};
use std::{any::TypeId, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Command,
    Menu,
    Popup,
    Tools,
    Places,
    Heading,
    Tabs(usize),
    Pages,
    Mixed,
    Details(usize),
    Compact(usize),
    Icons(usize),
    Scroll(bool, Rail),
    Editor,
    Toggle,
    Text,
    Status,
    Progress,
    Grip,
    Rule,
    Blank,
    Preview,
}

impl Kind {
    pub(super) fn for_action(cmd: &Cmd, name: &str) -> Self {
        match cmd {
            _ if name == "status" => Self::Status,
            _ if name == "preview-pane" => Self::Preview,
            _ if name.contains("trash-item-") => Self::Details(2),
            Cmd::Menu(Menu::Main(_)) => Self::Menu,
            Cmd::EditPoint => Self::Editor,
            Cmd::File(Op::Page(_)) => Self::Pages,
            Cmd::File(Op::Recursive) => Self::Toggle,
            Cmd::Preview if name != "preview" => Self::Toggle,
            Cmd::Notebook(side, _, _) if !name.contains("tabs-") => Self::Tabs(*side),
            Cmd::Scroll(_, horizontal, _, r) => Self::Scroll(*horizontal, *r),
            Cmd::Divider | Cmd::PreviewResize | Cmd::SideResize | Cmd::Resize(..) => Self::Grip,
            Cmd::Blank(_) => Self::Blank,
            Cmd::Toggle | Cmd::Nav(Action::Hidden) | Cmd::Hover | Cmd::First | Cmd::Multi => {
                Self::Toggle
            }
            Cmd::None => Self::Text,
            _ => Self::Command,
        }
    }
}
#[derive(Clone)]
pub(super) struct Part {
    pub kind: Kind,
    pub bounds: [u32; 4],
    pub start: usize,
    pub count: usize,
}
impl Part {
    pub fn cells<'a>(&self, v: &'a View) -> &'a [Control] {
        &v.controls[self.start..self.start + self.count]
    }
}
pub(super) fn parts(v: &View) -> Vec<Part> {
    let mut result: Vec<Part> = vec![];
    for (i, c) in v.controls.iter().enumerate() {
        let [x, y, w, h] = c.bounds;
        let kind = if c.popup && c.name != "menu-border" {
            Kind::Popup
        } else if c.name == "menu-border" || c.name.starts_with("rubber-") {
            Kind::Blank
        } else if matches!(c.kind, Kind::Command)
            && (c.label.starts_with("✓ ") || c.label.starts_with("□ "))
        {
            Kind::Toggle
        } else {
            c.kind
        };
        if let Some(prev) = result.last_mut()
            && prev.kind == kind
        {
            let [a, b, u, z] = prev.bounds;
            let contiguous = match kind {
                Kind::Tabs(_) | Kind::Pages | Kind::Tools | Kind::Menu | Kind::Icons(_) => {
                    b == y && (x + w == a || a + u == x)
                }
                Kind::Scroll(..) => true,
                Kind::Places | Kind::Compact(_) | Kind::Popup => x == a && w == u && y == b + z,
                Kind::Details(_) => y < b + z || (y == b + z && x >= a && x < a + u),
                _ => false,
            };
            if contiguous {
                prev.bounds = [
                    x.min(a),
                    y.min(b),
                    (x + w).max(a + u) - x.min(a),
                    (y + h).max(b + z) - y.min(b),
                ];
                prev.count += 1;
                continue;
            }
        }
        result.push(Part {
            kind,
            bounds: c.bounds,
            start: i,
            count: 1,
        });
    }
    result
}

type Pixels = Arc<crate::image::ImagePixels>;
type Activate = Rc<dyn Fn(usize)>;

fn image(c: &Control) -> Result<Option<crate::Image>> {
    let Some((edge, pixels)) = c
        .tool
        .as_ref()
        .or(c.preview.as_ref())
        .or(c.graphic.as_ref())
    else {
        return Ok(None);
    };
    Ok(Some(crate::Image::new_from_scaled_pixels(
        pixels.clone(),
        crate::geometry::PixelDimensions::new(*edge, *edge)?,
    )?))
}
fn pixbuf(c: &Control) -> ColumnValue {
    if let Some((_, pixels)) = c.preview.as_ref().or(c.graphic.as_ref()) {
        ColumnValue::boxed(pixels.clone())
    } else {
        ColumnValue::Boxed {
            type_: TypeId::of::<Pixels>(),
            value: None,
        }
    }
}
fn label(text: &str) -> Result<crate::Label> {
    let l = crate::Label::new(text);
    l.set_xalign(0.0)?;
    l.set_single_line_mode(true)?;
    l.set_ellipsize(crate::text_layout::TextEllipsizeMode::End)?;
    Ok(l)
}
fn identify(w: &crate::widget::WidgetState, c: &Control) -> Result<()> {
    w.set_name(Some(&c.name))?;
    settings_access::name(w, c.tip.as_deref().unwrap_or(&c.label))?;
    w.set_tooltip_text(c.tip.as_deref())?;
    Ok(())
}

fn details(cells: &[Control], activate: Activate) -> Result<OwnedWidget> {
    let cols = cells
        .iter()
        .take_while(|c| c.bounds[1] == cells[0].bounds[1])
        .count();
    let mut types = vec![ColumnType::String; cols];
    types.push(ColumnType::Boxed(TypeId::of::<Pixels>()));
    let store = crate::ColumnListStore::new(&types)?;
    for row in cells.chunks(cols) {
        let mut values: Vec<_> = row
            .iter()
            .enumerate()
            .map(|(i, c)| (i, ColumnValue::String(Some(c.label.clone()))))
            .collect();
        if let Some(c) = row.iter().find(|c| c.inline_icon.is_some()) {
            values.push((cols, pixbuf(c)))
        }
        store.insert_with_values(-1, &values)?;
    }
    let tree = crate::TreeView::new()?;
    tree.set_headers_visible(false)?;
    tree.set_show_expanders(false)?;
    tree.set_enable_tree_lines(false)?;
    for (i, c) in cells[..cols].iter().enumerate() {
        let col = crate::TreeViewColumn::new()?;
        col.set_sizing(crate::TreeColumnSizing::Fixed)?;
        col.set_fixed_width(c.bounds[2].max(1) as i32)?;
        if c.inline_icon.is_some() {
            let icon = crate::CellRendererPixbuf::new().renderer();
            let edge = c.artwork.map_or(18, |a| a.1) as i32;
            icon.set_fixed_size(edge + 6, edge)?;
            icon.set_alignment(0.5, 0.5)?;
            col.pack_start(&icon, false)?;
            col.add_attribute(&icon, "pixbuf", cols)?;
        }
        let text = crate::CellRendererText::new().renderer();
        text.set_fixed_size(-1, c.bounds[3].saturating_sub(2).max(1) as i32)?;
        text.set_padding(4, 0)?;
        if c.numeric {
            text.set_alignment(1., 0.5)?;
        }
        col.pack_start(&text, true)?;
        col.add_attribute(&text, "text", i)?;
        tree.append_column(&col)?;
    }
    tree.set_model(Some(store.model()))?;
    let selection = tree.get_selection();
    selection.set_mode(ListSelectionMode::Multiple)?;
    for (i, row) in cells.chunks(cols).enumerate() {
        if row[0].active {
            selection.select_path(&TreePath::from_indices(&[i as i32])?)?;
        }
    }
    tree.connect_row_activated(move |ev| {
        if let Some(&i) = ev.path.indices().first() {
            activate(i as usize * cols)
        }
    });
    Ok(OwnedWidget::new(tree))
}
// The offscreen host lacks TreeView's bin windows. At higher densities
// its pixbuf cells also split raster rows. Native ListBox with Image
// retains logical column positions and the complete physical artwork.
fn list_columns(cells: &[Control]) -> Result<OwnedWidget> {
    let cols = cells
        .iter()
        .take_while(|c| c.bounds[1] == cells[0].bounds[1])
        .count();
    let list = crate::ListBox::new();
    list.set_selection_mode(ListSelectionMode::Multiple)?;
    for row in cells.chunks(cols) {
        let line = crate::WidgetBox::new(BoxOrientation::Horizontal, 0);
        for c in row {
            let [_, _, w, h] = c.bounds;
            let cell = crate::WidgetBox::new(BoxOrientation::Horizontal, 4);
            if let Some(icon) = image(c)? {
                icon.widget().set_margin_start(4)?;
                cell.add(OwnedWidget::new(icon))?;
            }
            let text = label(&c.label)?;
            if c.numeric {
                text.set_xalign(1.)?;
            }
            cell.pack_start(OwnedWidget::new(text), true, true, 4)?;
            cell.widget().set_size_request(w as i32, h as i32)?;
            line.add(OwnedWidget::new(cell))?;
        }
        let item = list.insert(OwnedWidget::new(line), -1)?;
        identify(&item.widget(), &row[0])?;
        if row[0].active {
            list.select_row(Some(&item))?;
        }
    }
    Ok(OwnedWidget::new(list))
}
// One FlowBox per visible row. Unlike the pixbuf cell, native Image can
// retain the source density independently of its logical allocation.
fn icons(cells: &[Control], activate: Activate) -> Result<OwnedWidget> {
    let grid = crate::FlowBox::new();
    grid.set_selection_mode(ListSelectionMode::Multiple)?;
    grid.set_homogeneous(true)?;
    grid.set_max_children_per_line(cells.len() as u32)?;
    grid.set_min_children_per_line(cells.len() as u32)?;
    grid.set_column_spacing(0)?;
    grid.set_row_spacing(0)?;
    for c in cells {
        let [_, _, w, h] = c.bounds;
        let tile = crate::WidgetBox::new(BoxOrientation::Vertical, 4);
        if let Some(icon) = image(c)? {
            icon.widget().set_margin_top(6)?;
            tile.pack_start(OwnedWidget::new(icon), false, true, 0)?;
        }
        let name = crate::Label::new(&c.label);
        name.set_xalign(0.5)?;
        name.set_justify(crate::LabelJustification::Center)?;
        tile.pack_start(OwnedWidget::new(name), false, true, 0)?;
        tile.widget()
            .set_size_request(w.saturating_sub(1) as i32, h as i32)?;
        let child = grid.insert(OwnedWidget::new(tile), -1)?;
        identify(&child.widget(), c)?;
        if c.active {
            grid.select_child(&child)?;
        }
    }
    grid.connect_child_activated(move |child| {
        if let Ok(i) = usize::try_from(child.index()) {
            activate(i);
        }
    });
    Ok(OwnedWidget::new(grid))
}
fn places(cells: &[Control], activate: Activate) -> Result<OwnedWidget> {
    let list = crate::ListBox::new();
    for c in cells {
        let line = crate::WidgetBox::new(BoxOrientation::Horizontal, 6);
        line.widget().set_margin_start(14)?;
        if let Some(icon) = image(c)? {
            line.add(OwnedWidget::new(icon))?;
        }
        let text = label(&c.label)?;
        text.set_max_width_chars(1)?;
        line.pack_start(OwnedWidget::new(text), true, true, 0)?;
        let row = list.insert(OwnedWidget::new(line), -1)?;
        row.widget().set_size_request(-1, c.bounds[3] as i32)?;
        identify(&row.widget(), c)?;
        if c.active {
            list.select_row(Some(&row))?;
        }
    }
    list.connect_row_activated(move |row| activate(row.index() as usize));
    Ok(OwnedWidget::new(list))
}

fn tabs(cells: &[Control], activate: Activate) -> Result<OwnedWidget> {
    let notebook = crate::Notebook::new();
    notebook.set_show_border(false)?;
    let mut current = 0;
    // Dialog pages have a label only. Folder tabs also have a close control.
    let dialog = cells[0].kind == Kind::Pages;
    let stride = if dialog { 1 } else { 2 };
    for (i, pair) in cells.chunks(stride).enumerate() {
        let c = &pair[0];
        let tab = crate::WidgetBox::new(BoxOrientation::Horizontal, 2);
        let caption = label(&c.caption())?;
        identify(&caption.widget(), c)?;
        if dialog {
            caption
                .widget()
                .set_size_request(c.bounds[2].saturating_sub(22) as i32, 18)?;
        } else {
            caption.set_max_width_chars(1)?;
            caption.widget().set_size_request(1, 18)?;
        }
        tab.pack_start(OwnedWidget::new(caption), true, true, 0)?;
        if let Some(close) = pair.get(1) {
            let b = Button::new("×");
            b.set_relief(crate::ButtonRelief::None)?;
            apply_style(b.widget())?;
            b.widget().get_style_context()?.add_class("tab-close")?;
            b.widget().set_size_request(18, 18)?;
            identify(&b.widget(), close)?;
            let act = activate.clone();
            b.connect_clicked(move |_| act(i * 2 + 1))?;
            tab.add(OwnedWidget::new(b))?;
        }
        tab.widget().show_all()?;
        let body = crate::WidgetBox::new(BoxOrientation::Vertical, 0);
        body.widget().show()?;
        let page = notebook.append_page(&OwnedWidget::new(body), &OwnedWidget::new(tab))?;
        notebook.set_tab_packing(page, true, true)?;
        let selected = if dialog { c.active } else { !c.toolbar };
        if selected {
            current = i;
        }
    }
    notebook.set_current_page(current as i32)?;
    notebook.connect_switch_page(move |ev| activate(ev.index * stride));
    Ok(OwnedWidget::new(notebook))
}

fn menu(cells: &[Control], vertical: bool, activate: Activate) -> Result<OwnedWidget> {
    let bar = crate::MenuBar::new(&crate::menu::MenuEnvironment::default());
    let popup = crate::ListBox::new();
    // The vertical list hosts individual menu items outside MenuShell.
    // Reserve the same native check/radio column for all its rows.
    let mut column = Vec::new();
    let mut toggle = 0;
    for (i, c) in cells.iter().enumerate() {
        let item = if let Some(checked) = c.checked {
            let check = crate::CheckMenuItem::new_with_label(&c.label)?;
            check.set_draw_as_radio(matches!(c.cmd, Cmd::View(_) | Cmd::DefaultView(_)))?;
            check.set_active(checked)?;
            check.item().clone()
        } else {
            crate::menu::MenuItem::new_with_label(&c.label)?
        };
        identify(&item.widget(), c)?;
        item.widget()
            .set_size_request(c.bounds[2] as i32, c.bounds[3] as i32)?;
        item.widget().set_sensitive(c.cmd != Cmd::None)?;
        if c.active {
            item.widget().get_style_context()?.add_class("chosen")?;
        }
        let act = activate.clone();
        item.connect_activate(move |_| act(i));
        if vertical {
            toggle = toggle.max(item.toggle_size_request(0)?);
            column.push(item.clone());
            let slot = crate::overlay::Overlay::new();
            slot.widget()
                .set_size_request(c.bounds[2] as i32, c.bounds[3] as i32)?;
            slot.add_overlay(&OwnedWidget::new(item))?;
            let row = popup.insert(OwnedWidget::new(slot), -1)?;
            row.widget().set_size_request(-1, c.bounds[3] as i32)?;
            if c.active {
                popup.select_row(Some(&row))?;
            }
        } else {
            bar.shell().append(&item)?;
        }
    }
    if vertical {
        for item in column {
            item.toggle_size_allocate(toggle)?;
        }
        Ok(OwnedWidget::new(popup))
    } else {
        Ok(OwnedWidget::new(bar))
    }
}

fn apply_style(widget: &crate::widget::WidgetState) -> Result<()> {
    let style = widget.get_style_context()?;
    thread_local! {
        static STYLE: Result<Arc<crate::css::CssStylesheet>> = crate::css::CssStylesheet::parse(
            "* { color: #192d45; background-color: #ffffff; }
             entry selection { background-color: #2865ae; color: #ffffff; }
             button { border: 0px solid transparent; padding: 2px 5px; border-radius: 0; }
             button:hover, menuitem:hover { background-color: #d6e6fa; }
             .toolbar, toolbar, menubar, statusbar { background-color: #f4f6f9; }
             button.flat { border: 0px solid transparent; border-radius: 5px; background-color: #f4f6f9; }
             button.flat:hover, button.flat:focus { background-color: #d6e6fa; }
             button.flat:active { background-color: #bdd5f2; }
             button.flat.window-close:hover, button.flat.window-close:active { background-color: #ffb9b9; }
             button.flat.chosen, .chosen, menuitem.chosen { background-color: #dce9fa; color: #173f77; }
             button.tab-close { padding: 0; border: 0px solid transparent; border-radius: 0; background-color: transparent; }
             button.tab-close:hover { background-color: #d6e6fa; }
             .pane-strip { background-color: #c8d3dd; }
             .pane-strip.focused { background-color: #3378ce; }
             .pane-strip.target { background-color: #11917b; }
             .grip { background-color: #cad6e0; }
             .band { background-color: #388ae5; }
             .cursor { border: 1px solid #4883ba; }
             *:disabled { color: #8d9bad; }",650).map(Arc::new).map_err(Into::into);
    }
    style.add_provider(STYLE.with(|s| s.as_ref().cloned().map_err(|e| e.to_string()))?);
    Ok(())
}

fn tools(cells: &[Control], activate: Activate) -> Result<OwnedWidget> {
    let env = crate::ToolEnvironment::default();
    let bar = crate::Toolbar::new(&env);
    bar.set_show_arrow(false)?;
    bar.set_button_relief(crate::ButtonRelief::None)?;
    bar.set_style(crate::ToolbarStyle::BothHorizontal)?;
    for (i, c) in cells.iter().enumerate() {
        let icon = image(c)?.map(OwnedWidget::new);
        let name = icon.is_none().then_some(c.label.as_str());
        let tool = crate::ToolButton::new(&env, icon, name)?;
        tool.button().set_relief(crate::ButtonRelief::None)?;
        let button = tool.button();
        let widget = button.widget();
        widget.get_style_context()?.add_class("flat")?;
        if c.name == "window-close" {
            widget.get_style_context()?.add_class("window-close")?;
        }
        settings_access::name(widget, c.tip.as_deref().unwrap_or(&c.label))?;
        apply_style(widget)?;
        tool.button().widget().set_sensitive(c.cmd != Cmd::None)?;
        if c.cmd == Cmd::None {
            tool.button().widget().set_opacity(0.42)?;
        }
        if c.active {
            tool.button()
                .widget()
                .get_style_context()?
                .add_class("chosen")?;
        }
        identify(&tool.item().widget(), c)?;
        tool.item()
            .widget()
            .set_size_request(c.bounds[2] as i32, c.bounds[3] as i32)?;
        tool.item().widget().set_sensitive(c.cmd != Cmd::None)?;
        let act = activate.clone();
        tool.connect_clicked(move |_| act(i));
        bar.insert(tool.item(), -1)?;
    }
    Ok(OwnedWidget::new(bar))
}

pub(super) fn update_entry(entry: &crate::Entry, v: &View, c: &Control) -> Result<()> {
    identify(&entry.widget(), c)?;
    v.field.replace(Some(address::Field::Live(entry.clone())));
    let primary = crate::EntryIconPosition::Primary;
    if let Some((_, pixels)) = &c.tool {
        if !entry
            .get_icon_pixbuf(primary)
            .is_some_and(|old| Arc::ptr_eq(&old, pixels))
        {
            entry.set_icon_from_pixbuf(primary, Some(pixels.clone()));
        }
    }
    if let Some(ed) = &v.editor {
        if entry.get_text()? != ed.text {
            entry.set_text(&ed.text)?;
        }
        if ed.kind == Edit::Search {
            entry.set_placeholder_text(Some(v.settings.lang.tr("Search in this folder")))?;
        } else {
            entry.set_placeholder_text(None)?;
        }
        let caret = ed.text[..ed.caret].chars().count();
        let anchor = ed.anchor.unwrap_or(ed.caret);
        entry
            .editable()
            .select_region(ed.text[..anchor].chars().count(), Some(caret));
    } else {
        entry.set_placeholder_text(None)?;
        let text = if c.active {
            c.label.strip_prefix("› ").unwrap_or(&c.label)
        } else {
            &c.label
        };
        if entry.get_text()? != text {
            entry.set_text(text)?;
        }
        let end = text.chars().count();
        entry.editable().select_region(end, Some(end));
    }
    Ok(())
}

pub(super) fn build(part: &Part, v: &View, activate: Option<Activate>) -> Result<OwnedWidget> {
    let offscreen = activate.is_none();
    let activate = activate.unwrap_or_else(|| Rc::new(|_| {}));
    let cells = part.cells(v);
    let c = &cells[0];
    let [_, _, w, h] = part.bounds;
    let object = match part.kind {
        Kind::Details(_) | Kind::Compact(_) if offscreen || v.scale != 120 => list_columns(cells)?,
        Kind::Details(_) | Kind::Compact(_) => details(cells, activate)?,
        Kind::Icons(_) => icons(cells, activate)?,
        Kind::Heading => {
            let heading = label(&c.label)?;
            // Only fixed group labels pass through the markup parser.
            heading.set_markup(format!("<b>{}</b>", c.label))?;
            heading.widget().set_margin_start(6)?;
            let row = crate::WidgetBox::new(BoxOrientation::Horizontal, 0);
            row.pack_start(OwnedWidget::new(heading), true, true, 0)?;
            OwnedWidget::new(row)
        }
        Kind::Places => places(cells, activate)?,
        Kind::Tabs(_) | Kind::Pages => tabs(cells, activate)?,
        Kind::Popup | Kind::Menu => menu(cells, part.kind == Kind::Popup, activate)?,
        Kind::Tools => tools(cells, activate)?,
        Kind::Progress => {
            let bar = crate::ProgressBar::new();
            bar.set_show_text(true)?;
            bar.set_text(Some(&c.label))?;
            // The widget is not attached to its frame clock until parenting.
            bar.pulse(0)?;
            OwnedWidget::new(bar)
        }
        Kind::Status => {
            let status = crate::Statusbar::new()?;
            status.push(status.get_context_id("folder")?, &c.label)?;
            OwnedWidget::new(status)
        }
        Kind::Scroll(horizontal, r) => {
            let axis = if horizontal {
                BoxOrientation::Horizontal
            } else {
                BoxOrientation::Vertical
            };
            let adjustment = crate::Adjustment::new(
                (r.position - r.start) as f64,
                0.,
                r.span as f64,
                1.,
                r.length as f64,
                r.length as f64,
            )?;
            OwnedWidget::new(crate::Scrollbar::new(axis, Some(adjustment))?)
        }
        Kind::Editor => {
            let entry = crate::Entry::new("")?;
            entry.set_width_chars(1);
            update_entry(&entry, v, c)?;
            OwnedWidget::new(entry)
        }
        Kind::Toggle | Kind::Mixed => {
            let text = c
                .label
                .strip_prefix("✓ ")
                .or_else(|| c.label.strip_prefix("□ "))
                .unwrap_or(&c.label);
            let check = crate::CheckButton::new(text);
            check.set_active(c.label.starts_with("✓ ") || c.active)?;
            check.set_inconsistent(c.kind == Kind::Mixed)?;
            check.widget().set_sensitive(c.cmd != Cmd::None)?;
            check.connect_toggled(move |_| activate(0))?;
            OwnedWidget::new(check)
        }
        Kind::Rule => OwnedWidget::new(crate::Separator::new(BoxOrientation::Horizontal)),
        Kind::Grip => OwnedWidget::new(crate::Separator::new(BoxOrientation::Vertical)),
        Kind::Blank if matches!(c.cmd, Cmd::Focus(_)) => {
            OwnedWidget::new(crate::Separator::new(BoxOrientation::Horizontal))
        }
        Kind::Blank => OwnedWidget::new(crate::WidgetBox::new(BoxOrientation::Horizontal, 0)),
        Kind::Text | Kind::Preview => {
            if let Some(icon) = image(c)? {
                let line = crate::WidgetBox::new(
                    if c.name.starts_with("comparison-") {
                        BoxOrientation::Horizontal
                    } else {
                        BoxOrientation::Vertical
                    },
                    2,
                );
                line.add(OwnedWidget::new(icon))?;
                line.add(OwnedWidget::new(label(&c.label)?))?;
                OwnedWidget::new(line)
            } else {
                OwnedWidget::new(label(&c.label)?)
            }
        }
        Kind::Command => {
            let button = Button::new(c.caption());
            if c.name.starts_with("sort-") || c.name.starts_with("location-") {
                button.set_xalign(if c.numeric { 1. } else { 0. })?;
            }
            button.set_relief(crate::ButtonRelief::None)?;
            if let Some(icon) = image(c)? {
                button.set_image(Some(&icon))?;
                button.set_always_show_image(true)?;
                button.set_image_position(if v.settings.rtl {
                    crate::ButtonImagePosition::Right
                } else {
                    crate::ButtonImagePosition::Left
                })?;
            }
            button.connect_clicked(move |_| activate(0))?;
            OwnedWidget::new(button)
        }
    };
    let widget = object.widget_state();
    if v.settings.rtl {
        widget.set_direction(Some(crate::WidgetLayoutDirection::RightToLeft))?;
    }
    identify(&widget, c)?;
    let style = widget.get_style_context()?;
    apply_style(&widget)?;
    if c.tinted() {
        style.add_class("toolbar")?;
    }
    if c.active && cells.len() == 1 {
        style.add_class("chosen")?;
    }
    if c.cursor && cells.len() == 1 {
        style.add_class("cursor")?;
    }
    if matches!(c.cmd, Cmd::Focus(_)) {
        style.add_class("pane-strip")?;
        if c.active {
            style.add_class("focused")?;
        }
        if c.cursor {
            style.add_class("target")?;
        }
    }
    if matches!(c.cmd, Cmd::Resize(..)) {
        widget.set_margin_start(2)?;
        widget.set_margin_end(2)?;
    }
    if matches!(part.kind, Kind::Grip | Kind::Rule) || c.name == "menu-border" {
        style.add_class("grip")?;
    }
    if c.name.starts_with("rubber-") {
        style.add_class("band")?;
    }
    let width = if matches!(c.cmd, Cmd::Resize(..)) {
        w.saturating_sub(4)
    } else {
        w
    };
    widget.set_size_request(width.max(1) as i32, h.max(1) as i32)?;
    widget.show_all()?;
    Ok(object)
}

#[cfg(any(feature = "native-wayland", test))]
pub(super) fn raster(v: &View, w: u32, h: u32, scale: u32) -> Result<Pixels> {
    v.field.replace(None);
    let surface = crate::OffscreenWindow::new()?;
    let fixed = crate::Fixed::new();
    for part in parts(v) {
        let [x, y, width, height] = part.bounds;
        let mut widget = build(&part, v, None)?;
        // Native subwindows lay out children relative to their own origin.
        // Render them locally before placing the scaled result on the host.
        if widget.widget_state().get_has_window() {
            let layer = crate::OffscreenWindow::new()?;
            layer.set_child(Some(&widget))?;
            layer.widget().show_all()?;
            layer.render_at_scale(crate::ScaleFactor::new(scale, 120)?)?;
            if let Some(entry) = widget.downcast_ref::<crate::Entry>() {
                v.field.replace(address::Field::capture(entry));
            }
            let img = layer.get_pixbuf()?.ok_or("Empty native child window")?;
            layer.widget().destroy();
            widget = OwnedWidget::new(crate::Image::new_from_scaled_pixels(
                img,
                crate::geometry::PixelDimensions::new(width, height)?,
            )?);
        }
        fixed.put(&widget, x as i32, y as i32)?;
    }
    let overlay = crate::overlay::Overlay::new();
    overlay.add_overlay(&OwnedWidget::new(fixed.clone()))?;
    surface.set_child(Some(&OwnedWidget::new(overlay)))?;
    surface.widget().set_size_request(w as i32, h as i32)?;
    surface.window().set_default_size(w as i32, h as i32)?;
    surface.widget().show_all()?;
    surface.render_at_scale(crate::ScaleFactor::new(scale, 120)?)?;
    let field = v.field.take();
    if let Some(address::Field::Live(entry)) = field {
        v.field.replace(address::Field::capture(&entry));
    } else {
        v.field.replace(field);
    }
    if let Some(error) = fixed.take_class_error() {
        return Err(error.into());
    }
    let pixels = surface
        .get_pixbuf()?
        .ok_or("HexTk returned an empty Thunar frame")?;
    surface.widget().destroy();
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_folder_views() -> Result<()> {
        let root = std::env::temp_dir().join(format!("hexface-widgets-{}", std::process::id()));
        fs::create_dir(&root)?;
        struct Folder(PathBuf);
        impl Drop for Folder {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _folder = Folder(root.clone());
        for name in ["Documents", "Downloads", "Music", "Pictures", "✓ example"] {
            fs::create_dir(root.join(name))?;
        }
        let prefs = root.join(".prefs");
        let mut pane = Pane::new(root.clone(), false, prefs.clone())?;
        let start = Instant::now();
        while pane.order.len() != 5 {
            pane.poll()?;
            assert!(start.elapsed().as_secs() < 5);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut v = View::new(Tab::single(pane), root, prefs);
        for mode in [Mode::Details, Mode::Icons, Mode::Compact] {
            v.scale = 120;
            v.handle(Cmd::View(mode), 0);
            v.layout(1060, 610);
            let mut count = 0;
            for part in parts(&v) {
                let widget = build(&part, &v, Some(Rc::new(|_| {})))?;
                match part.kind {
                    Kind::Icons(_) => {
                        assert!(widget.downcast_ref::<crate::FlowBox>().is_some());
                        count += part.count;
                    }
                    Kind::Details(_) | Kind::Compact(_) => {
                        assert!(widget.downcast_ref::<crate::TreeView>().is_some());
                        count += part
                            .cells(&v)
                            .iter()
                            .filter(|c| c.bounds[0] == part.bounds[0])
                            .count();
                    }
                    Kind::Places => assert!(widget.downcast_ref::<crate::ListBox>().is_some()),
                    Kind::Tabs(_) => assert!(widget.downcast_ref::<crate::Notebook>().is_some()),
                    Kind::Tools => assert!(widget.downcast_ref::<crate::Toolbar>().is_some()),
                    Kind::Status => assert!(widget.downcast_ref::<crate::Statusbar>().is_some()),
                    _ => {}
                }
            }
            assert_eq!(count, 5);
            for scale in [120, 150, 180, 210, 240] {
                v.scale = scale;
                v.layout(1060, 610);
                let mut icons = 0;
                for c in v.controls.iter().filter(|c| c.kind == Kind::Tools) {
                    if let Some((edge, image)) = &c.tool {
                        icons += 1;
                        assert_eq!(image.dimensions().width(), *edge);
                        assert_eq!(image.dimensions().height(), *edge);
                        assert!(*edge + 8 <= c.bounds[2].min(c.bounds[3]));
                    }
                }
                assert!(icons >= 4);
                let pixels = raster(&v, 1060, 610, scale)?;
                let edge = |n: u32| n * scale / 120;
                assert_eq!(pixels.dimensions().width(), edge(1060));
                assert_eq!(pixels.dimensions().height(), (610 * scale).div_ceil(120));
                for part in parts(&v) {
                    if !matches!(
                        part.kind,
                        Kind::Details(_)
                            | Kind::Icons(_)
                            | Kind::Compact(_)
                            | Kind::Menu
                            | Kind::Places
                            | Kind::Tabs(_)
                            | Kind::Status
                    ) {
                        continue;
                    }
                    let [x, y, w, h] = part.bounds;
                    let ink = (edge(y)..edge(y + h))
                        .flat_map(|j| (edge(x)..edge(x + w)).map(move |i| (i, j)))
                        .filter(|&(i, j)| {
                            pixels
                                .surface()
                                .pixel(i, j)
                                .is_some_and(|p| p.alpha > 100 && p.red < 120 && p.green < 120)
                        })
                        .count();
                    assert!(ink > 10, "{:?} {:?} was empty", part.kind, part.bounds);
                }
            }
        }
        v.handle(Cmd::Menu(Menu::Main(2)), 0);
        v.layout(1060, 610);
        assert!(v.controls.iter().any(|c| c.name == "view-preview"
            && c.checked == Some(v.input.options.preview)
            && !c.label.contains('✓')));
        raster(&v, 1060, 610, 150)?;
        v.controls.clear();
        let mut mixed = scene::button(
            "owner-read",
            "Read",
            Cmd::File(Op::Permission(0o400)),
            false,
        );
        mixed.kind = Kind::Mixed;
        scene::row(&mut v.controls, [0, 0, 124, 32], vec![mixed]);
        let check = build(&parts(&v)[0], &v, None)?;
        assert!(
            check
                .downcast_ref::<crate::CheckButton>()
                .unwrap()
                .presentation()
                .inconsistent
        );
        let pages = (0..3)
            .map(|i| scene::button("page", "Page", Cmd::File(Op::Page(i)), i == 1))
            .collect();
        scene::row(&mut v.controls, [0, 32, 450, 32], pages);
        let obj = build(&parts(&v)[1], &v, None)?;
        let notebook = obj.downcast_ref::<crate::Notebook>().unwrap();
        assert_eq!(notebook.n_pages(), 3);
        assert_eq!(notebook.current_page(), 1);
        Ok(())
    }
    #[test]
    fn tabs_reclaim_space_and_transfer_with_their_selection() -> Result<()> {
        let dir = std::env::temp_dir().join(format!(
            "hexface-long-notebook-folder-{}",
            std::process::id()
        ));
        fs::create_dir(&dir)?;
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _scratch = Scratch(dir.clone());
        let prefs = dir.join(".prefs");
        fs::write(dir.join("one.txt"), b"abc")?;
        let mut p = Pane::new(dir.clone(), false, prefs.clone())?;
        let start = Instant::now();
        while p.pending() {
            p.poll()?;
            assert!(start.elapsed().as_secs() < 5);
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut v = View::new(Tab::single(p), dir.clone(), prefs.clone());
        let bounds =
            |v: &View, name: &str| v.controls.iter().find(|c| c.name == name).unwrap().bounds;
        let has = |v: &View, name: &str| v.controls.iter().any(|c| c.name == name);
        v.scale = 180;
        v.layout(1060, 610);
        let first = bounds(&v, "thunar-7");
        assert!(!has(&v, "tab-0"));
        v.handle(Cmd::AlwaysShowTabs, 0);
        v.layout(1060, 610);
        assert!(hexface_thunar::chrome::Chrome::load(&prefs).always_show_tabs);
        assert!(has(&v, "tab-0") && bounds(&v, "thunar-7")[1] == first[1] + 35);
        v.handle(Cmd::AlwaysShowTabs, 0);
        v.key("t", 4);
        v.layout(1060, 610);
        assert!(bounds(&v, "tab-0")[2].abs_diff(bounds(&v, "tab-1")[2]) <= 1);
        assert!(!has(&v, "tabs-back"));
        v.key("w", 4);
        v.layout(1060, 610);
        assert!(!has(&v, "tab-0") && bounds(&v, "thunar-7") == first);
        v.work.pane_mut().pick(0, false, false);
        v.key("t", 4);
        v.handle(Cmd::Split, 0);
        v.layout(1440, 610);
        assert!(has(&v, "inactive-tab-0") && !has(&v, "tab-0"));
        let center = |v: &View, name: &str| {
            let [x, y, w, h] = bounds(v, name);
            [(x + w / 2) as f64, (y + h / 2) as f64]
        };
        for cancel in [true, false] {
            let source = v
                .controls
                .iter()
                .position(|c| c.name == "inactive-tab-0")
                .unwrap();
            v.begin_drag(source, center(&v, "inactive-tab-0"), 0);
            v.motion(center(&v, "pane-1"));
            v.layout(1440, 610);
            assert!(v.controls.iter().any(|c| c.name == "pane-1" && c.cursor));
            if cancel {
                v.key("Escape", 0);
            }
            v.release_drag(0);
            v.layout(1440, 610);
            if cancel {
                assert_eq!(v.book(0).unwrap().tabs.len(), 2);
                assert_eq!(v.book(1).unwrap().tabs.len(), 1);
            }
        }
        assert_eq!(v.focus_side, 1);
        assert_eq!(v.book(0).unwrap().tabs.len(), 1);
        assert_eq!(v.work.tabs.len(), 2);
        assert!(v.status_text().contains("one.txt"));
        assert!(has(&v, "tab-1") && !has(&v, "inactive-tab-0"));
        for _ in 2..10 {
            v.key("t", 4);
        }
        v.layout(1440, 610);
        assert!(has(&v, "tabs-back") && has(&v, "tab-9") && !has(&v, "tab-0"));
        Ok(())
    }
    #[test]
    fn behavior_reset_and_single_click_are_scoped() -> Result<()> {
        use hexface_thunar::view::{Click, Options};
        let root = std::env::temp_dir().join(format!("hexface-click-{}", std::process::id()));
        fs::create_dir(&root)?;
        struct Folder(PathBuf);
        impl Drop for Folder {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _scratch = Folder(root.clone());
        let prefs = root.join(".prefs");
        fs::create_dir_all(root.join("Photos/New"))?;
        let options = Options {
            click: Click::Double,
            hover: true,
            binary: false,
            width: 312,
            ..Options::default()
        };
        options.save(&prefs)?;
        let pane = Pane::new(root.clone(), false, prefs.clone())?;
        let mut view = View::new(Tab::single(pane), root.clone(), prefs.clone());
        view.settings.checking = None;
        view.settings.locks = vec!["/hover-select".into()];
        view.reset_section(preferences::Section::Behavior)?;
        assert_eq!(
            Options::load(&prefs),
            Options {
                click: Click::Single,
                ..options
            }
        );
        let start = Instant::now();
        for path in [root.clone(), root.join("Photos")] {
            while view.work.pane().pending() {
                view.work.pane_mut().poll()?;
                assert!(start.elapsed().as_secs() < 5);
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(view.work.pane().path, path);
            view.click_file(0, 0)?;
        }
        assert!(!view.work.pane().pending());
        assert_eq!(view.work.pane().path, root.join("Photos"));
        Ok(())
    }

    #[test]
    fn toolbar_location_and_status_follow_the_active_folder() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("hexface location {}", std::process::id()));
        fs::create_dir(&dir)?;
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _scratch = Scratch(dir.clone());
        let prefs = dir.join(".prefs");
        fs::create_dir(dir.join("Folder A"))?;
        fs::write(dir.join("first.txt"), b"hello")?;
        fs::write(dir.join("second.txt"), b"world!")?;
        let mut p = Pane::new(dir.clone(), false, prefs.clone())?;
        let start = Instant::now();
        while p.pending() {
            p.poll()?;
            assert!(start.elapsed().as_secs() < 5);
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut v = View::new(Tab::single(p), dir.clone(), prefs.clone());
        let bounds =
            |v: &View, name: &str| v.controls.iter().find(|c| c.name == name).unwrap().bounds;
        v.layout(800, 600);
        let nav = v
            .controls
            .iter()
            .filter(|c| c.kind == Kind::Tools)
            .collect::<Vec<_>>();
        assert_eq!(
            nav.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["thunar-0", "thunar-1", "thunar-2", "home", "search"]
        );
        assert_eq!(bounds(&v, "menu-divider"), [0, 30, 800, 1]);
        assert_eq!(nav[0].bounds, [12, 31, 48, 46]);
        assert_eq!(bounds(&v, "search"), [740, 31, 48, 46]);
        assert_eq!(nav[0].cmd, Cmd::None);
        assert!(nav[0].tool.is_some());
        assert!(
            v.status_text().contains("1 folder") && v.status_text().contains("2 files (11 bytes)")
        );
        v.work.pane_mut().pick(1, false, false);
        assert!(v.status_text().contains("first.txt"));
        v.work.pane_mut().pick(0, false, true);
        let mixed = v.status_text();
        assert!(
            mixed.contains("2 selected")
                && mixed.contains("1 folder")
                && mixed.contains("1 file (5 bytes)")
        );
        v.handle(Cmd::Menu(Menu::Main(2)), 0);
        assert!(v.status_text().contains("display files"));
        v.key("Escape", 0);
        assert_eq!(v.status_text(), mixed);
        v.handle(Cmd::Preview, 0);
        v.handle(Cmd::Split, 0);
        for (w, h) in [(800, 600), (1280, 800), (1920, 1080), (800, 600)] {
            v.layout(w, h);
            assert_eq!(bounds(&v, "status"), [0, h - 30, w, 30]);
            for name in [
                "divider",
                "sidebar-divider",
                "preview-pane",
                "preview-divider",
            ] {
                let [x, y, width, height] = bounds(&v, name);
                assert_eq!(y + height, h - 30);
                assert!(x + width <= w);
            }
            assert!(
                v.controls
                    .iter()
                    .all(|c| c.bounds[0] + c.bounds[2] <= w && c.bounds[1] + c.bounds[3] <= h)
            );
        }
        v.handle(Cmd::Split, 0);
        v.handle(Cmd::Preview, 0);
        v.layout(800, 600);
        let location = bounds(&v, "location");
        let search = bounds(&v, "search");
        v.key("l", 4);
        v.layout(800, 600);
        assert_eq!(bounds(&v, "editor"), location);
        assert_eq!(
            v.editor.as_ref().unwrap().selected().as_deref(),
            dir.to_str()
        );
        v.handle(Cmd::Insert("path ".repeat(120)), 0);
        assert!(v.editor.as_ref().unwrap().visible(location[2]).0 > 0);
        v.key("Escape", 0);
        assert_eq!(v.location_text(), dir.to_string_lossy());
        for (i, query) in ["first", "second"].iter().enumerate() {
            if i > 0 {
                v.handle(Cmd::New, 0);
            }
            v.key("f", 4);
            v.layout(800, 600);
            assert_eq!(bounds(&v, "editor"), location);
            assert_eq!(bounds(&v, "search"), search);
            v.handle(Cmd::Insert(query.to_string()), 0);
            v.key("Return", 0);
            assert_eq!(v.work.pane().query.as_deref(), Some(*query));
        }
        v.handle(Cmd::Tab(0), 0);
        v.handle(Cmd::Stop, 0);
        assert_eq!(v.status_text(), mixed);
        v.handle(Cmd::Tab(1), 0);
        assert_eq!(v.work.pane().query.as_deref(), Some("second"));
        v.handle(Cmd::Stop, 0);
        v.handle(Cmd::Breadcrumbs, 0);
        v.layout(800, 600);
        assert!(v.controls.iter().any(|c| c.name == "root"));
        assert!(hexface_thunar::chrome::Chrome::load(&prefs).breadcrumbs);
        v.handle(Cmd::Tool(4, 0), 0);
        assert!(
            !hexface_thunar::chrome::Chrome::load(&prefs)
                .hidden
                .contains(&4)
        );
        v.handle(Cmd::ResetTools, 0);
        assert!(
            hexface_thunar::chrome::Chrome::load(&prefs)
                .hidden
                .contains(&4)
        );
        v.key("l", 4);
        v.handle(Cmd::Insert(uri(&dir.join("Folder A"))?), 0);
        v.key("Return", 0);
        let start = Instant::now();
        while v.work.pane().pending() {
            v.work.pane_mut().poll()?;
            assert!(start.elapsed().as_secs() < 5);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(v.work.pane().path, dir.join("Folder A"));
        Ok(())
    }
}
