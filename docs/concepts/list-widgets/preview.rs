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
mod cell_renderer_text;
#[allow(dead_code)]
#[path = "../device-manager/hardware.rs"]
mod hardware;
mod scrolled_window;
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
        None | Some("text") => ("CellRendererText", 572, cell_renderer_text::build()?),
        Some("scroll") => ("ScrolledWindow", 404, scrolled_window::build()?),
        _ => return Err("Choose text or scroll".into()),
    };
    let win = host.window("device-widgets", "HexTkStudy", include_str!("classic.css"))?;
    win.set_default_size(598, height);
    win.set_resizable(true);
    win.set_title(Some(title))?;
    let head = HeaderBar::new()?;
    head.set_title(Some(title))?;
    head.set_show_close_button(true);
    win.set_titlebar(Some(&OwnedWidget::new(head)))?;
    let scroll = ScrolledWindow::new()?;
    scroll.set_policies(ScrolledWindowPolicies {
        horizontal: ScrolledWindowPolicy::Automatic,
        vertical: ScrolledWindowPolicy::Automatic,
    })?;
    scroll.set_overlay_scrolling(false)?;
    for bar in [scroll.hscrollbar(), scroll.vscrollbar()] {
        bar.set_steppers(ScrollbarSteppers {
            backward_leading: false,
            forward_trailing: false,
            ..Default::default()
        });
    }
    scroll.set_min_content_width(300);
    scroll.set_min_content_height(145);
    scroll.set_child(Some(OwnedWidget::new(tree)))?;
    let body = OwnedWidget::new(scroll);
    let w = body.widget_state();
    w.set_margin_top(22);
    w.set_margin_bottom(22);
    w.set_margin_start(22);
    w.set_margin_end(22);
    win.set_child(Some(&body))?;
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
