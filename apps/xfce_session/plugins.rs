//! Module: hexface.apps.plugins
//! Purpose: Present ordered plugin instances and edit their shared native registry.
//! Created: 2026-12-06
//! Architecture: The panel owns isolated providers; only acknowledged generations supply views.
//! Catalog, persistence and settings types live in the application library, over the installed SDK.

use super::*;
use crate::settings_choosers as pick;
const EVENT_ACK_TIMEOUT: Duration = Duration::from_millis(800);
use hex_toolkit::desktop_bus::BusValue;
use hex_toolkit::native_plugins::{NativePluginHost, PluginConfiguration};
use hex_toolkit::panel_clock::ClockMode;
use hex_toolkit::panel_plugins::{
    PLUGIN_CATALOG, PanelPluginRegistry, PluginAvailability, PluginInstance, PluginSettings,
    SeparatorStyle, descriptor,
};
use hex_toolkit::{CheckButton, ComboBoxText, Entry, SpinButton};

fn clock_modes(current: ClockMode) -> Result<ComboBoxText> {
    let mode = ComboBoxText::new()?;
    mode.widget().set_name(Some("plugin-clock-mode"))?;
    mode.widget().get_accessible()?.set_name(Some("Clock mode"));
    for value in ClockMode::ALL {
        let label = match value {
            ClockMode::Analog => "Analog",
            ClockMode::Binary => "Binary",
            ClockMode::Digital => "Digital",
            ClockMode::Fuzzy => "Fuzzy",
            ClockMode::Lcd => "LCD",
        };
        mode.append(Some(value.key()), label)?;
    }
    if !mode.set_active_id(Some(current.key()))? {
        return Err("Clock mode unavailable".into());
    }
    Ok(mode)
}
use serde_json::{Value, json};

const CALENDAR_EDGE: i64 = 300;
const ESCAPE_KEY: u32 = 0xff1b;
struct CalendarBinding {
    id: u64,
    window: hex_toolkit::window::WeakWindow,
    calendar: hex_toolkit::Calendar,
    label: Label,
    date: hex_toolkit::local_time::CivilDate,
    zone: String,
}
pub(super) struct ClockHost {
    observer: hex_toolkit::panel_clock::ClockObserver,
    sleep: Option<hex_toolkit::panel_clock::SleepMonitor>,
    resume_generation: u64,
    started: std::time::Instant,
    wall: i64,
    change: hex_toolkit::panel_clock::ClockChange,
    changes: u64,
    calendars: Vec<CalendarBinding>,
}
impl Default for ClockHost {
    fn default() -> Self {
        Self {
            observer: Default::default(),
            sleep: None,
            resume_generation: 0,
            started: std::time::Instant::now(),
            wall: 0,
            change: hex_toolkit::panel_clock::ClockChange::Tick,
            changes: 0,
            calendars: Vec::new(),
        }
    }
}
impl ClockHost {
    pub(super) fn new(enabled: bool) -> Self {
        Self {
            sleep: if enabled {
                hex_toolkit::panel_clock::SleepMonitor::connect(None).ok()
            } else {
                None
            },
            ..Default::default()
        }
    }
    pub(super) fn status(&self) -> Value {
        json!({"wall":self.wall,"change":format!("{:?}",self.change),"discontinuities":self.changes,"resume_generation":self.resume_generation,"resume_monitor_available":self.sleep.as_ref().is_some_and(|s|s.available()),"calendars":self.calendars.len()})
    }
}

struct Running {
    kind: String,
    host: NativePluginHost,
    configuration: PluginConfiguration,
    settings: PluginSettings,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct PluginView {
    pub id: u64,
    pub kind: String,
    pub settings: PluginSettings,
    pub label: Option<String>,
    pub error: Option<String>,
}

#[derive(Default)]
pub(super) struct Extensions {
    pub(super) registry: PanelPluginRegistry,
    running: BTreeMap<u64, Running>,
    diagnostics: Vec<String>,
}

impl Extensions {
    pub(super) fn load(config: &std::path::Path) -> Result<Self> {
        Ok(Self {
            registry: PanelPluginRegistry::load(&PanelPluginRegistry::path_for(config))?,
            ..Self::default()
        })
    }

    pub(super) fn refresh(
        &mut self,
        app: &App,
        bindings: &[(String, GdkMonitorSnapshot)],
    ) -> Result<()> {
        self.diagnostics.clear();
        match PanelPluginRegistry::load(&PanelPluginRegistry::path_for(&app.config)) {
            Ok(registry) => self.registry = registry,
            Err(error) => self
                .diagnostics
                .push(format!("Plugin preferences could not be reloaded: {error}")),
        }
        let mut next = self.registry.clone();
        match next.bind_outputs(
            &bindings
                .iter()
                .map(|(key, _)| key.clone())
                .collect::<Vec<_>>(),
        ) {
            Ok(true) => {
                next.save(&PanelPluginRegistry::path_for(&app.config))?;
                self.registry = next;
            }
            Ok(false) => (),
            Err(error) => self.diagnostics.push(error.to_string()),
        }
        self.diagnostics
            .extend(self.registry.diagnostics.iter().cloned());
        let mut desired = BTreeMap::new();
        for item in &self.registry.instances {
            let Some((_, monitor)) = bindings.iter().find(|(key, _)| key == &item.output) else {
                continue;
            };
            if let Err(error) = item.settings.validate() {
                self.diagnostics
                    .push(format!("{}-{} disabled: {error}", item.kind, item.id));
                continue;
            }
            desired.insert(
                item.id,
                (
                    item,
                    PluginConfiguration {
                        output: item.output.clone(),
                        height: app.panel_height_for(&item.output) as u32,
                        mode: app.panel_layout_for(&item.output).mode.key().into(),
                        rows: app.panel_layout_for(&item.output).rows,
                        scale_numerator: monitor.scale.numerator(),
                        scale_denominator: monitor.scale.denominator(),
                    },
                ),
            );
        }
        self.running.retain(|id, worker| {
            desired
                .get(id)
                .is_some_and(|(item, _)| item.kind == worker.kind)
        });
        for (id, (item, configuration)) in desired {
            if let Some(running) = self.running.get_mut(&id) {
                if running.configuration != configuration {
                    running.host.configure(configuration.clone())?;
                    running.configuration = configuration;
                }
                if running.settings != item.settings {
                    running.host.configure_settings(item.settings.clone())?;
                    running.settings = item.settings.clone();
                }
            } else {
                let host = NativePluginHost::spawn_with_settings(
                    &std::env::current_exe()?,
                    &item.kind,
                    configuration.clone(),
                    item.settings.clone(),
                )?;
                self.running.insert(
                    id,
                    Running {
                        kind: item.kind.clone(),
                        host,
                        configuration,
                        settings: item.settings.clone(),
                    },
                );
            }
        }
        for (id, running) in &self.running {
            if let Some(error) = running.host.snapshot().error {
                self.diagnostics.push(format!("Plugin {id}: {error}"));
            }
        }
        Ok(())
    }

