use hextk::widget::WidgetChange;
use hextk::*;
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
// Native visual study. Nothing is written to the user's profile.
fn put(pane: &Fixed, item: impl WidgetObject, x: i32, y: i32, w: i32, h: i32) -> Result<()> {
    let item = OwnedWidget::new(item);
    item.widget_state().set_size_request(w, h);
    pane.put(&item, x, y)?;
    Ok(())
}
fn main() -> Result<()> {
    let before = std::env::args().any(|a| a == "--before");
    let host = kit::Host::open()?;
    host.load_fonts()?;
    let style = if before {
        include_str!("classic.css").to_owned()
    } else {
        format!(
            "{}\n{}",
            include_str!("classic.css"),
            include_str!("spacing.css")
        )
    };
    let win = host.window("preferences-spacing", "HexTkStudy", &style)?;
    win.set_title(Some("Preferences"))?;
    win.set_default_size(504, 376);
    win.set_resizable(false);
    let head = HeaderBar::new()?;
    head.set_title(Some("Preferences"))?;
    head.set_show_close_button(true);
    win.set_titlebar(Some(&OwnedWidget::new(head)))?;
    let pane = Fixed::new();
    for (i, title) in ["Profile name", "Language", "Start page"]
        .iter()
        .enumerate()
    {
        let label = Label::new(*title);
        label.set_xalign(if before { 0.5 } else { 1. });
        put(&pane, label, 18, 23 + i as i32 * 54, 119, 40)?;
    }
    let x = if before { 172 } else { 153 };
    let profile = Entry::new("Alex")?;
    put(&pane, profile, x, 23, 474 - x, 40)?;
    let language = ComboBoxText::new()?;
    for lang in ["English", "Português", "Español", "Ελληνικά"] {
        language.append_text(lang)?;
    }
    language.set_active(Some(0))?;
    put(&pane, language, x, 77, 474 - x, 40)?;
    let home = RadioButton::new("Home");
    let last = RadioButton::new_from("Last tab", &home)?;
    home.set_active(true)?;
    let remember = CheckButton::new("Remember this choice");
    remember.set_active(true)?;
    if !before {
        for btn in [home.button(), last.button(), remember.button()] {
            btn.set_xalign(0.);
        }
    }
    let next = if before { 146 } else { 99 };
    put(&pane, home, x, 131, next, 40)?;
    put(&pane, last, x + next, 131, 474 - x - next, 40)?;
    put(
        &pane,
        remember,
        if before { x - 7 } else { x },
        177,
        474 - x,
        40,
    )?;
    put(&pane, HSeparator::new(), 26, 236, 452, 1)?;
    for (i, caption) in ["Apply", "Cancel"].iter().enumerate() {
        let button = Button::new(*caption);
        kit::class(&button.widget(), "action")?;
        let weak = win.widget().downgrade();
        button.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.destroy();
            }
        })?;
        put(&pane, button, 228 + i as i32 * 128, 257, 118, 40)?;
    }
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
