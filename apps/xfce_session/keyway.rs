//! Keyway in Hexface. All widgets use the installed static HexTk SDK.
//! Unlike the extension UI this window never receives typing from other apps.
use super::{App, Menu, MenuItem};
use hextk::{
    Button, Entry, GdkNativeDisplayManager, Label, OwnedWidget, Window,
    application::ApplicationRuntime, box_layout::BoxOrientation, css::CssStylesheet,
    toolkit_init::GtkInitialization, widget_box::WidgetBox, widget_layout::WidgetMargins,
};
use serde_json::Value;
use std::{process::Command, rc::Rc};
use x11rb::{
    connection::Connection,
    protocol::{
        xkb,
        xproto::{AtomEnum, ConnectionExt},
    },
    rust_connection::RustConnection,
};
const CORE: u16 = 256;
#[path = "virtual_keyboard.rs"]
mod virtual_keyboard;

fn agent(display: &str, args: &[&str]) -> Result<Value> {
    let reply = Command::new("keyway")
        .arg("desktop-v1")
        .args(args)
        .env("DISPLAY", display)
        .env("XDG_CURRENT_DESKTOP", "Hexface:XFCE")
        .env("XDG_SESSION_TYPE", "x11")
        .env_remove("WAYLAND_DISPLAY")
        .output()?;
    if !reply.status.success() {
        return Err(String::from_utf8_lossy(&reply.stderr)
            .trim()
            .to_owned()
            .into());
    }
    if !args.is_empty() {
        return Ok(Value::Null);
    }
    let state: Value = serde_json::from_slice(&reply.stdout)?;
    if state["version"] != 1 || !state["sources"].is_array() {
        return Err("Unsupported Keyway desktop interface".into());
    }
    Ok(state)
}

struct Layouts {
    conn: RustConnection,
    root: u32,
    names: u32,
    display: String,
}
impl Layouts {
    fn open(display: &str) -> Result<Self> {
        let (conn, screen) = x11rb::connect(Some(display))?;
        if !xkb::use_extension(&conn, 1, 0)?.reply()?.supported {
            return Err("XKB unavailable".into());
        }
        let root = conn.setup().roots[screen].root;
        let names = conn.intern_atom(false, b"_XKB_RULES_NAMES")?.reply()?.atom;
        let events = xkb::EventType::STATE_NOTIFY
            | xkb::EventType::NEW_KEYBOARD_NOTIFY
            | xkb::EventType::MAP_NOTIFY
            | xkb::EventType::NAMES_NOTIFY;
        xkb::select_events(
            &conn,
            CORE,
            Default::default(),
            events,
            Default::default(),
            Default::default(),
            &Default::default(),
        )?
        .check()?;
        conn.change_window_attributes(
            root,
            &x11rb::protocol::xproto::ChangeWindowAttributesAux::new()
                .event_mask(x11rb::protocol::xproto::EventMask::PROPERTY_CHANGE),
        )?
        .check()?;
        Ok(Self {
            conn,
            root,
            names,
            display: display.to_owned(),
        })
    }
    fn changed(&self) -> Result<bool> {
        use x11rb::protocol::Event;
        let mut changed = false;
        while let Some(event) = self.conn.poll_for_event()? {
            changed |= match event {
                Event::XkbStateNotify(e) => e.changed.contains(xkb::StatePart::GROUP_STATE),
                Event::XkbNewKeyboardNotify(_)
                | Event::XkbMapNotify(_)
                | Event::XkbNamesNotify(_) => true,
                Event::PropertyNotify(e) => e.atom == self.names,
                _ => false,
            };
        }
        Ok(changed)
    }
    fn group(&self) -> Result<u8> {
        Ok(xkb::get_state(&self.conn, CORE)?.reply()?.group.into())
    }
    fn ids(&self) -> Result<Vec<String>> {
        let count = xkb::get_controls(&self.conn, CORE)?
            .reply()?
            .num_groups
            .min(4);
        let names = self
            .conn
            .get_property(false, self.root, self.names, AtomEnum::STRING, 0, 4096)?
            .reply()?;
        let mut fields = std::str::from_utf8(&names.value)?.split('\0');
        let layouts = fields.nth(2).unwrap_or_default().split(',');
        let mut variants = fields.next().unwrap_or_default().split(',');
        Ok(layouts
            .take(count as usize)
            .filter(|s| !s.is_empty())
            .map(|layout| match variants.next() {
                Some(v) if !v.is_empty() => format!("{layout}+{v}"),
                _ => layout.to_owned(),
            })
            .collect())
    }
    fn select(&self, id: &str, integrated: bool) -> Result<()> {
        let index = self
            .ids()?
            .iter()
            .position(|s| s == id)
            .ok_or("Layout no longer available")?;
        if integrated {
            agent(&self.display, &["select", id])?;
        } else {
            xkb::latch_lock_state(
                &self.conn,
                CORE,
                Default::default(),
                Default::default(),
                true,
                (index as u8).into(),
                Default::default(),
                false,
                0,
            )?
            .check()?;
        }
        Ok(())
    }
}

