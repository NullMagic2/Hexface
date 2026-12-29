//! Keyway in Hexface. All widgets use the installed static HexTk SDK.
//! Unlike the extension UI this window never receives typing from other apps.
use super::{App, Menu, MenuItem};
use crate::keyway_config::KeywayConfig;
use hextk::{
    Button, GdkNativeDisplayManager, Image, Label, OwnedWidget, Window,
    application::ApplicationRuntime,
    box_layout::BoxOrientation,
    css::CssStylesheet,
    icon_set::IconSize,
    icon_theme::IconTheme,
    toolkit_init::GtkInitialization,
    widget_box::WidgetBox,
    widget_layout::WidgetMargins,
};
use serde_json::Value;
use std::{process::Command, rc::Rc};
use text::{Language, Message, text};
use x11rb::{
    connection::Connection,
    protocol::{
        xkb,
        xproto::{AtomEnum, ConnectionExt},
    },
    rust_connection::RustConnection,
};
const CORE: u16 = 256;
#[path = "keyway_code_pages.rs"]
mod code_pages;
#[path = "keyway_labels.rs"]
mod labels;
#[path = "keyway_settings.rs"]
mod settings;
#[path = "keyway_text.rs"]
mod text;
#[path = "virtual_keyboard.rs"]
mod virtual_keyboard;