    pub(super) fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    pub(super) fn views(&self, output: &str) -> Vec<PluginView> {
        self.registry
            .instances
            .iter()
            .filter(|item| item.output == output)
            .map(|item| {
                let state = self.running.get(&item.id).map(|item| item.host.snapshot());
                let acknowledged = state
                    .as_ref()
                    .filter(|state| state.settings.as_ref() == Some(&item.settings));
                PluginView {
                    id: item.id,
                    kind: item.kind.clone(),
                    settings: item.settings.clone(),
                    label: acknowledged.and_then(|state| state.label.clone()),
                    error: state.and_then(|state| state.error).or_else(|| {
                        item.settings
                            .validate()
                            .err()
                            .map(|error| error.to_string())
                    }),
                }
            })
            .collect()
    }

    pub(super) fn status(&self) -> Value {
        Value::Array(self.registry.instances.iter().map(|item| {
            let state=self.running.get(&item.id).map(|item|item.host.snapshot()).unwrap_or_default();
            json!({"id":format!("{}-{}",item.kind,item.id),"instance_id":item.id,"kind":item.kind,"output":item.output,"generation":state.generation,"retired_generation":state.retired_generation,"sequence":state.sequence,
                "pid":state.pid,"label":state.label,"last_event":state.last_event,"failed":state.failed,"error":state.error,"settings":item.settings.value(),"acknowledged":state.settings.as_ref()==Some(&item.settings)})
        }).collect())
    }
}

impl App {
    fn edit_plugins(
        &self,
        operation: impl FnOnce(&mut PanelPluginRegistry) -> std::io::Result<()>,
    ) -> Result<()> {
        let path = PanelPluginRegistry::path_for(&self.config);
        let mut registry = PanelPluginRegistry::load(&path)?;
        operation(&mut registry)?;
        registry.save(&path)?;
        self.extensions.borrow_mut().registry = registry;
        Ok(())
    }

    pub(super) fn add_native_plugin(&self, kind: &str, arguments: &[String]) -> Result<()> {
        if descriptor(kind).is_none_or(|item| item.availability == PluginAvailability::Unavailable)
        {
            return Err(hex_toolkit::desktop_panel::PanelError::unsupported(
                "unavailable native extension",
            )
            .into());
        }
        if descriptor(kind).is_some_and(|item| item.availability == PluginAvailability::Provided) {
            return Err(hex_toolkit::desktop_panel::PanelError::unsupported(
                "this native component is already provided once per panel",
            )
            .into());
        }
        if !arguments.is_empty() {
            return Err(hex_toolkit::desktop_panel::PanelError::invalid(
                "native extension takes no creation arguments",
            )
            .into());
        }
        let output = self
            .panel_items
            .borrow()
            .selected_panel
            .clone()
            .ok_or("no selected panel")?;
        if !self.surfaces.borrow().contains_key(&output) {
            return Err(hex_toolkit::desktop_panel::PanelError::invalid(
                "selected panel is disconnected",
            )
            .into());
        }
        self.ensure_panel_layout_unlocked(&output)?;
        self.edit_plugins(|registry| registry.add(&output, kind).map(|_| ()))
    }

