// Two independent HexTk component studies with the same Classic window chrome.
use hextk::widget::WidgetChange;
use hextk::*;
use std::sync::Arc;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
#[allow(dead_code)]
#[path = "../../../apps/xfce_session/window_kit.rs"]
mod kit;
mod appearance_policy {
    pub fn resolve_session_theme(_: Option<&std::path::Path>) -> hextk::Theme {
        hextk::Theme::light()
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
mod cell_renderer_pixbuf;
mod column_tree_store;
#[allow(dead_code)]
#[path = "../device-manager/hardware.rs"]
mod hardware;
type Icon = Arc<ImagePixels>;
fn pixels(svg: &str, size: u32) -> Result<Icon> {
    Ok(Arc::new(
        svg::SvgDocument::parse(svg.as_bytes())?.render(size, size, None)?,
    ))
}
fn image_type() -> ColumnType {
    ColumnType::Boxed(std::any::TypeId::of::<Icon>())
}
fn column(title: &str, width: i32, center: bool) -> Result<TreeViewColumn> {
    let col = TreeViewColumn::new()?;
    col.set_title(title)?;
    col.set_min_width(width)?;
    let btn = col.get_button();
    kit::class(&btn.widget(), "column")?;
    if center {
        col.set_alignment(0.5)?;
    } else if let Some(child) = btn.get_child() {
        child.widget_state().set_margin_start(14);
    }
    Ok(col)
}
fn main() -> Result<()> {
    let host = kit::Host::open()?;
    host.load_fonts()?;
    let (title, height, tree) = match std::env::args().nth(1).as_deref() {
        None | Some("store") => ("ColumnTreeStore", 572, column_tree_store::build()?),
        Some("icons") => ("CellRendererPixbuf", 648, cell_renderer_pixbuf::build()?),
        _ => return Err("Choose store or icons".into()),
    };
    let win = host.window("device-widgets", "HexTkStudy", include_str!("classic.css"))?;
    win.set_default_size(598, height);
    win.set_resizable(false);
    win.set_title(Some(title))?;
    let head = HeaderBar::new()?;
    head.set_title(Some(title))?;
    head.set_show_close_button(true);
    win.set_titlebar(Some(&OwnedWidget::new(head)))?;
    let pane = Fixed::new();
    let scroll = ScrolledWindow::new()?;
    scroll.set_overlay_scrolling(false)?;
    scroll.set_child(Some(OwnedWidget::new(tree)))?;
    let obj = OwnedWidget::new(scroll);
    obj.widget_state().set_size_request(554, height - 98);
    pane.put(&obj, 22, 22)?;
    win.set_child(Some(&OwnedWidget::new(pane)))?;
    let main_loop = host.runtime.main_loop();
    let quit = main_loop.clone();
    win.widget().connect_changed(move |ch| {
        if matches!(ch, WidgetChange::Destroyed) {
            quit.main_quit();
        }
    })?;
    win.widget().show_all()?;
    if let Some(e) = win.take_native_error() {
        return Err(e.into());
    }
    main_loop.main()?;
    win.widget().destroy();
    Ok(())
}
