//! Translate the visible slice of the file model to native HexTk widgets.
//! Shared by the X11 window and Wayland's scaled, offscreen widget pass.
use super::*;
use crate::{BoxOrientation, ColumnType, ColumnValue, ListSelectionMode, TreePath};
use std::{any::TypeId, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Command,
    Menu,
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
        let kind = if c.name.starts_with("rubber-") {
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
                Kind::Places | Kind::Compact(_) => x == a && w == u && y == b + z,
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
    l.set_xalign(0.0);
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
                icon.widget().set_margin_start(4);
                cell.add(OwnedWidget::new(icon))?;
            }
            let text = label(&c.label)?;
            if c.numeric {
                text.set_xalign(1.);
            }
            if row[0].active {
                apply_style(&text.widget())?;
            }
            cell.pack_start(OwnedWidget::new(text), true, true, 4)?;
            cell.widget().set_size_request(w as i32, h as i32);
            line.add(OwnedWidget::new(cell))?;
        }
        let item = list.insert(OwnedWidget::new(line), -1)?;
        identify(&item.widget(), &row[0])?;
        if row[0].active {
            apply_style(&item.widget())?;
            list.select_row(Some(&item))?;
        }
    }
    Ok(OwnedWidget::new(list))
}

/// Gives a selected item of a list, and its text, the selection's colours.
fn show_selected(item: &crate::widget::WidgetState, text: &crate::widget::WidgetState) -> Result<()> {
    apply_style(item)?;
    apply_style(text)
}