    pub(super) fn native_plugin_event(
        self: &Rc<Self>,
        plugin: &str,
        name: &str,
        value: &BusValue,
    ) -> Result<bool> {
        let records = self.extensions.borrow().registry.instances.clone();
        hex_toolkit::native_plugins::encode_event_value(value)
            .map_err(|e| hex_toolkit::desktop_panel::PanelError::invalid(e.to_string()))?;
        if name == "popup" && matches!(value, BusValue::Bool(false)) {
            if let Some(item) = records.iter().find(|i| {
                (plugin == i.kind || plugin == format!("{}-{}", i.kind, i.id))
                    && matches!(i.settings, PluginSettings::Notifications)
            }) {
                return self.popup_indicator(item.id);
            }
            if let Some(item) = records.iter().find(|i| {
                (plugin == i.kind || plugin == format!("{}-{}", i.kind, i.id))
                    && matches!(
                        i.settings,
                        PluginSettings::Directory(_) | PluginSettings::Windows(_)
                    )
            }) {
                let anchor = self
                    .surfaces
                    .borrow()
                    .values()
                    .find_map(|s| s.menu_anchor(item.id));
                if let Some(anchor) = anchor {
                    self.popup_auxiliary(item.id, &anchor)?;
                    return Ok(true);
                }
                return Ok(false);
            }
        }
        if matches!(name, "configure" | "popup-calendar") {
            if !matches!(value, BusValue::Bool(false)) {
                return Ok(false);
            }
            let item = records.iter().find(|item| {
                (plugin == item.kind || plugin == format!("{}-{}", item.kind, item.id))
                    && self.extensions.borrow().running.contains_key(&item.id)
            });
            let Some(item) = item else {
                return Ok(false);
            };
            if name == "configure" {
                self.plugin_preferences(item.id)?;
                return Ok(true);
            }
            if item.kind == "clock" {
                self.plugin_calendar(item.id)?;
                return Ok(true);
            }
            return Ok(false);
        }
        let extensions = self.extensions.borrow();
        let ids: Vec<_> = extensions
            .registry
            .instances
            .iter()
            .filter(|item| plugin == item.kind || plugin == format!("{}-{}", item.kind, item.id))
            .map(|item| item.id)
            .collect();
        let replies: Vec<_> = ids
            .into_iter()
            .filter_map(|id| {
                extensions
                    .running
                    .get(&id)?
                    .host
                    .submit_event_value(name, value)
                    .ok()
                    .flatten()
            })
            .collect();
        drop(extensions);
        let deadline = std::time::Instant::now() + EVENT_ACK_TIMEOUT;
        let mut handled = false;
        for reply in replies {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            handled |= matches!(reply.recv_timeout(remaining), Ok(Ok(true)));
        }
        Ok(handled)
    }

    pub(super) fn native_plugin_items(
        self: &Rc<Self>,
        root: &WidgetBox,
        output: &str,
    ) -> Result<()> {
        let section = column();
        self.render_plugin_items(&section, output)?;
        add(root, OwnedWidget::new(section.clone()), false)?;
        let weak = Rc::downgrade(self);
        let output = output.to_owned();
        let mut previous = (
            self.extensions.borrow().registry.clone(),
            self.extensions.borrow().diagnostics.clone(),
        );
        self.session_application
            .main_loop()
            .timeout_add(UPDATE_MS, move || {
                let Some(app) = weak.upgrade() else {
                    return false;
                };
                if section.widget().is_destroyed() {
                    return false;
                }
                let current = (
                    app.extensions.borrow().registry.clone(),
                    app.extensions.borrow().diagnostics.clone(),
                );
                if current != previous {
                    let result = (|| -> Result<()> {
                        for child in OwnedWidget::new(section.clone()).children()? {
                            child.widget_state().destroy();
                        }
                        app.render_plugin_items(&section, &output)
                    })();
                    app.report(result);
                    previous = current;
                }
                true
            })?;
        Ok(())
    }

