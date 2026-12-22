//! Module: hex_toolkit.apps.display_scaling.settings
//! Purpose: Present native per-display scaling controls and login restoration.
//! Created: 2026-11-24
//! Architecture: Widgets submit merged edits to the session policy owner through the X11 worker.
//! A weak periodic callback reconciles hotplug and external edits while preserving dirty inputs.

#[path = "../xfce_session/settings_access.rs"]
mod settings_access;

use hex_toolkit::application::ApplicationRuntime;
use hex_toolkit::box_layout::BoxOrientation;
use hex_toolkit::context::{MainLoop, MainSourceId};
use hex_toolkit::display_scaling::{OutputScaleConfig, OutputScaleStartup};
use hex_toolkit::widget_box::{WidgetBox, WidgetBoxChildId};
use hex_toolkit::{
    Button, CheckButton, GdkNativeDisplay, Label, OwnedWidget, ScaleFactor, SpinButton, Window,
};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

type Failure = Box<dyn std::error::Error>;
const NATIVE_TIMEOUT: Duration = Duration::from_secs(10);
const REFRESH_MILLISECONDS: u64 = 1_000;
const MIN_PERCENT: f64 = 25.0;
const MAX_PERCENT: f64 = 800.0;
const PERCENT_STEP: f64 = 25.0;
const PERCENT_DENOMINATOR: u32 = 100;
const SETTINGS_STYLE_PRIORITY: u32 = 1;
const SETTINGS_STYLE: &str = r#"
#hextk-display-scaling-window { background-color: #f6f5f4; color: #202020; }
#hextk-display-scaling-window button:not(.titlebutton), #hextk-display-scaling-window entry,
#hextk-display-scaling-window spinbutton {
    background-color: #ffffff; color: #202020; border: 1px solid #8f8f8f; padding: 6px;
}
#hextk-display-scaling-window button:not(.titlebutton):hover { background-color: #e4e4e4; }
#hextk-display-scaling-window button:focus, #hextk-display-scaling-window spinbutton:focus { border-color: #3584e4; }
#hextk-display-scaling-window check { background-color: #ffffff; border: 1px solid #8f8f8f; }
"#;
const SPACING: i16 = 8;
const MARGIN: i16 = 12;
const NAME_WIDTH: i32 = 80;
const INPUT_WIDTH: i32 = 80;

struct ScaleRow {
    child: WidgetBoxChildId,
    input: SpinButton,
    current: Label,
    dirty: Rc<Cell<bool>>,
    updating: Rc<Cell<bool>>,
}

struct SettingsState {
    display: GdkNativeDisplay,
    context: hex_toolkit::MainContext,
    main_loop: MainLoop,
    timer: Cell<Option<MainSourceId>>,
    path: PathBuf,
    startup: OutputScaleStartup,
    rows_box: WidgetBox,
    rows: RefCell<BTreeMap<String, Rc<ScaleRow>>>,
    login: CheckButton,
    login_updating: Cell<bool>,
    status: Label,
    compatibility: Label,
    last_error: RefCell<Option<String>>,
    busy: Cell<bool>,
    pending: RefCell<VecDeque<ScaleRequest>>,
    styles: hex_toolkit::style_context::StyleEnvironment,
    style_provider: hex_toolkit::css::CssProvider,
}

struct ScaleRequest {
    name: String,
    scale: Option<ScaleFactor>,
}

struct Updating<'a>(&'a Cell<bool>);

impl Drop for Updating<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

impl Drop for SettingsState {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            self.main_loop.source_remove(timer);
        }
        self.styles.remove_css_provider_for_screen(
            &self.display.get_default_screen().identity(),
            &self.style_provider,
        );
    }
}

/// The host owns this dialog for the duration of its main loop. Dropping it removes the refresh
/// source; widget callbacks keep weak state so retired rows and closed windows do not retain it.
pub struct ScalingSettings {
    pub window: Window,
    _state: Rc<SettingsState>,
    navigation_installed: Cell<bool>,
}

impl ScalingSettings {
    pub fn show(&self) -> Result<(), Failure> {
        self.window.widget().show_all()?;
        if !self.navigation_installed.get() {
            settings_access::install(
                &self._state.main_loop,
                &self.window,
                &self._state.display,
                &self._state.context,
            )?;
            self.navigation_installed.set(true);
        }
        Ok(())
    }