fn launch(display: &str, keyboard: bool) -> Result<()> {
    let mut command =
        Command::new(std::env::current_exe()?.with_file_name("hextk-desktop-session"));
    command.arg("--keyway").env("DISPLAY", display);
    if keyboard {
        command.arg("--keyboard");
    }
    let mut child = command.spawn()?;
    std::thread::Builder::new()
        .name("hexface-keyboard".into())
        .spawn(move || {
            let _ = child.wait();
        })?;
    Ok(())
}

pub(super) fn attach(app: &Rc<App>, row: &WidgetBox) -> Result<()> {
    let Ok(layouts) = Layouts::open(app.display.get_name()) else {
        return Ok(());
    };
    let layouts = Rc::new(layouts);
    let button = Button::new("");
    button.widget().set_name(Some("keyway-switcher"))?;
    button.widget().set_no_show_all(true)?;
    button
        .widget()
        .set_tooltip_text(Some("Switch keyboard layout"))?;
    button
        .widget()
        .get_accessible()?
        .set_name(Some("Switch keyboard layout"));
    row.pack_start(OwnedWidget::new(button.clone()), false, true, 0)?;
    let update = |button: &Button, layouts: &Layouts| -> Result<()> {
        let ids = layouts.ids()?;
        let enabled = ids.len() > 1;
        if enabled {
            let id = ids
                .get(layouts.group()? as usize)
                .ok_or("Unknown XKB group")?;
            button.set_label(id.split('+').next().unwrap_or(id).to_uppercase())?;
            button
                .widget()
                .set_tooltip_text(Some(&format!("Keyboard layout · {id}")))?;
        }
        button.widget().set_visible(enabled)?;
        Ok(())
    };
    update(&button, &layouts)?;
    let anchor = button.downgrade();
    let weak = Rc::downgrade(app);
    let state = layouts.clone();
    button.connect_clicked(move |_| {
        if let (Some(app), Some(button)) = (weak.upgrade(), anchor.upgrade()) {
            app.report(popup(&app, &button, &state));
        }
    })?;
    let anchor = button.downgrade();
    app.session_application
        .main_loop()
        .timeout_add(120, move || {
            let Some(button) = anchor.upgrade() else {
                return false;
            };
            if button.widget().is_destroyed() {
                return false;
            }
            match layouts.changed() {
                Ok(true) => {
                    let _ = update(&button, &layouts);
                }
                Ok(false) => (),
                Err(_) => return false,
            }
            true
        })?;
    Ok(())
}
fn popup(app: &Rc<App>, button: &Button, layouts: &Rc<Layouts>) -> Result<()> {
    use hextk::gdk_window::GdkGravity;
    let ids = layouts.ids()?;
    if ids.len() < 2 {
        return Ok(());
    }
    for previous in app.plugin_menus.take() {
        if !previous.widget().is_destroyed() {
            previous.popdown()?;
            previous.widget().destroy();
        }
    }
    let menu = Menu::new(&app.menus)?;
    let active = layouts.group()? as usize;
    let snapshot = agent(&layouts.display, &[]).ok();
    let integrated = snapshot.is_some();
    for (i, id) in ids.into_iter().enumerate() {
        let label = snapshot
            .as_ref()
            .and_then(|s| {
                s["sources"]
                    .as_array()?
                    .iter()
                    .find(|source| source["id"] == id)?["name"]
                    .as_str()
            })
            .unwrap_or(&id);
        let item = MenuItem::new_with_label(&format!(
            "{}  {label}",
            if i == active { "✓" } else { "  " }
        ))?;
        let layouts = layouts.clone();
        let weak = Rc::downgrade(app);
        item.connect_activate(move |_| {
            if let Some(app) = weak.upgrade() {
                app.report(layouts.select(&id, integrated));
            }
        });
        menu.shell().append(&item)?;
    }
    menu.shell()
        .append(&hextk::menu::SeparatorMenuItem::new()?.menu_item())?;
    for (title, keyboard) in [("On-screen keyboard", true), ("Keyboard settings…", false)] {
        let item = MenuItem::new_with_label(title)?;
        let display = layouts.display.clone();
        let weak = Rc::downgrade(app);
        item.connect_activate(move |_| {
            if let Some(app) = weak.upgrade() {
                app.report(launch(&display, keyboard));
            }
        });
        menu.shell().append(&item)?;
    }
    menu.widget().show_all()?;
    menu.popup_at_widget(
        button.widget(),
        GdkGravity::NorthEast,
        GdkGravity::SouthEast,
    )?;
    app.plugin_menus.borrow_mut().push(menu);
    Ok(())
}
use std::{sync::Arc, time::Duration};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const STYLE: &str = r#"
window, box {background-color:#f2eff8;}
label {color:#242039;font-size:15px;}
label.title {font-size:24px;font-weight:700;}
label.section {font-size:16px;font-weight:700;}
label.note {font-size:14px;color:#544b69;}
entry, button {font-size:15px;color:#262139;background-color:#ffffff;border:1px solid #d8d1e5;border-radius:12px;padding:6px;}
button:hover {background-color:#fce4ef;border-color:#b96d96;}
button.active, button.save {background-color:#992f63;color:#ffffff;border-color:#872552;}
button.active:hover, button.save:hover {background-color:#ad3e76;}
entry:focus,button:focus {border-color:#af5182;}
"#;
fn add(
    parent: &WidgetBox,
    child: OwnedWidget,
    height: i32,
    class: &str,
    style: &Arc<CssStylesheet>,
) -> Result<()> {
    let w = child.widget_state();
    let ctx = w.get_style_context()?;
    ctx.add_provider(style.clone());
    if !class.is_empty() {
        ctx.add_class(class)?;
    }
    w.set_size_request(-1, height)?;
    parent.pack_start(child, false, true, 0)?;
    Ok(())
}
fn caption(
    parent: &WidgetBox,
    text: &str,
    height: i32,
    class: &str,
    style: &Arc<CssStylesheet>,
) -> Result<Label> {
    let label = Label::new(text);
    label.set_xalign(0.)?;
    add(
        parent,
        OwnedWidget::new(label.clone()),
        height,
        class,
        style,
    )?;
    Ok(label)
}
#[cfg(feature = "native-wayland")]
#[path = "keyway_wayland.rs"]
mod wayland;
pub fn command(options: &[String]) -> Result<()> {
    #[cfg(feature = "native-wayland")]
    if std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland")
        || (std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_some())
    {
        return wayland::run(options);
    }
    let display = std::env::var("DISPLAY")?;
    let layouts = Rc::new(Layouts::open(&display)?);
    if std::env::var_os("HEXTK_GPU").is_none()
        && !layouts.conn.query_extension(b"DRI3")?.reply()?.present
    {
        hextk::gpu::set_gpu_preference(hextk::gpu::GpuPreference::Cpu);
    }
    let manager = GdkNativeDisplayManager::new();
    let runtime = ApplicationRuntime::with_display_manager(&manager);
    let compact = options.iter().any(|s| s == "--switcher");
    let mut args = std::env::args().take(1).collect();
    if !runtime.context().wait_future(
        GtkInitialization::new(&runtime).init_check(&mut args),
        Duration::from_secs(8),
    )? {
        return Err("Hexface display unavailable".into());
    }
    if options.iter().any(|s| s == "--keyboard") {
        return virtual_keyboard::run(&runtime, layouts);
    }
    let window = Window::with_environment(&runtime.window_environment())?;
    let main_loop = runtime.main_loop();
    window.set_title(Some("Keyway — Hexface"))?;
    let style = Arc::new(CssStylesheet::parse(STYLE, 600)?);
    window
        .widget()
        .get_style_context()?
        .add_provider(style.clone());
    let root = WidgetBox::new(BoxOrientation::Vertical, 10);
    root.widget().set_margins(WidgetMargins {
        left: 24,
        right: 24,
        top: 20,
        bottom: 20,
    })?;
    root.widget()
        .get_style_context()?
        .add_provider(style.clone());

    let snapshot = agent(&display, &[]).ok();
    let ids = layouts.ids()?;
    let count = ids.len();
    let active = layouts.group()? as usize;
    window.set_default_size(486, if compact { 210 } else { 370 } + count as i32 * 54)?;
    caption(&root, "Keyboard layouts", 36, "title", &style)?;
    let message = Label::new("");
    message.set_xalign(0.)?;
    let mut buttons = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        let name = snapshot
            .as_ref()
            .and_then(|s| {
                s["sources"]
                    .as_array()?
                    .iter()
                    .find(|row| row["id"] == *id)?["name"]
                    .as_str()
            })
            .unwrap_or(id);
        let button = Button::new(name);
        let status = message.clone();
        let (source, layouts, integrated, quit) = (
            id.clone(),
            layouts.clone(),
            snapshot.is_some(),
            main_loop.clone(),
        );
        button.connect_clicked(move |_| match layouts.select(&source, integrated) {
            Ok(()) if compact => quit.main_quit(),
            Ok(()) => (),
            Err(e) => {
                let _ = status.set_text(e.to_string());
            }
        })?;
        buttons.push(button.widget().get_style_context()?);
        add(
            &root,
            OwnedWidget::new(button),
            44,
            if i == active { "active" } else { "" },
            &style,
        )?;
    }
    let status = message.clone();
    main_loop.timeout_add(150, move || {
        if layouts.changed().unwrap_or(false) {
            if layouts.ids().ok().as_ref() != Some(&ids) {
                let _ = status.set_text("Layouts changed. Reopen to refresh.");
            } else if let Ok(group) = layouts.group() {
                for (i, ctx) in buttons.iter().enumerate() {
                    if i == group as usize {
                        let _ = ctx.add_class("active");
                    } else {
                        ctx.remove_class("active");
                    }
                }
            }
        }
        true
    })?;
    let keyboard = Button::new("On-screen keyboard");
    let target = display.clone();
    let status = message.clone();
    keyboard.connect_clicked(move |_| {
        if let Err(e) = launch(&target, true) {
            let _ = status.set_text(e.to_string());
        }
    })?;
    add(&root, OwnedWidget::new(keyboard), 42, "", &style)?;
    if compact {
        let options = Button::new("Keyboard settings…");
        let quit = main_loop.clone();
        options.connect_clicked(move |_| {
            if launch(&display, false).is_ok() {
                quit.main_quit()
            }
        })?;
        add(&root, OwnedWidget::new(options), 42, "", &style)?;
        add(&root, OwnedWidget::new(message), 28, "note", &style)?;
    } else if let Some(config) = snapshot {
        caption(&root, "Switching shortcuts", 28, "section", &style)?;
        let field = |title: &str, value: String| -> Result<Entry> {
            let line = WidgetBox::new(BoxOrientation::Horizontal, 12);
            let name = Label::new(title);
            name.set_xalign(0.)?;
            name.widget().set_size_request(166, 40)?;
            name.widget()
                .get_style_context()?
                .add_provider(style.clone());
            line.pack_start(OwnedWidget::new(name), false, true, 0)?;
            let entry = Entry::new(&value)?;
            entry
                .widget()
                .get_style_context()?
                .add_provider(style.clone());
            line.pack_start(OwnedWidget::new(entry.clone()), true, true, 0)?;
            add(&root, OwnedWidget::new(line), 40, "", &style)?;
            Ok(entry)
        };
        let next = field(
            "Next layout",
            config["next"].as_str().unwrap_or_default().into(),
        )?;
        let previous = field(
            "Previous layout",
            config["previous"].as_str().unwrap_or_default().into(),
        )?;
        message.set_text("Leave Previous layout empty to disable its shortcut.")?;
        message.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(message.clone()), 38, "note", &style)?;
        let row = WidgetBox::new(BoxOrientation::Horizontal, 12);
        let close = Button::new("Close");
        let quit = main_loop.clone();
        close.connect_clicked(move |_| quit.main_quit())?;
        let save = Button::new("Save shortcuts");
        save.connect_clicked(move |_| {
            let result = (|| -> Result<()> {
                agent(
                    &display,
                    &["shortcuts", &next.get_text()?, &previous.get_text()?],
                )?;
                Ok(())
            })();
            let _ = message.set_text(match result {
                Ok(()) => "Shortcuts saved.".into(),
                Err(e) => e.to_string(),
            });
        })?;
        for (button, class) in [(close, "secondary"), (save, "save")] {
            let ctx = button.widget().get_style_context()?;
            ctx.add_provider(style.clone());
            ctx.add_class(class)?;
            row.pack_start(OwnedWidget::new(button), true, true, 0)?;
        }
        add(&root, OwnedWidget::new(row), 44, "", &style)?;
    } else {
        caption(
            &root,
            "Install a Keyway version with desktop-v1 to edit shortcuts.",
            46,
            "note",
            &style,
        )?;
    }
    let scroll = hextk::ScrolledWindow::new()?;
    scroll.set_child(Some(OwnedWidget::new(root)))?;
    window.set_child(Some(&OwnedWidget::new(scroll)))?;
    let quit = main_loop.clone();
    window.widget().connect_changed(move |change| {
        if matches!(change, hextk::widget::WidgetChange::Destroyed) {
            quit.main_quit();
        }
    })?;
    window.widget().show_all()?;
    if let Some(err) = window.take_native_error() {
        return Err(err.into());
    }
    main_loop.main()?;
    window.widget().destroy();
    Ok(())
}