    fn render_plugin_items(self: &Rc<Self>, root: &WidgetBox, output: &str) -> Result<()> {
        let registry = self.extensions.borrow().registry.clone();
        let diagnostics = self.extensions.borrow().diagnostics.clone();
        for diagnostic in &diagnostics {
            let label = Label::new(diagnostic);
            label.set_line_wrap(true)?;
            add(root, OwnedWidget::new(label), false)?;
        }
        add(
            root,
            OwnedWidget::new(Label::new("Native plugins (in display order):")),
            false,
        )?;
        for item in registry
            .instances
            .iter()
            .filter(|item| item.output == output)
        {
            let row = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
            let title = descriptor(&item.kind).map_or(item.kind.as_str(), |item| item.name);
            let text = Label::new(format!("{title} · {}", item.id));
            text.widget()
                .set_tooltip_text(Some(&format!("{}-{}", item.kind, item.id)))?;
            add(&row, OwnedWidget::new(text), true)?;
            for (caption, direction) in [("←", -1), ("→", 1), ("Remove", 0)] {
                let button = Button::new(caption);
                let weak = Rc::downgrade(self);
                let id = item.id;
                button.widget().set_name(Some(&format!(
                    "plugin-{id}-{}",
                    if direction < 0 {
                        "previous"
                    } else if direction > 0 {
                        "next"
                    } else {
                        "remove"
                    }
                )))?;
                button.connect_clicked(move |_| {
                    if let Some(app) = weak.upgrade() {
                        app.report(app.edit_plugins(|registry| {
                            let output = &registry
                                .instances
                                .iter()
                                .find(|item| item.id == id)
                                .ok_or_else(|| std::io::Error::other("Plugin disappeared."))?
                                .output;
                            app.ensure_panel_layout_unlocked(output)
                                .map_err(|error| std::io::Error::other(error.to_string()))?;
                            if direction == 0 {
                                registry.remove(id)
                            } else {
                                registry.move_by(id, direction)
                            }
                        }));
                    }
                })?;
                add(&row, OwnedWidget::new(button), false)?;
            }
            if !matches!(item.settings, PluginSettings::Unavailable(_)) {
                let configure = Button::new("Configure");
                let weak = Rc::downgrade(self);
                let id = item.id;
                configure
                    .widget()
                    .set_name(Some(&format!("plugin-{id}-configure")))?;
                configure.connect_clicked(move |_| {
                    if let Some(app) = weak.upgrade() {
                        app.report(app.plugin_preferences(id));
                    }
                })?;
                add(&row, OwnedWidget::new(configure), false)?;
            }
            add(root, OwnedWidget::new(row), false)?;
        }
        add(
            root,
            OwnedWidget::new(Label::new("Add native plugins:")),
            false,
        )?;
        for descriptor in PLUGIN_CATALOG {
            let button = Button::new(descriptor.name);
            button
                .widget()
                .set_tooltip_text(Some(descriptor.description))?;
            button
                .widget()
                .set_sensitive(descriptor.availability == PluginAvailability::Managed)?;
            button
                .widget()
                .set_name(Some(&format!("plugin-add-{}", descriptor.kind)))?;
            let weak = Rc::downgrade(self);
            let output = output.to_owned();
            let kind = descriptor.kind;
            button.connect_clicked(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.panel_items.borrow_mut().selected_panel = Some(output.clone());
                    app.report(app.add_native_plugin(kind, &[]));
                }
            })?;
            add(root, OwnedWidget::new(button), false)?;
        }
        Ok(())
    }

    pub(super) fn plugin_preferences(self: &Rc<Self>, id: u64) -> Result<()> {
        let item = self
            .extensions
            .borrow()
            .registry
            .instances
            .iter()
            .find(|item| item.id == id)
            .cloned()
            .ok_or("plugin instance disappeared")?;
        if item.settings == PluginSettings::Notifications {
            return self.indicator_preferences(id);
        }
        let root = column();
        let status = Label::new("Changes apply to this plugin instance only.");
        status.set_line_wrap(true)?;
        let window = self.dialog(
            &format!(
                "{} Settings — {DESKTOP_SESSION_NAME}",
                descriptor(&item.kind).map_or(item.kind.as_str(), |item| item.name)
            ),
            &root,
        )?;
        let baseline = Rc::new(RefCell::new(item.clone()));
        match &item.settings {
            PluginSettings::Clock(settings) => {
                let format = Entry::new(&settings.format)?;
                format.widget().set_name(Some("plugin-clock-format"))?;
                let zone = Entry::new(&settings.timezone)?;
                zone.widget().set_name(Some("plugin-clock-timezone"))?;
                add(
                    &root,
                    OwnedWidget::new(Label::new("Format (e.g. %H:%M:%S or %F %I:%M %p)")),
                    false,
                )?;
                add(&root, OwnedWidget::new(format.clone()), false)?;
                add(
                    &root,
                    OwnedWidget::new(Label::new("Timezone: local, UTC or an installed IANA name")),
                    false,
                )?;
                add(&root, OwnedWidget::new(zone.clone()), false)?;
                let mode = clock_modes(settings.mode)?;
                let seconds = CheckButton::new("Show seconds");
                seconds.set_active(settings.show_seconds)?;
                let military = CheckButton::new("Use 24-hour graphical clocks");
                military.set_active(settings.military)?;
                let fuzzy = SpinButton::with_range(0.0, 2.0, 1.0)?;
                fuzzy.set_value(f64::from(settings.fuzziness))?;
                let advanced = vec![
                    OwnedWidget::new(Label::new("Clock mode")),
                    OwnedWidget::new(mode.clone()),
                    OwnedWidget::new(seconds.clone()),
                    OwnedWidget::new(military.clone()),
                    OwnedWidget::new(Label::new(
                        "Fuzzy precision: 0 five minutes, 1 quarter hour, 2 day period",
                    )),
                    OwnedWidget::new(fuzzy.clone()),
                ];
                add(&root, OwnedWidget::new(status.clone()), false)?;
                let save = Button::new("Apply");
                save.widget().set_name(Some("plugin-clock-apply"))?;
                let weak = Rc::downgrade(self);
                let original = baseline.clone();
                save.connect_clicked(move |_| {
                    if let Some(app) = weak.upgrade() {
                        let result = (|| -> Result<()> {
                            let settings =
                                PluginSettings::Clock(hex_toolkit::panel_plugins::ClockSettings {
                                    format: format.get_text()?,
                                    timezone: zone.get_text()?,
                                    mode: ClockMode::parse(
                                        &mode.get_active_id().ok_or("Choose a clock mode")?,
                                    )?,
                                    show_seconds: seconds.is_active(),
                                    military: military.is_active(),
                                    fuzziness: fuzzy.value_as_int()? as u32,
                                });
                            app.save_plugin_settings(&mut original.borrow_mut(), settings)?;
                            status.set_text("Clock settings applied.")?;
                            Ok(())
                        })();
                        if let Err(error) = result {
                            let _ = status.set_text(error.to_string());
                        }
                    }
                })?;
                add(&root, OwnedWidget::new(save), false)?;
                for widget in advanced {
                    add(&root, widget, false)?;
                }
            }
            PluginSettings::Directory(settings) => {
                let base = Entry::new(&settings.base.to_string_lossy())?;
                base.widget().set_name(Some("directorymenu-base"))?;
                let pattern = Entry::new(&settings.pattern)?;
                pattern.widget().set_name(Some("directorymenu-pattern"))?;
                let hidden = CheckButton::new("Show hidden files");
                hidden.set_active(settings.hidden)?;
                add(&root, OwnedWidget::new(Label::new("Base directory")), false)?;
                add(&root, OwnedWidget::new(base.clone()), false)?;
                let picker = pick::path_button(
                    &self.runtime,
                    &base,
                    "directorymenu-picker",
                    "Choose menu directory",
                    crate::file_chooser::FileChooserAction::SelectFolder,
                )?;
                add(&root, OwnedWidget::new(picker), false)?;
                add(
                    &root,
                    OwnedWidget::new(Label::new(
                        "File patterns separated by ; (empty shows directories)",
                    )),
                    false,
                )?;
                add(&root, OwnedWidget::new(pattern.clone()), false)?;
                add(&root, OwnedWidget::new(hidden.clone()), false)?;
                add(&root, OwnedWidget::new(status.clone()), false)?;
                let apply = Button::new("Apply");
                apply.widget().set_name(Some("directorymenu-apply"))?;
                let weak = Rc::downgrade(self);
                let original = baseline.clone();
                let status = status.clone();
                apply.connect_clicked(move |_| {
                    if let Some(app) = weak.upgrade() {
                        let result = (|| -> Result<()> {
                            app.save_plugin_settings(
                                &mut original.borrow_mut(),
                                PluginSettings::Directory(
                                    hex_toolkit::panel_menus::DirectorySettings {
                                        base: pick::directory(&base)?,
                                        pattern: pattern.get_text()?,
                                        hidden: hidden.is_active(),
                                    },
                                ),
                            )?;
                            status.set_text("Directory menu settings applied")?;
                            Ok(())
                        })();
                        if let Err(e) = result {
                            let _ = status.set_text(e.to_string());
                        }
                    }
                })?;
                add(&root, OwnedWidget::new(apply), false)?;
            }
            PluginSettings::Windows(settings) => {
                let all = CheckButton::new("Show all workspaces");
                all.set_active(settings.all_workspaces)?;
                let names = CheckButton::new("Show workspace names");
                names.set_active(settings.workspace_names)?;
                let urgent = CheckButton::new("Include urgent windows on other workspaces");
                urgent.set_active(settings.urgent)?;
                for c in [&all, &names, &urgent] {
                    add(&root, OwnedWidget::new(c.clone()), false)?;
                }
                add(&root, OwnedWidget::new(status.clone()), false)?;
                let apply = Button::new("Apply");
                let weak = Rc::downgrade(self);
                let original = baseline.clone();
                let status = status.clone();
                apply.connect_clicked(move |_| {
                    if let Some(app) = weak.upgrade() {
                        let result = (|| -> Result<()> {
                            app.save_plugin_settings(
                                &mut original.borrow_mut(),
                                PluginSettings::Windows(
                                    hex_toolkit::panel_menus::WindowMenuSettings {
                                        all_workspaces: all.is_active(),
                                        workspace_names: names.is_active(),
                                        urgent: urgent.is_active(),
                                    },
                                ),
                            )?;
                            status.set_text("Window menu settings applied")?;
                            Ok(())
                        })();
                        if let Err(e) = result {
                            let _ = status.set_text(e.to_string());
                        }
                    }
                })?;
                add(&root, OwnedWidget::new(apply), false)?;
            }
            PluginSettings::Tray(settings) => {
                let legacy = CheckButton::new("Enable X11 XEmbed tray");
                legacy.set_active(settings.legacy)?;
                let notifier = CheckButton::new("Enable StatusNotifier items");
                notifier.set_active(settings.notifier)?;
                let size = SpinButton::with_range(0.0, 128.0, 1.0)?;
                size.set_value(f64::from(settings.icon_size))?;
                for c in [&legacy, &notifier] {
                    add(&root, OwnedWidget::new(c.clone()), false)?;
                }
                add(
                    &root,
                    OwnedWidget::new(Label::new("Icon size (0 follows the panel)")),
                    false,
                )?;
                add(&root, OwnedWidget::new(size.clone()), false)?;
                add(&root, OwnedWidget::new(status.clone()), false)?;
                let save = Button::new("Apply");
                let weak = Rc::downgrade(self);
                let original = baseline.clone();
                let status = status.clone();
                save.connect_clicked(move |_| {
                    if let Some(app) = weak.upgrade() {
                        let result = (|| -> Result<()> {
                            app.save_plugin_settings(
                                &mut original.borrow_mut(),
                                PluginSettings::Tray(hex_toolkit::panel_plugins::TraySettings {
                                    legacy: legacy.is_active(),
                                    notifier: notifier.is_active(),
                                    icon_size: size.value_as_int()? as u32,
                                }),
                            )?;
                            status.set_text("Tray settings applied")?;
                            Ok(())
                        })();
                        if let Err(error) = result {
                            let _ = status.set_text(error.to_string());
                        }
                    }
                })?;
                add(&root, OwnedWidget::new(save), false)?;
            }
            PluginSettings::Separator(settings) => {
                let expand = CheckButton::new("Expand to use available panel space");
                expand.set_active(settings.expand)?;
                add(&root, OwnedWidget::new(expand.clone()), false)?;
                let size = SpinButton::with_range(
                    1.0,
                    f64::from(hex_toolkit::panel_plugins::MAX_SPACER_SIZE),
                    1.0,
                )?;
                size.set_value(f64::from(settings.size))?;
                add(
                    &root,
                    OwnedWidget::new(Label::new("Minimum logical width")),
                    false,
                )?;
                add(&root, OwnedWidget::new(size.clone()), false)?;
                add(&root, OwnedWidget::new(status.clone()), false)?;
                let styles = crate::settings_controls::separator(settings.style)?;
                add(
                    &root,
                    OwnedWidget::new(Label::new("Separator style")),
                    false,
                )?;
                for (_, button) in &styles {
                    add(&root, OwnedWidget::new(button.clone()), false)?;
                }
                let button = Button::new("Apply");
                button.widget().set_name(Some("separator-apply"))?;
                let weak = Rc::downgrade(self);
                let original = baseline.clone();
                let expand = expand.clone();
                let size = size.clone();
                let status = status.clone();
                button.connect_clicked(move |_| {
                    if let Some(app) = weak.upgrade() {
                        let result = (|| -> Result<()> {
                            let style = styles
                                .iter()
                                .find(|(_, button)| button.is_active())
                                .map(|(style, _)| *style)
                                .ok_or("Choose a separator style")?;
                            app.save_plugin_settings(
                                &mut original.borrow_mut(),
                                PluginSettings::Separator(
                                    hex_toolkit::panel_plugins::SeparatorSettings {
                                        style,
                                        expand: expand.is_active(),
                                        size: u32::try_from(size.value_as_int()?)?,
                                    },
                                ),
                            )?;
                            status.set_text("Separator settings applied.")?;
                            Ok(())
                        })();
                        if let Err(error) = result {
                            let _ = status.set_text(error.to_string());
                        }
                    }
                })?;
                add(&root, OwnedWidget::new(button), false)?;
            }
            PluginSettings::Notifications | PluginSettings::Unavailable(_) => {
                return Err("this plugin is unavailable".into());
            }
        }
        window.widget().show_all()?;
        Ok(())
    }

    fn save_plugin_settings(
        &self,
        original: &mut PluginInstance,
        settings: PluginSettings,
    ) -> Result<()> {
        self.edit_plugins(|registry| {
            let current = registry
                .instances
                .iter()
                .find(|item| item.id == original.id)
                .ok_or_else(|| std::io::Error::other("plugin instance disappeared"))?;
            if current != &*original {
                return Err(std::io::Error::other(
                    "plugin settings changed; reopen this dialog",
                ));
            }
            registry.configure(original.id, settings.clone())
        })?;
        original.settings = settings;
        Ok(())
    }

    pub(super) fn paint_clock(
        &self,
        button: &Button,
        clock: &hex_toolkit::panel_plugins::ClockSettings,
    ) -> Result<()> {
        let now = hex_toolkit::local_time::unix_now();
        if clock.mode.graphical() {
            let edge = self
                .panel_height()
                .saturating_sub(i32::from(SPACING) * 2)
                .clamp(8, 128) as u32;
            let surface = hex_toolkit::panel_clock::face(
                clock.mode,
                clock.time_at(now)?,
                edge,
                clock.show_seconds,
            )?;
            let existing = button
                .get_child()
                .and_then(|c| c.downcast_ref::<hex_toolkit::Image>().cloned());
            let image = existing.clone().unwrap_or_else(hex_toolkit::Image::new);
            image.set_from_surface(surface, hex_toolkit::color::RgbProfile::Srgb)?;
            image.widget().show()?;
            if existing.is_none() {
                button.set_child(Some(&OwnedWidget::new(image)))?;
            }
        } else {
            if button
                .get_child()
                .is_some_and(|c| c.downcast_ref::<hex_toolkit::Image>().is_some())
            {
                button.set_child(None)?;
            }
            button.set_label(&clock.label_at(
                now,
                &hex_toolkit::local_time::LocaleTime::from_environment(),
            )?)?;
        }
        button.widget().show_all()?;
        button.widget().set_tooltip_text(Some(&format!(
            "{} · {}",
            clock.timezone,
            clock.format_at(now)?
        )))?;
        Ok(())
    }

    pub(super) fn refresh_clock_calendars(&self) -> Result<()> {
        let now = hex_toolkit::local_time::unix_now();
        let mut calendars = {
            let mut host = self.clock.borrow_mut();
            let elapsed = host.started.elapsed();
            let generation = host.sleep.as_ref().map(|s| s.generation()).unwrap_or(0);
            host.change = if generation != host.resume_generation {
                host.resume_generation = generation;
                host.observer.resumed(now, elapsed)
            } else {
                host.observer.observe(now, elapsed)
            };
            host.wall = now;
            if host.change != hex_toolkit::panel_clock::ClockChange::Tick {
                host.changes += 1;
            }
            std::mem::take(&mut host.calendars)
        };
        calendars.retain_mut(|binding| {
            let Some(window) = binding.window.upgrade().filter(|w| !closed_window(w)) else {
                return false;
            };
            let settings = self
                .extensions
                .borrow()
                .registry
                .instances
                .iter()
                .find(|i| i.id == binding.id)
                .and_then(|i| {
                    if let PluginSettings::Clock(s) = &i.settings {
                        Some(s.clone())
                    } else {
                        None
                    }
                });
            let Some(settings) = settings else {
                window.widget().destroy();
                return false;
            };
            let result = (|| -> Result<()> {
                let date = settings.date_at(now)?;
                if date != binding.date || settings.timezone != binding.zone {
                    let viewed = binding.calendar.date();
                    let following = viewed.year as i64 == binding.date.year
                        && viewed.month + 1 == binding.date.month;
                    if following || settings.timezone != binding.zone {
                        binding
                            .calendar
                            .select_month(date.month - 1, u32::try_from(date.year)?)?;
                        binding.calendar.select_day(date.day)?;
                    }
                    binding.calendar.clear_marks()?;
                    let viewed = binding.calendar.date();
                    if viewed.year as i64 == date.year && viewed.month + 1 == date.month {
                        binding.calendar.mark_day(date.day)?;
                    }
                    binding.date = date;
                    binding.zone = settings.timezone.clone();
                }
                binding.label.set_text(format!(
                    "{} · {}",
                    settings.timezone,
                    settings.format_at(now)?
                ))?;
                Ok(())
            })();
            if let Err(error) = result {
                eprintln!("Clock calendar: {error}");
            }
            true
        });
        self.clock.borrow_mut().calendars = calendars;
        Ok(())
    }

    pub(super) fn close_calendars(&self, keep: impl Fn(u64) -> bool) {
        let calendars = std::mem::take(&mut self.clock.borrow_mut().calendars);
        let (kept, closed): (Vec<_>, Vec<_>) = calendars.into_iter().partition(|c| keep(c.id));
        self.clock.borrow_mut().calendars.extend(kept);
        for window in closed.iter().filter_map(|c| c.window.upgrade()) {
            if !closed_window(&window) {
                window.widget().destroy();
            }
        }
    }

    pub(super) fn plugin_calendar(self: &Rc<Self>, id: u64) -> Result<()> {
        let existing = {
            let mut host = self.clock.borrow_mut();
            let at = host.calendars.iter().position(|c| c.id == id);
            at.map(|at| host.calendars.remove(at))
        };
        if let Some(existing) = existing {
            if let Some(window) = existing.window.upgrade().filter(|w| !closed_window(w)) {
                window.widget().destroy();
                return Ok(());
            }
        }
        let item = self
            .extensions
            .borrow()
            .registry
            .instances
            .iter()
            .find(|i| i.id == id)
            .cloned()
            .ok_or("Clock instance disappeared")?;
        let PluginSettings::Clock(settings) = item.settings else {
            return Err("This plugin has no calendar".into());
        };
        let now = hex_toolkit::local_time::unix_now();
        let date = settings.date_at(now)?;
        let root = column();
        let calendar = hex_toolkit::Calendar::new()?;
        calendar.widget().set_name(Some("clock-calendar"))?;
        calendar.set_display_options(hex_toolkit::calendar::CalendarDisplayOptions::from_bits(
            hex_toolkit::calendar::CalendarDisplayOptions::default().bits()
                | hex_toolkit::calendar::CalendarDisplayOptions::SHOW_WEEK_NUMBERS.bits(),
        )?)?;
        calendar.select_month(date.month - 1, u32::try_from(date.year)?)?;
        calendar.select_day(date.day)?;
        calendar.mark_day(date.day)?;
        let label = Label::new(format!(
            "{} · {}",
            settings.timezone,
            settings.format_at(now)?
        ));
        label.widget().set_name(Some("clock-calendar-time"))?;
        add(&root, OwnedWidget::new(label.clone()), false)?;
        add(&root, OwnedWidget::new(calendar.clone()), true)?;
        let anchor = self
            .surfaces
            .borrow()
            .values()
            .find_map(|s| s.clock_anchor(id));
        let window = Window::with_environment(&self.runtime.window_environment())?;
        window.set_title(Some(&format!("Calendar — {DESKTOP_SESSION_NAME}")))?;
        window.request_decorated(false)?;
        window.set_default_size(CALENDAR_EDGE as i32, CALENDAR_EDGE as i32)?;
        window.set_child(Some(&OwnedWidget::new(root.clone())))?;
        let weak = window.downgrade();
        window.widget().connect_specific_event(
            hex_toolkit::widget::WidgetEventKind::KeyPress,
            move |e| {
                if e.event.get_keyval() == Some(ESCAPE_KEY) {
                    if let Some(window) = weak.upgrade() {
                        window.widget().destroy();
                    }
                    true
                } else {
                    false
                }
            },
        )?;
        let popup = self.display.is_wayland() && anchor.is_some();
        if popup {
            root.widget().show_all()?;
        } else {
            window.widget().show_all()?;
        }
        if let Some((anchor, monitor)) = anchor {
            let width = monitor
                .scale
                .snap_edge(CALENDAR_EDGE)?
                .max(1)
                .min(i64::from(monitor.native_bounds.width()));
            let height = monitor
                .scale
                .snap_edge(CALENDAR_EDGE)?
                .max(1)
                .min(i64::from(monitor.native_bounds.height()));
            let x = anchor.x().clamp(
                monitor.native_bounds.x(),
                monitor.native_bounds.right() - width,
            );
            let y = if anchor.bottom() + height <= monitor.native_bounds.bottom() {
                anchor.bottom()
            } else {
                (anchor.y() - height).max(monitor.native_bounds.y())
            };
            let bounds = hex_toolkit::geometry::PixelRect::new(x, y, width as u32, height as u32)?;
            if popup {
                let placement = hex_toolkit::desktop_panel::layout::PanelPlacement {
                    bounds: monitor.native_bounds,
                    region: monitor.native_bounds,
                    output: monitor.plug_name.clone(),
                    scale: monitor.scale,
                };
                self.show_panel_popup(&window, &placement, bounds)?;
            } else {
                let native = window
                    .widget()
                    .get_window()
                    .ok_or("Calendar native window missing")?;
                native.set_scale_factor(monitor.scale)?;
                self.runtime.context().wait_future(
                    native.set_type_hint(hex_toolkit::gdk_window::GdkWindowTypeHint::PopupMenu),
                    NATIVE_TIMEOUT,
                )??;
                self.runtime.context().wait_future(
                    window
                        .native_adapter()
                        .ok_or("Calendar native adapter missing")?
                        .set_physical_bounds(Some(bounds)),
                    NATIVE_TIMEOUT,
                )??;
            }
        }
        self.clock.borrow_mut().calendars.push(CalendarBinding {
            id,
            window: window.downgrade(),
            calendar,
            label,
            date,
            zone: settings.timezone,
        });
        self.dialogs.borrow_mut().push(window);
        Ok(())
    }
}