    pub fn new(
        runtime: &ApplicationRuntime,
        display: &GdkNativeDisplay,
        path: PathBuf,
        startup: OutputScaleStartup,
        styles: &hex_toolkit::style_context::StyleEnvironment,
    ) -> Result<Self, Failure> {
        let path = hex_toolkit::display_scaling::policy_path(&path)?;
        // Low-priority defaults keep the utility usable when no desktop theme files exist.
        let style_provider = hex_toolkit::css::CssProvider::new();
        style_provider.load_from_data(SETTINGS_STYLE, SETTINGS_STYLE_PRIORITY)?;
        styles.add_css_provider_for_screen(
            &display.get_default_screen().identity(),
            &style_provider,
            SETTINGS_STYLE_PRIORITY,
        );
        let root = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        root.widget()
            .set_margins(hex_toolkit::widget_layout::WidgetMargins {
                left: MARGIN,
                right: MARGIN,
                top: MARGIN,
                bottom: MARGIN,
            })?;
        let subtitle = Label::new(
            "Choose a scale for each display, then Apply.\n\
             Fractional scaling is supported: 125%, 150% and 175%.\n\
             Enter a custom percentage from 25% to 800%; the arrows step by 25%.",
        );
        subtitle.set_xalign(0.0)?;
        subtitle.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(subtitle))?;
        let rows_box = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        add(&root, OwnedWidget::new(rows_box.clone()))?;
        let login = CheckButton::new("Restore scaling at login");
        login.widget().set_name(Some("restore-at-login"))?;
        add(&root, OwnedWidget::new(login.clone()))?;
        let status =
            Label::new("Changes apply now. Login restoration reapplies them in future sessions.");
        status.widget().set_name(Some("scaling-status"))?;
        status.set_xalign(0.0)?;
        status.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(status.clone()))?;
        let compatibility = Label::new("");
        compatibility
            .widget()
            .set_name(Some("scaling-compatibility"))?;
        compatibility.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(compatibility.clone()))?;
        let state = Rc::new(SettingsState {
            display: display.clone(),
            context: runtime.context(),
            main_loop: runtime.main_loop(),
            timer: Cell::new(None),
            path,
            startup,
            rows_box,
            rows: RefCell::new(BTreeMap::new()),
            login: login.clone(),
            login_updating: Cell::new(false),
            status,
            compatibility,
            last_error: RefCell::new(None),
            busy: Cell::new(false),
            pending: RefCell::new(VecDeque::new()),
            styles: styles.clone(),
            style_provider,
        });
        state.record(state.refresh());
        match state.startup.is_enabled() {
            Ok(enabled) => login.set_active(enabled)?,
            Err(error) => state.record(Err(error.into())),
        }
        let weak = Rc::downgrade(&state);
        login.connect_toggled(move |change| {
            let Some(state) = weak.upgrade() else {
                return;
            };
            if state.login_updating.get() {
                return;
            }
            let result = state.startup.set_enabled(change.current);
            match result {
                Ok(()) => state.message(if change.current {
                    "Scaling will be restored at login."
                } else {
                    "Login restoration disabled."
                }),
                Err(error) => {
                    state.record(Err(error.into()));
                    state.login_updating.set(true);
                    let _ = state.login.set_active(!change.current);
                    state.login_updating.set(false);
                }
            }
        })?;
        let weak = Rc::downgrade(&state);
        let timer = state.main_loop.timeout_add(REFRESH_MILLISECONDS, move || {
            let Some(state) = weak.upgrade() else {
                return false;
            };
            if !state.busy.get() {
                state.record(state.refresh());
                state.process_pending();
            }
            true
        })?;
        state.timer.set(Some(timer));
        let window = Window::with_environment(&runtime.window_environment())?;
        window
            .widget()
            .set_name(Some("hextk-display-scaling-window"))?;
        window.set_title(Some("HexTk Display Scaling"))?;
        settings_access::fit(&window, display)?;
        for row in state.rows.borrow().values() {
            row.updating.set(true);
        }
        root.widget().show()?;
        let viewport = hex_toolkit::ScrolledWindow::new()?;
        viewport.set_child(Some(OwnedWidget::new(root.clone())))?;
        window.set_child(Some(&OwnedWidget::new(viewport)))?;
        settings_access::prepare(&window, &root)?;
        for row in state.rows.borrow().values() {
            row.updating.set(false);
        }
        Ok(Self {
            window,
            _state: state,
            navigation_installed: Cell::new(false),
        })
    }
}