// One FlowBox per visible row. Unlike the pixbuf cell, native Image can
// retain the source density independently of its logical allocation.
fn icons(cells: &[Control], activate: Activate) -> Result<OwnedWidget> {
    let grid = crate::FlowBox::new();
    grid.set_selection_mode(ListSelectionMode::Multiple)?;
    grid.set_homogeneous(true)?;
    grid.set_max_children_per_line(cells.len() as u32);
    grid.set_min_children_per_line(cells.len() as u32);
    grid.set_column_spacing(0);
    grid.set_row_spacing(0);
    for c in cells {
        let [_, _, w, h] = c.bounds;
        let tile = crate::WidgetBox::new(BoxOrientation::Vertical, 4);
        if let Some(icon) = image(c)? {
            icon.widget().set_margin_top(6);
            tile.pack_start(OwnedWidget::new(icon), false, true, 0)?;
        }
        let name = crate::Label::new(&c.label);
        name.set_xalign(0.5);
        name.set_justify(crate::LabelJustification::Center)?;
        tile.pack_start(OwnedWidget::new(name.clone()), false, true, 0)?;
        tile.widget()
            .set_size_request(w.saturating_sub(1) as i32, h as i32);
        let child = grid.insert(OwnedWidget::new(tile), -1)?;
        identify(&child.widget(), c)?;
        if c.active {
            show_selected(&child.widget(), &name.widget())?;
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
        line.widget().set_margin_start(14);
        if let Some(icon) = image(c)? {
            line.add(OwnedWidget::new(icon))?;
        }
        let text = label(&c.label)?;
        text.set_max_width_chars(1);
        line.pack_start(OwnedWidget::new(text.clone()), true, true, 0)?;
        let row = list.insert(OwnedWidget::new(line), -1)?;
        row.widget().set_size_request(-1, c.bounds[3] as i32);
        identify(&row.widget(), c)?;
        if c.active {
            show_selected(&row.widget(), &text.widget())?;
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
                .set_size_request(c.bounds[2].saturating_sub(22) as i32, 18);
        } else {
            caption.set_max_width_chars(1);
            caption.widget().set_size_request(1, 18);
        }
        tab.pack_start(OwnedWidget::new(caption), true, true, 0)?;
        if let Some(close) = pair.get(1) {
            let b = Button::new("×");
            b.set_relief(crate::ButtonRelief::None)?;
            apply_style(b.widget())?;
            b.widget().get_style_context()?.add_class("tab-close")?;
            b.widget().set_size_request(18, 18);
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

/// The key that a shortcut's text names, so the menu shows it as the toolkit writes it.
fn accelerator(text: &str) -> Option<crate::accelerator::AcceleratorKey> {
    use crate::accelerator::{ACCEL_ALT, ACCEL_CONTROL, ACCEL_SHIFT, AcceleratorKey};
    let mut name = text;
    let mut modifiers = 0;
    for (prefix, bit) in [
        ("Ctrl+", ACCEL_CONTROL),
        ("Alt+", ACCEL_ALT),
        ("Shift+", ACCEL_SHIFT),
    ] {
        if let Some(rest) = name.strip_prefix(prefix) {
            name = rest;
            modifiers |= bit;
        }
    }
    let lower = name.to_lowercase();
    let name = match name {
        "←" => "Left",
        "→" => "Right",
        "↑" => "Up",
        "+" => "plus",
        "−" => "minus",
        "Enter" => "Return",
        _ if name.chars().count() == 1 => &lower,
        _ => name,
    };
    let keyval = crate::keyval_from_name(name);
    crate::keyval_name(keyval)?;
    Some(AcceleratorKey { keyval, modifiers })
}

/// The least room between the name of a menu row and its shortcut.
const SHORTCUT_GAP: &str = "   ";

/// One row of a popup menu, without its action or submenu.
pub(super) fn menu_row(c: &Control) -> Result<crate::menu::MenuItem> {
    let (name, keys) = menus::split_label(c);
    let key = keys.and_then(accelerator);
    // The widest row would join its shortcut to its name.
    let text = match key {
        Some(_) => format!("{name}{SHORTCUT_GAP}"),
        None => name.into(),
    };
    let item = if c.kind == Kind::Rule {
        crate::menu::SeparatorMenuItem::new()?.menu_item()
    } else if let Some(checked) = c.checked {
        let check = crate::CheckMenuItem::new_with_label(&text)?;
        check.set_draw_as_radio(menus::exclusive(&c.cmd))?;
        check.set_active(checked)?;
        check.item().clone()
    } else {
        crate::menu::MenuItem::new_with_label(&text)?
    };
    if let Some(key) = key
        && let Some(caption) = item.button().get_child()
        && let Some(caption) = caption.downcast_ref::<crate::accelerator::AcceleratorLabel>()
    {
        caption.set_accel(key)?;
    }
    let widget = item.widget();
    widget.set_name(Some(&c.name))?;
    settings_access::name(&widget, name)?;
    widget.set_sensitive(c.cmd != Cmd::None || c.kind == Kind::Rule)?;
    apply_style(&widget)?;
    Ok(item)
}

pub(super) fn menu_bar(env: &crate::menu::MenuEnvironment) -> Result<crate::MenuBar> {
    let bar = crate::MenuBar::new(env);
    apply_style(&bar.widget())?;
    Ok(bar)
}

pub(super) fn menu_title() -> Result<crate::menu::MenuItem> {
    let item = crate::menu::MenuItem::new_with_mnemonic("")?;
    apply_style(&item.widget())?;
    Ok(item)
}

/// Gives a title of the menu bar its text, its place and the letter that opens it.
pub(super) fn update_title(
    item: &crate::menu::MenuItem,
    c: &Control,
    letter: &str,
) -> Result<()> {
    let start = c.label.to_lowercase().find(letter);
    let mut text = c.label.clone();
    if let Some(start) = start.filter(|&i| text.is_char_boundary(i)) {
        text.insert(start, '_');
    }
    item.set_label(&text)?;
    let widget = item.widget();
    identify(&widget, c)?;
    widget.set_size_request(c.bounds[2] as i32, c.bounds[3] as i32);
    Ok(())
}

/// Scoped Thunar structural classes only; native HexTk widgets (menus, menubar, buttons,
/// entries, scrollbars, trees, notebooks) inherit directly from HexTk's default StyleEngine.
const STYLE: &str = "
button.flat.window-close:hover, button.flat.window-close:active { background-color: @status_destructive_bg; }
.chosen, button.flat.chosen { background-color: @active; }
button.tab-close { padding: 0; min-width: 0; min-height: 0; }
.toolbar, toolbar { background-color: @surface_panel; }
label.toolbar { padding: 0 12px; }
.pane-strip { background-color: @border_default; }
.pane-strip.focused, .band { background-color: @accent; }
.pane-strip.target { background-color: @status_success; }
.grip { background-color: @border_default; }
.cursor { border: 1px solid @accent; }
#transfer-title, #transfer-place, #transfer-count, #transfer-percent, #transfer-figure, #transfer-icon, #transfer-icon label, #transfer-line, #transfer-line label { background-color: transparent; }
";

fn pill_bg_css(spec: &hextk::PillChromeSpec) -> String {
    if spec.has_gradient {
        format!(
            "background-color: {}; background-image: linear-gradient(to bottom, {}, {});",
            spec.background.to_css(),
            spec.gradient_top.to_css(),
            spec.gradient_bottom.to_css()
        )
    } else {
        format!(
            "background-color: {}; background-image: none;",
            spec.background.to_css()
        )
    }
}

fn pill_specular_css(spec: &hextk::PillChromeSpec) -> String {
    if spec.specular_alpha > 0 {
        format!(
            "box-shadow: inset 0 1px rgba(255, 255, 255, {:.3});",
            f32::from(spec.specular_alpha) / 255.0
        )
    } else {
        "box-shadow: none;".to_owned()
    }
}

/// Generate transfer dialog pill and progress CSS from [`hextk::resolve_pill_chrome`] and
/// [`hextk::resolve_progress_chrome`] so live theme and visual-effect toggles apply cleanly (`FX11`).
fn transfer_chrome_css(theme: &hextk::Theme, effects: &hextk::EffectSettings) -> String {
    use std::fmt::Write as _;
    let scale_milli = hextk::DEFAULT_CHROME_SCALE_MILLI;
    let neutral = hextk::resolve_pill_chrome(
        theme,
        effects,
        hextk::PillVariant::Neutral,
        hextk::ChromeInteractionState::Normal,
        scale_milli,
    );
    let neutral_hover = hextk::resolve_pill_chrome(
        theme,
        effects,
        hextk::PillVariant::Neutral,
        hextk::ChromeInteractionState::Hovered,
        scale_milli,
    );
    let neutral_active = hextk::resolve_pill_chrome(
        theme,
        effects,
        hextk::PillVariant::Neutral,
        hextk::ChromeInteractionState::Pressed,
        scale_milli,
    );
    let accent = hextk::resolve_pill_chrome(
        theme,
        effects,
        hextk::PillVariant::Accent,
        hextk::ChromeInteractionState::Normal,
        scale_milli,
    );
    let accent_hover = hextk::resolve_pill_chrome(
        theme,
        effects,
        hextk::PillVariant::Accent,
        hextk::ChromeInteractionState::Hovered,
        scale_milli,
    );
    let accent_active = hextk::resolve_pill_chrome(
        theme,
        effects,
        hextk::PillVariant::Accent,
        hextk::ChromeInteractionState::Pressed,
        scale_milli,
    );
    let progress = hextk::resolve_progress_chrome(theme, effects, 1.0, Some(0.5), scale_milli);

    let nav_r = neutral.pill_radius_px.min(16);
    let round_r = neutral.pill_radius_px.min(20);
    let hide_r = accent.pill_radius_px.min(20);
    let details_r = neutral.pill_radius_px.min(10);
    let text_primary = theme.palette.text.primary.to_css();
    let text_secondary = theme.palette.text.secondary.to_css();
    let percent_color = theme.resolve_accent().active.to_css();
    let divider_color = theme.palette.borders.divider.to_css();
    let hover_flat = theme.resolve_accent().soft_hover.to_css();

    let mut css = String::with_capacity(2048);
    let _ = writeln!(css, "#transfer-line {{ color: {text_primary}; }}");
    let _ = writeln!(
        css,
        "#transfer-title {{ color: {text_primary}; font-size: 17px; font-weight: bold; }}"
    );
    let _ = writeln!(
        css,
        "#transfer-place, #transfer-figure {{ color: {text_secondary}; font-size: 14px; }}"
    );
    let _ = writeln!(
        css,
        "#transfer-count {{ color: {text_primary}; font-size: 14px; }}"
    );
    let _ = writeln!(
        css,
        "#transfer-percent {{ color: {percent_color}; font-size: 17px; font-weight: bold; }}"
    );
    let _ = writeln!(
        css,
        "#transfer-prev, #transfer-next {{ {} border: {}px solid {}; border-radius: {nav_r}px; padding: 0; font-size: 18px; color: {}; {} }}",
        pill_bg_css(&neutral),
        neutral.border_width_px,
        neutral.border.to_css(),
        neutral.text.to_css(),
        pill_specular_css(&neutral),
    );
    let _ = writeln!(
        css,
        "#transfer-prev:hover, #transfer-next:hover {{ {} border-color: {}; }}",
        pill_bg_css(&neutral_hover),
        neutral_hover.border.to_css(),
    );
    let _ = writeln!(css, "#transfer-rule {{ background-color: {divider_color}; }}");
    let _ = writeln!(
        css,
        "#transfer-details {{ background-color: transparent; border-radius: {details_r}px; padding: 4px 10px; color: {text_primary}; font-size: 15px; }}"
    );
    if effects.effective_hover().needs_hover_pass() {
        let _ = writeln!(
            css,
            "#transfer-details:hover {{ background-color: {hover_flat}; }}"
        );
    }
    let _ = writeln!(
        css,
        "#transfer-round {{ {} border: {}px solid {}; border-radius: {round_r}px; padding: 0; {} }}",
        pill_bg_css(&neutral),
        neutral.border_width_px,
        neutral.border.to_css(),
        pill_specular_css(&neutral),
    );
    let _ = writeln!(
        css,
        "#transfer-round:hover {{ {} border-color: {}; }}",
        pill_bg_css(&neutral_hover),
        neutral_hover.border.to_css(),
    );
    let _ = writeln!(
        css,
        "#transfer-round:active {{ {} border-color: {}; }}",
        pill_bg_css(&neutral_active),
        neutral_active.border.to_css(),
    );
    let _ = writeln!(
        css,
        "#transfer-hide {{ {} border: {}px solid {}; border-radius: {hide_r}px; color: {}; font-size: 15px; font-weight: bold; {} }}",
        pill_bg_css(&accent),
        accent.border_width_px,
        accent.border.to_css(),
        accent.text.to_css(),
        pill_specular_css(&accent),
    );
    let _ = writeln!(
        css,
        "#transfer-hide label {{ color: {}; font-weight: bold; }}",
        accent.text.to_css()
    );
    let _ = writeln!(
        css,
        "#transfer-hide:hover {{ {} border-color: {}; }}",
        pill_bg_css(&accent_hover),
        accent_hover.border.to_css(),
    );
    let _ = writeln!(
        css,
        "#transfer-hide:active {{ {} border-color: {}; }}",
        pill_bg_css(&accent_active),
        accent_active.border.to_css(),
    );
    let _ = writeln!(
        css,
        "#transfer-bar, #transfer-bar-still {{ background-color: transparent; }}"
    );
    let _ = writeln!(
        css,
        "#transfer-bar trough, #transfer-bar-still trough {{ background-color: {}; border: {}px solid {}; border-radius: {}px; min-height: {}px; }}",
        progress.track_bg.to_css(),
        progress.border_width_px,
        progress.track_border.to_css(),
        progress.corner_radius_px,
        progress.track_height_px,
    );
    let fill_layer = if progress.has_fill_gradient {
        format!(
            "linear-gradient(to bottom, {}, {})",
            progress.fill_gradient_top.to_css(),
            progress.fill_gradient_bottom.to_css()
        )
    } else {
        format!(
            "linear-gradient(to bottom, {}, {})",
            progress.fill_bg.to_css(),
            progress.fill_bg.to_css()
        )
    };
    let fill_image_rule = if progress.has_fill_gradient {
        format!("background-image: {fill_layer};")
    } else {
        "background-image: none;".to_owned()
    };
    let _ = writeln!(
        css,
        "#transfer-bar progress, #transfer-bar-still progress {{ background-color: {}; {fill_image_rule} border: {}px solid {}; border-radius: {}px; min-height: {}px; }}",
        progress.fill_bg.to_css(),
        progress.border_width_px,
        progress.fill_border.to_css(),
        progress.corner_radius_px,
        progress.track_height_px,
    );
    if progress.glint_alpha > 0 {
        let glint_a = f32::from(progress.glint_alpha) / 255.0;
        let glint_pct = (progress.glint_width_fraction * 100.0).round().clamp(10.0, 80.0) as u32;
        let _ = writeln!(
            css,
            "#transfer-bar progress {{ background-image: linear-gradient(to right, rgba(255, 255, 255, 0), rgba(255, 255, 255, {glint_a:.3}), rgba(255, 255, 255, 0)), {fill_layer}; background-size: {glint_pct}% 100%, 100% 100%; background-repeat: no-repeat; background-position: -60% 0, 0 0; animation: transfer-glint 2.4s linear infinite; }}"
        );
        let _ = writeln!(
            css,
            "@keyframes transfer-glint {{ from {{ background-position: -60% 0, 0 0; }} to {{ background-position: 160% 0, 0 0; }} }}"
        );
    }
    css
}

/// Resolve the transfer progress bar CSS widget ID, binding glint animation to both active job
/// state and HexTk motion/reflection settings (`FX28`).
pub(super) fn transfer_bar_name(running: bool, paused: bool, has_conflict: bool) -> &'static str {
    let state = if has_conflict {
        hextk::motion::TransferJobState::Conflict
    } else if paused {
        hextk::motion::TransferJobState::Paused
    } else if running {
        hextk::motion::TransferJobState::Running
    } else {
        hextk::motion::TransferJobState::Completed
    };
    if hextk::motion::ProgressGlintController::should_animate_glint(
        state,
        &hextk::motion::current_motion_settings(),
        &hextk::effects::current_effect_settings(),
    ) {
        "transfer-bar"
    } else {
        "transfer-bar-still"
    }
}

pub(super) fn apply_style(widget: &crate::widget::WidgetState) -> Result<()> {
    let style = widget.get_style_context()?;
    let theme_gen = hextk::theme::theme_generation();
    let fx_gen = hextk::effects::effect_generation();
    thread_local! {
        static SHEET: std::cell::RefCell<Option<(u64, u64, Arc<crate::css::CssStylesheet>)>> =
            const { std::cell::RefCell::new(None) };
    }
    let sheet = SHEET.with(|slot| -> Result<Arc<crate::css::CssStylesheet>> {
        if let Some((tg, fg, cached)) = slot.borrow().as_ref()
            && *tg == theme_gen
            && *fg == fx_gen
        {
            return Ok(cached.clone());
        }
        let combined = format!(
            "{STYLE}{}",
            transfer_chrome_css(
                &hextk::theme::current_theme(),
                &hextk::effects::current_effect_settings(),
            )
        );
        let parsed = Arc::new(crate::css::CssStylesheet::parse(&combined, 650)?);
        *slot.borrow_mut() = Some((theme_gen, fx_gen, parsed.clone()));
        Ok(parsed)
    })?;
    style.add_provider(sheet);
    Ok(())
}

fn tools(cells: &[Control], activate: Activate) -> Result<OwnedWidget> {
    let env = crate::ToolEnvironment::default();
    let bar = crate::Toolbar::new(&env);
    bar.set_show_arrow(false)?;
    bar.set_button_relief(crate::ButtonRelief::None)?;
    bar.set_style(crate::ToolbarStyle::BothHorizontal)?;
    for (i, c) in cells.iter().enumerate() {
        // A tool button would show each pixel of a bare image as a whole logical one.
        let icon = match image(c)? {
            Some(icon) => {
                let holder = crate::WidgetBox::new(BoxOrientation::Horizontal, 0);
                holder.pack_start(OwnedWidget::new(icon), true, true, 0)?;
                Some(OwnedWidget::new(holder))
            }
            None => None,
        };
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
            tool.button().widget().set_opacity(0.42);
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
            .set_size_request(c.bounds[2] as i32, c.bounds[3] as i32);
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
            heading.widget().set_margin_start(6);
            let row = crate::WidgetBox::new(BoxOrientation::Horizontal, 0);
            row.pack_start(OwnedWidget::new(heading), true, true, 0)?;
            OwnedWidget::new(row)
        }
        Kind::Places => places(cells, activate)?,
        Kind::Tabs(_) | Kind::Pages => tabs(cells, activate)?,
        Kind::Menu => {
            let bar = menu_bar(&crate::menu::MenuEnvironment::default())?;
            for (c, letter) in cells.iter().zip(v.mnemonics()) {
                let title = menu_title()?;
                update_title(&title, c, letter)?;
                bar.shell().append(&title)?;
            }
            OwnedWidget::new(bar)
        }
        Kind::Tools => tools(cells, activate)?,
        Kind::Progress if c.name.starts_with("transfer-bar") => {
            let bar = crate::ProgressBar::new();
            bar.set_fraction(c.label.parse().unwrap_or(0.));
            OwnedWidget::new(bar)
        }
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
            // The bar itself has no background, so its text has one over the whole bar.
            let text = status.label().widget().clone();
            apply_style(&text)?;
            text.get_style_context()?.add_class("toolbar")?;
            text.set_size_request(w as i32, h as i32);
            status.label().set_xalign(0.);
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
            let bar = crate::Scrollbar::new(axis, Some(adjustment))?;
            // As in GTK's theme, a bar has no arrows at its ends.
            bar.set_steppers(crate::ScrollbarSteppers {
                backward_leading: false,
                forward_trailing: false,
                ..Default::default()
            });
            OwnedWidget::new(bar)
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
                let text = label(&c.label)?;
                if c.numeric {
                    text.set_xalign(1.);
                }
                OwnedWidget::new(text)
            }
        }
        Kind::Command => {
            let button = Button::new(c.caption());
            if c.name.starts_with("sort-") || c.name.starts_with("location-") {
                button.set_xalign(if c.numeric { 1. } else { 0. });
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
    // The lists show their selected rows themselves.
    let lists = matches!(
        part.kind,
        Kind::Details(_) | Kind::Icons(_) | Kind::Compact(_) | Kind::Places
    );
    if c.active && cells.len() == 1 && !lists {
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
    // A handle takes the pointer over its whole width and shows a thin line in the middle.
    let margin = if part.kind == Kind::Grip {
        w.saturating_sub(1) / 2
    } else {
        0
    };
    widget.set_margin_start(margin as i16);
    widget.set_margin_end(margin as i16);
    if matches!(part.kind, Kind::Grip | Kind::Rule) {
        style.add_class("grip")?;
    }
    if c.name.starts_with("rubber-") {
        style.add_class("band")?;
    }
    widget.set_size_request((w - 2 * margin).max(1) as i32, h.max(1) as i32);
    widget.show_all()?;
    Ok(object)
}

#[cfg(test)]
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
    surface.widget().set_size_request(w as i32, h as i32);
    surface.window().set_default_size(w as i32, h as i32);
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
                        // The image has the pixels of the screen's scale.
                        let pixels = edge * scale / 120;
                        assert_eq!(image.dimensions().width(), pixels);
                        assert_eq!(image.dimensions().height(), pixels);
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
        assert!(v.menu_items(&Menu::SidePane).iter().any(|c| c.name == "view-preview"
            && c.checked == Some(v.input.options.preview)
            && !c.label.contains('✓')));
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
        // The status text is compared in English.
        v.settings.lang.pt = false;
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
        let row = scene::button("views", "", Cmd::Menu(Menu::Views), false);
        v.hint = Some(menus::command_help(&row, &v.settings.lang));
        assert!(v.status_text().contains("display files"));
        v.hint = None;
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

    #[test]
    fn transfer_chrome_css_parses_across_themes_and_effect_presets() {
        for theme in [hextk::Theme::light(), hextk::Theme::dark()] {
            for fx in [
                hextk::EffectSettings::full(),
                hextk::EffectSettings::minimal(),
                hextk::EffectSettings::off(),
            ] {
                let generated = transfer_chrome_css(&theme, &fx);
                let combined = format!("{STYLE}{generated}");
                crate::css::CssStylesheet::parse(&combined, 650)
                    .expect("transfer chrome CSS must parse without errors");
                if !fx.enabled {
                    assert!(generated.contains("border-radius: 0px;"));
                    assert!(!generated.contains("linear-gradient("));
                    assert!(!generated.contains("@keyframes transfer-glint"));
                }
            }
        }
    }
}