pub(super) fn separator_widget(
    style: hex_toolkit::panel_plugins::SeparatorStyle,
    horizontal: bool,
    cross: i32,
) -> Result<OwnedWidget> {
    if matches!(style, SeparatorStyle::Line | SeparatorStyle::Transparent) {
        // The slot can expand independently of the one-pixel rule.
        let slot = WidgetBox::new(
            if horizontal {
                BoxOrientation::Horizontal
            } else {
                BoxOrientation::Vertical
            },
            0,
        );
        if style == SeparatorStyle::Line {
            let line = hex_toolkit::Separator::new(if horizontal {
                BoxOrientation::Vertical
            } else {
                BoxOrientation::Horizontal
            });
            let widget = line.widget();
            let inset = (cross.max(0) * 15 / 100).min(i16::MAX as i32) as i16;
            if horizontal {
                widget.set_size_request(1, -1)?;
                widget.set_margin_top(inset)?;
                widget.set_margin_bottom(inset)?;
            } else {
                widget.set_size_request(-1, 1)?;
                widget.set_margin_start(inset)?;
                widget.set_margin_end(inset)?;
            }
            let css = hex_toolkit::css::CssProvider::new();
            css.load_from_data(
                "separator { background-color: rgba(49, 65, 91, 0.5); }",
                701,
            )?;
            widget.get_style_context()?.add_css_provider(&css, 701);
            widget.show()?;
            slot.pack_start(OwnedWidget::new(line), true, false, 0)?;
        }
        return Ok(OwnedWidget::new(slot));
    }
    use hex_toolkit::drawing_area::{DrawingArea, DrawingAreaDrawControl};
    const SEPARATOR_ALPHA: f64 = 0.5;
    let area = DrawingArea::new();
    area.set_window_policy(hex_toolkit::drawing_area::DrawingAreaWindowPolicy::ParentWindow)?;
    let weak = area.widget().downgrade();
    area.connect_draw(move |context, canvas| {
        let color = weak
            .upgrade()
            .and_then(|w| w.get_style_context().ok())
            .and_then(|s| s.get_color(s.get_state()).ok())
            .and_then(|c| {
                hex_toolkit::color::ProfiledColor::new(
                    c.channels(),
                    c.alpha() * SEPARATOR_ALPHA,
                    c.profile(),
                )
                .ok()
            });
        if let Some(color) = color {
            for [x, y, w, h] in hex_toolkit::panel_plugins::separator_marks(
                style,
                context.local_bounds.width(),
                context.local_bounds.height(),
                horizontal,
            ) {
                if style == hex_toolkit::panel_plugins::SeparatorStyle::Dots {
                    use hex_toolkit::vector_path::{
                        FlattenOptions, PathBuilder, PathCommand, PathFillRule, PathPoint,
                    };
                    const DOT_SEGMENTS: usize = 16;
                    let mut path = PathBuilder::new();
                    for point in 0..DOT_SEGMENTS {
                        let angle = std::f64::consts::TAU * point as f64 / DOT_SEGMENTS as f64;
                        let p = PathPoint::new(
                            x + w * (1.0 + angle.cos()) / 2.0,
                            y + h * (1.0 + angle.sin()) / 2.0,
                        )?;
                        path.push(if point == 0 {
                            PathCommand::Move(p)
                        } else {
                            PathCommand::Line(p)
                        })?;
                    }
                    path.push(PathCommand::Close)?;
                    canvas.fill_path(
                        std::sync::Arc::new(path.snapshot().flatten(FlattenOptions::default())?),
                        color,
                        PathFillRule::NonZero,
                    )?;
                } else {
                    canvas.fill_rectangle(
                        hex_toolkit::vector_render::VectorClipRect::new(x, y, x + w, y + h)?,
                        color,
                    )?;
                }
            }
        }
        Ok(DrawingAreaDrawControl::Handled)
    });
    Ok(OwnedWidget::new(area))
}