fn add(parent: &WidgetBox, child: OwnedWidget) -> Result<WidgetBoxChildId, Failure> {
    child.widget_state().show()?;
    Ok(parent.pack_start(child, false, true, 0)?)
}

impl SettingsState {
    fn message(&self, message: &str) {
        self.last_error.borrow_mut().take();
        if self.status.text() != message {
            let _ = self.status.set_text(message);
        }
    }

    fn record(&self, result: Result<(), Failure>) {
        match result {
            Ok(()) => {
                if self.last_error.borrow_mut().take().is_some() {
                    let _ = self.status.set_text("Display preferences reloaded.");
                }
            }
            Err(error) => {
                let message = error.to_string();
                if self.last_error.borrow().as_ref() != Some(&message) {
                    let _ = self
                        .status
                        .set_text(format!("Could not update scaling: {message}"));
                    *self.last_error.borrow_mut() = Some(message);
                }
            }
        }
    }

    fn save(&self, name: &str, scale: Option<ScaleFactor>) -> Result<(), Failure> {
        self.context.wait_future(
            self.display.desktop_scale_policy(
                hex_toolkit::scale_policy::ScalePolicyCommand::EditScale {
                    path: self.path.clone(),
                    name: name.to_owned(),
                    scale,
                },
            ),
            NATIVE_TIMEOUT,
        )??;
        Ok(())
    }

    fn request(self: &Rc<Self>, name: &str, reset: bool) {
        let prepare = (|| -> Result<Option<ScaleFactor>, Failure> {
            if reset {
                return Ok(None);
            }
            let row = self
                .rows
                .borrow()
                .get(name)
                .cloned()
                .ok_or("display row was removed")?;
            row.input.update()?;
            let percent = u32::try_from(row.input.value_as_int()?)?;
            Ok(Some(ScaleFactor::new(percent, PERCENT_DENOMINATOR)?))
        })();
        match prepare {
            Ok(scale) => {
                self.pending.borrow_mut().push_back(ScaleRequest {
                    name: name.to_owned(),
                    scale,
                });
                self.process_pending();
            }
            Err(error) => self.record(Err(error)),
        }
    }

    // A click received during a native read waits for that read, preserving every request and
    // its value at click time. Background refresh never interleaves preference publication.
    fn process_pending(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        loop {
            let request = self.pending.borrow_mut().pop_front();
            let Some(request) = request else {
                break;
            };
            self.record(self.apply_request(request));
        }
    }

    fn apply_request(self: &Rc<Self>, request: ScaleRequest) -> Result<(), Failure> {
        self.busy.set(true);
        let _updating = Updating(&self.busy);
        self.save(&request.name, request.scale)?;
        if let Some(row) = self.rows.borrow().get(&request.name) {
            row.dirty.set(false);
        }
        self.refresh_inner()?;
        let value = match request.scale {
            Some(scale) => format!(
                "{}% saved",
                f64::from(scale.numerator()) * f64::from(PERCENT_DENOMINATOR)
                    / f64::from(scale.denominator())
            ),
            None => "desktop default saved".to_owned(),
        };
        self.message(&format!("{}: {value}", request.name));
        Ok(())
    }