fn agent(display: &str, args: &[&str]) -> Result<Value> {
    if display.is_empty() {
        return Err("Keyway X11 agent unavailable on Wayland".into());
    }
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

/// The keyboard layouts: X11 keeps them in XKB; in the Wayland session Sway keeps them.
struct Layouts {
    conn: Option<RustConnection>,
    root: u32,
    names: u32,
    display: String,
    /// Sway IPC `input` event subscription (Wayland only), avoiding periodic GET_INPUTS polling.
    sway_watch: std::cell::RefCell<Option<crate::desktop_shell::SwayEventWatch>>,
    /// Sway's layouts as last seen, to notice changes (Wayland only).
    seen: std::cell::RefCell<Option<(Vec<String>, u8)>>,
    #[cfg(feature = "native-wayland")]
    labels: labels::Labels,
}
impl Layouts {
    /// Sway's keyboard groups, as Keyway layout ids, and the active one.
    #[cfg(feature = "native-wayland")]
    fn sway(&self) -> Result<(Vec<String>, u8)> {
        let (names, active) = wayland::groups()?;
        let ids = names
            .iter()
            .map(|name| self.labels.id_of(name).unwrap_or_else(|| name.clone()))
            .collect();
        Ok((ids, active as u8))
    }
    #[cfg(not(feature = "native-wayland"))]
    fn sway(&self) -> Result<(Vec<String>, u8)> {
        Err("Wayland is unavailable in the X11-only build".into())
    }
    fn open_sway() -> Result<Self> {
        let layouts = Self {
            conn: None,
            root: 0,
            names: 0,
            display: String::new(),
            sway_watch: std::cell::RefCell::new(crate::desktop_shell::SwayEventWatch::connect(&[
                "input",
            ])),
            seen: Default::default(),
            #[cfg(feature = "native-wayland")]
            labels: labels::Labels::load(Language::English),
        };
        let state = layouts.sway()?;
        layouts.seen.replace(Some(state));
        Ok(layouts)
    }
    fn conn(&self) -> Result<&RustConnection> {
        self.conn.as_ref().ok_or_else(|| "XKB unavailable".into())
    }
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
            conn: Some(conn),
            root,
            names,
            display: display.to_owned(),
            sway_watch: Default::default(),
            seen: Default::default(),
            #[cfg(feature = "native-wayland")]
            labels: labels::Labels::load(Language::English),
        })
    }
    fn changed(&self) -> Result<bool> {
        use x11rb::protocol::Event;
        if self.conn.is_none() {
            let mut watch = self.sway_watch.borrow_mut();
            if let Some(sub) = watch.as_mut() {
                match sub.changed() {
                    Some(false) => return Ok(false),
                    Some(true) => (),
                    None => *watch = crate::desktop_shell::SwayEventWatch::connect(&["input"]),
                }
            }
            drop(watch);
            let state = Some(self.sway()?);
            return Ok(self.seen.replace(state.clone()) != state);
        }
        let mut changed = false;
        while let Some(event) = self.conn()?.poll_for_event()? {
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
        if self.conn.is_none() {
            return Ok(self.sway()?.1);
        }
        Ok(xkb::get_state(self.conn()?, CORE)?.reply()?.group.into())
    }
    fn ids(&self) -> Result<Vec<String>> {
        if self.conn.is_none() {
            return Ok(self.sway()?.0);
        }
        let count = xkb::get_controls(self.conn()?, CORE)?
            .reply()?
            .num_groups
            .min(4);
        let names = self
            .conn()?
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
        #[cfg(feature = "native-wayland")]
        if self.conn.is_none() {
            let (names, _) = wayland::groups()?;
            return wayland::select(index, names.get(index).ok_or("Layout no longer available")?);
        }
        if integrated {
            agent(&self.display, &["select", id])?;
        } else {
            xkb::latch_lock_state(
                self.conn()?,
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

/// Starts another part of the desktop, such as `--keyway` or `--keyway --keyboard`.
fn launch(display: &str, arguments: &[&str]) -> Result<()> {
    let mut command =
        Command::new(std::env::current_exe()?.with_file_name("hextk-desktop-session"));
    command.args(arguments);
    if !display.is_empty() {
        command.env("DISPLAY", display);
    }
    let mut child = command.spawn()?;
    std::thread::Builder::new()
        .name("hexface-keyboard".into())
        .spawn(move || {
            let _ = child.wait();
        })?;
    Ok(())
}

fn language(config: &KeywayConfig) -> Language {
    Language::current(config.interface_language.as_deref())
}

/// Checks passed over after a failed one, about a second.
const RETRY_TICKS: u32 = 8;

/// Puts the switcher at the end of a box of the panel.
pub(super) fn attach(app: &Rc<App>, row: &WidgetBox) -> Result<()> {
    let display = (!app.display.is_wayland()).then(|| app.display.get_name().to_owned());
    let open = move || match &display {
        Some(name) => Layouts::open(name),
        None => Layouts::open_sway(),
    };
    let Ok(layouts) = open() else {
        return Ok(());
    };
    let layouts = Rc::new(std::cell::RefCell::new(Rc::new(layouts)));
    let button = Button::new("");
    button.widget().set_name(Some("keyway-switcher"))?;
    button.widget().set_no_show_all(true)?;
    button.widget().set_focus_on_click(false)?;
    button
        .widget()
        .set_tooltip_text(Some("Switch keyboard layout"))?;
    button
        .widget()
        .get_accessible()?
        .set_name(Some("Switch keyboard layout"));
    row.pack_start(OwnedWidget::new(button.clone()), false, true, 0)?;
    let labels = std::cell::RefCell::new(None);
    let rendered = std::cell::RefCell::new(None::<(bool, Option<String>, bool, Language)>);
    let theme = app.runtime.window_environment().icon_theme();
    let cfg_mtime = std::cell::Cell::new(crate::keyway_config::config_mtime());
    // The active layout's flag and code, such as PT-BR, as Keyway's own switcher shows it.
    let update = move |button: &Button, layouts: &Layouts| -> Result<()> {
        let ids = layouts.ids()?;
        let enabled = ids.len() > 1;
        if enabled {
            let config = KeywayConfig::load();
            let show_flags = config.indicator_flags;
            let language = language(&config);
            let id = ids
                .get(layouts.group()? as usize)
                .ok_or("Unknown XKB group")?;
            let state = (true, Some(id.clone()), show_flags, language);
            if rendered.borrow().as_ref() == Some(&state) {
                return Ok(());
            }
            let mut labels = labels.borrow_mut();
            if labels.as_ref().is_none_or(|(known, _)| *known != language) {
                *labels = Some((language, labels::Labels::load(language)));
            }
            let (_, names) = labels
                .as_ref()
                .ok_or("Keyway labels unavailable")?;
            let content = WidgetBox::new(BoxOrientation::Horizontal, 6);
            if show_flags && let Some(flag) = names.flag(&theme, id) {
                content.pack_start(OwnedWidget::new(flag), false, false, 0)?;
            }
            content.pack_start(
                OwnedWidget::new(Label::new(&names.code(id))),
                false,
                false,
                0,
            )?;
            content.widget().show_all()?;
            button.set_child(Some(&OwnedWidget::new(content)))?;
            let tip = format!("Keyway · {}", names.name(id));
            crate::session_host::window_kit::set_tooltip(button.widget(), Some(&tip))?;
            rendered.replace(Some(state));
        } else {
            let state = (false, None, false, Language::English);
            if rendered.borrow().as_ref() == Some(&state) {
                return Ok(());
            }
            rendered.replace(Some(state));
        }
        crate::session_host::window_kit::set_shown(button.widget(), enabled)?;
        Ok(())
    };
    update(&button, &layouts.borrow())?;
    let anchor = button.downgrade();
    let weak = Rc::downgrade(app);
    let state = layouts.clone();
    button.connect_clicked(move |_| {
        if let (Some(app), Some(button)) = (weak.upgrade(), anchor.upgrade()) {
            app.report(popup(&app, &button, &state.borrow().clone()));
        }
    })?;
    let anchor = button.downgrade();
    let stale = std::cell::Cell::new(false);
    let pause = std::cell::Cell::new(0);
    app.session_application
        .main_loop()
        .timeout_add(200, move || {
            let Some(button) = anchor.upgrade() else {
                return false;
            };
            if button.widget().is_destroyed() {
                return false;
            }
            let now_mtime = crate::keyway_config::config_mtime();
            let config_changed = now_mtime != cfg_mtime.get();
            if config_changed {
                cfg_mtime.set(now_mtime);
            }
            stale.set(stale.get() || config_changed);
            if pause.get() > 0 {
                pause.set(pause.get() - 1);
                return true;
            }
            // A late reply or a lost connection must not leave an old layout on the panel.
            let current = layouts.borrow().clone();
            let drawn = match current.changed() {
                Ok(changed) if !changed && !stale.get() => return true,
                Ok(_) => update(&button, &current),
                Err(_) => open().and_then(|fresh| {
                    let fresh = Rc::new(fresh);
                    layouts.replace(fresh.clone());
                    update(&button, &fresh)
                }),
            };
            stale.set(drawn.is_err());
            if drawn.is_err() {
                pause.set(RETRY_TICKS);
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
    let integrated = agent(&layouts.display, &[]).is_ok();
    let config = KeywayConfig::load();
    let language = language(&config);
    let names = labels::Labels::load(language);
    let theme = app.runtime.window_environment().icon_theme();
    let on_activate = |item: &MenuItem, action: Box<dyn Fn() -> Result<()>>| {
        let weak = Rc::downgrade(app);
        item.connect_activate(move |_| {
            if let Some(app) = weak.upgrade() {
                app.report(action());
            }
        });
    };
    for (i, id) in ids.into_iter().enumerate() {
        // With flags on, a layout without one keeps an empty space, so the names line up.
        let flag = config
            .indicator_flags
            .then(|| names.flag(&theme, &id).unwrap_or_default());
        let item = menu_choice(&theme, flag, &names.name(&id), i == active)?;
        let layouts = layouts.clone();
        on_activate(&item, Box::new(move || layouts.select(&id, integrated)));
        menu.shell().append(&item)?;
    }
    menu.shell()
        .append(&hextk::menu::SeparatorMenuItem::new()?.menu_item())?;
    let open = |message, arguments: &'static [&'static str]| -> Result<()> {
        let item = menu_row(None, text(language, message), None)?;
        let display = layouts.display.clone();
        on_activate(&item, Box::new(move || launch(&display, arguments)));
        Ok(menu.shell().append(&item)?)
    };
    open(Message::MenuKeyboard, &["--keyway", "--keyboard"])?;
    let languages = Menu::new(&app.menus)?;
    for (known, name) in Language::ALL {
        let item = menu_choice(&theme, None, name, known == language)?;
        on_activate(
            &item,
            Box::new(move || {
                let mut config = KeywayConfig::load();
                config.interface_language = Some(known.tag().into());
                Ok(config.save()?)
            }),
        );
        languages.shell().append(&item)?;
    }
    languages.widget().show_all()?;
    let item = MenuItem::new_with_label(text(language, Message::MenuLanguage))?;
    item.set_submenu(Some(&languages))?;
    menu.shell().append(&item)?;
    open(Message::MenuSettings, &["--keyway"])?;
    menu.widget().show_all()?;
    menu.popup_at_widget(
        button.widget(),
        GdkGravity::NorthEast,
        GdkGravity::SouthEast,
    )?;
    app.plugin_menus.borrow_mut().push(menu);
    Ok(())
}

/// A menu row with an optional picture before its text and an optional mark at the far edge.
fn menu_row(flag: Option<Image>, label: &str, mark: Option<Image>) -> Result<MenuItem> {
    let row = WidgetBox::new(BoxOrientation::Horizontal, 8);
    if let Some(flag) = flag {
        flag.widget().set_size_request(24, 18);
        row.pack_start(OwnedWidget::new(flag), false, false, 0)?;
    }
    let caption = Label::new(label);
    caption.set_xalign(0.);
    row.pack_start(OwnedWidget::new(caption), true, true, 0)?;
    if let Some(mark) = mark {
        mark.widget().set_margins(WidgetMargins {
            left: 12,
            ..Default::default()
        });
        row.pack_start(OwnedWidget::new(mark), false, false, 0)?;
    }
    let item = MenuItem::new()?;
    item.button().set_child(Some(&OwnedWidget::new(row)))?;
    item.widget().get_accessible()?.set_name(Some(label));
    Ok(item)
}

/// A row of a group in which one is chosen, marked as a radio button is.
fn menu_choice(
    theme: &IconTheme,
    flag: Option<Image>,
    label: &str,
    chosen: bool,
) -> Result<MenuItem> {
    let icon = if chosen {
        "radio-checked-symbolic"
    } else {
        "radio-symbolic"
    };
    let mark = Image::new_from_icon_name(Some(icon), IconSize::MENU, Rc::new(theme.clone()))?;
    menu_row(flag, label, Some(mark))
}

use std::{sync::Arc, time::Duration};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
#[cfg(feature = "native-wayland")]
#[path = "keyway_wayland.rs"]
mod wayland;
pub fn command(options: &[String]) -> Result<()> {
    let is_wayland = std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland")
        || (std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_some());
    #[cfg(feature = "native-wayland")]
    if is_wayland
        && options
            .iter()
            .any(|s| matches!(s.as_str(), "--bar" | "--keyboard"))
    {
        return wayland::run(options);
    }
    let (display, layouts) = if is_wayland {
        (String::new(), Rc::new(Layouts::open_sway()?))
    } else {
        let display = std::env::var("DISPLAY")?;
        let layouts = Rc::new(Layouts::open(&display)?);
        if std::env::var_os("HEXTK_GPU").is_none()
            && !layouts.conn()?.query_extension(b"DRI3")?.reply()?.present
        {
            hextk::gpu::set_gpu_preference(hextk::gpu::GpuPreference::Cpu);
        }
        (display, layouts)
    };
    let manager = GdkNativeDisplayManager::new();
    let runtime = ApplicationRuntime::with_display_manager(&manager);
    let mut args = std::env::args().take(1).collect();
    let initialization = GtkInitialization::new(&runtime);
    if !runtime
        .context()
        .wait_future(initialization.init_check(&mut args), Duration::from_secs(8))?
    {
        return Err("Hexface display unavailable".into());
    }
    hex_toolkit::display_end::follow_default(&runtime);
    if let Some(d) = runtime.display_manager().get_default_display() {
        crate::session_host::window_kit::bind_screen_theme(
            &initialization.style_environment(),
            &d.get_default_screen().identity(),
            None,
        );
    }
    if options.iter().any(|s| s == "--keyboard") {
        return virtual_keyboard::run(&runtime, layouts);
    }
    settings::run(
        &runtime,
        &initialization.style_environment(),
        display,
        layouts,
    )
}