#[cfg(test)]
mod native_controls {
    use super::*;

    #[test]
    fn clock_choice_round_trips_independently_of_custom_fields() -> Result<()> {
        let modes = clock_modes(ClockMode::Digital)?;
        let format = Entry::new("%F %H:%M")?;
        let timezone = Entry::new("UTC")?;
        for (i, expected) in ClockMode::ALL.into_iter().enumerate() {
            modes.set_active(Some(i))?;
            let settings = PluginSettings::Clock(hex_toolkit::panel_plugins::ClockSettings {
                mode: ClockMode::parse(&modes.get_active_id().unwrap())?,
                format: format.get_text()?,
                timezone: timezone.get_text()?,
                ..Default::default()
            });
            let PluginSettings::Clock(saved) = PluginSettings::parse("clock", &settings.value())?
            else {
                unreachable!()
            };
            assert_eq!(saved.mode, expected);
            assert_eq!(
                clock_modes(saved.mode)?.get_active_id().as_deref(),
                Some(expected.key())
            );
            assert_eq!(
                (saved.format.as_str(), saved.timezone.as_str()),
                ("%F %H:%M", "UTC")
            );
        }
        Ok(())
    }

    #[test]
    fn separator_expands_without_stretching_the_rule() -> Result<()> {
        for horizontal in [true, false] {
            for major in [9, 62] {
                let slot = separator_widget(SeparatorStyle::Line, horizontal, 40)?;
                let win = hex_toolkit::OffscreenWindow::new()?;
                let (w, h) = if horizontal { (major, 40) } else { (40, major) };
                slot.widget_state().set_size_request(w, h)?;
                win.set_child(Some(&slot))?;
                win.widget().show_all()?;
                win.render_at_scale(hex_toolkit::ScaleFactor::default())?;
                let image = win.get_pixbuf()?.unwrap();
                let populated = |x: u32, y: u32| {
                    let (a, b) = if horizontal { (x, y) } else { (y, x) };
                    image.surface().pixel(a, b).unwrap().alpha > 0
                };
                let lines = (0..major as u32)
                    .filter(|x| populated(*x, 20))
                    .collect::<Vec<_>>();
                assert_eq!(lines.len(), 1, "{horizontal} {major} {lines:?}");
                assert!((lines[0] as i32 - major / 2).abs() <= 1);
                assert!(!populated(lines[0], 1));
                win.widget().destroy();
            }
        }
        Ok(())
    }
}