    fn make_row(self: &Rc<Self>, name: &str) -> Result<Rc<ScaleRow>, Failure> {
        let row = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        let label = Label::new(name);
        label.set_xalign(0.0)?;
        label.widget().set_size_request(NAME_WIDTH, -1)?;
        add(&row, OwnedWidget::new(label))?;
        add(&row, OwnedWidget::new(Label::new("Scale (%)")))?;
        let input = SpinButton::with_range(MIN_PERCENT, MAX_PERCENT, PERCENT_STEP)?;
        input.widget().set_name(Some(&format!("scale-{name}")))?;
        input.widget().set_size_request(INPUT_WIDTH, -1)?;
        add(&row, OwnedWidget::new(input.clone()))?;
        let dirty = Rc::new(Cell::new(false));
        let updating = Rc::new(Cell::new(false));
        let (changed, internal) = (dirty.clone(), updating.clone());
        input.connect_value_changed(move |_| {
            if !internal.get() {
                changed.set(true);
            }
        });
        let (changed, internal) = (dirty.clone(), updating.clone());
        input.entry().editable().connect_text_changed(move |_| {
            if !internal.get() {
                changed.set(true);
            }
        });

        for (label, reset) in [("Apply", false), ("Desktop default", true)] {
            let button = Button::new(label);
            button.widget().set_name(Some(&format!(
                "{}-{name}",
                if reset { "default" } else { "apply" }
            )))?;
            let (weak, name) = (Rc::downgrade(self), name.to_owned());
            button.connect_clicked(move |_| {
                if let Some(state) = weak.upgrade() {
                    state.request(&name, reset);
                }
            })?;
            add(&row, OwnedWidget::new(button))?;
        }
        let current = Label::new("");
        add(&row, OwnedWidget::new(current.clone()))?;
        updating.set(true);
        let child = add(&self.rows_box, OwnedWidget::new(row))?;
        updating.set(false);
        Ok(Rc::new(ScaleRow {
            child,
            input,
            current,
            dirty,
            updating,
        }))
    }

    fn refresh(self: &Rc<Self>) -> Result<(), Failure> {
        if self.busy.replace(true) {
            return Ok(());
        }
        let _updating = Updating(&self.busy);
        self.refresh_inner()
    }

    fn refresh_inner(self: &Rc<Self>) -> Result<(), Failure> {
        self.context.wait_future(
            self.display.desktop_scale_policy(
                hex_toolkit::scale_policy::ScalePolicyCommand::Inspect {
                    path: self.path.clone(),
                },
            ),
            NATIVE_TIMEOUT,
        )??;
        let config = OutputScaleConfig::load(&self.path)?;
        self.context.wait_future(
            self.display.refresh_outputs(Default::default()),
            NATIVE_TIMEOUT,
        )??;
        let capability = hex_toolkit::desktop_scale_bridge::compatibility_status(
            &self.context,
            &self.display,
            &self.path,
        )?
        .message();
        if self.compatibility.text() != capability {
            self.compatibility.set_text(capability)?;
        }
        let mut outputs = BTreeMap::new();
        for index in 0..self.display.get_n_monitors() {
            if let Some(monitor) = self.display.get_monitor(index) {
                let snapshot = monitor.snapshot();
                outputs.insert(snapshot.plug_name, Some(snapshot.scale));
            }
        }
        for (name, _) in config.preferences() {
            outputs.entry(name.to_owned()).or_insert(None);
        }
        let removed: Vec<_> = self
            .rows
            .borrow()
            .keys()
            .filter(|name| !outputs.contains_key(*name))
            .cloned()
            .collect();
        for name in removed {
            let row = self
                .rows
                .borrow_mut()
                .remove(&name)
                .ok_or("display row was removed")?;
            self.rows_box.remove(row.child)?;
        }
        for (name, effective) in outputs {
            let existing = self.rows.borrow().get(&name).cloned();
            let row = match existing {
                Some(row) => row,
                None => {
                    let row = self.make_row(&name)?;
                    self.rows.borrow_mut().insert(name.clone(), row.clone());
                    row
                }
            };
            if !row.dirty.get() {
                let scale = config
                    .preference(&name)
                    .flatten()
                    .or(effective)
                    .unwrap_or_default();
                let percent = f64::from(scale.numerator()) * f64::from(PERCENT_DENOMINATOR)
                    / f64::from(scale.denominator());
                row.updating.set(true);
                let result = row.input.set_value(percent);
                row.updating.set(false);
                result?;
            }
            let message = match effective {
                Some(scale) => format!(
                    "Current: {}%",
                    f64::from(scale.numerator()) * f64::from(PERCENT_DENOMINATOR)
                        / f64::from(scale.denominator())
                ),
                None => "Disconnected".to_owned(),
            };
            if row.current.text() != message {
                row.current.set_text(message)?;
            }
        }
        let enabled = self.startup.is_enabled()?;
        if self.login.is_active() != enabled {
            self.login_updating.set(true);
            let result = self.login.set_active(enabled);
            self.login_updating.set(false);
            result?;
        }
        Ok(())
    }
}

use hex_toolkit::scale_policy::DisplayPolicy;
