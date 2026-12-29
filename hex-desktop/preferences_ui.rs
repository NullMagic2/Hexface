//! Module: hexface.hex_desktop.preferences_ui
//! Purpose: Present native wallpaper, icon, menu and shortcut preferences.
//! Created: 2026-12-10
//! Architecture: One SDK caller-thread form consumes the runtime schema/settings worker.
//! Catalog/codec workers retire stale previews; explicit per-control Apply/Reset never writes
//! unrelated drafts. Native keyboard/accessibility/scrolling use the installed HexTk SDK.
use super::{
    Result,
    preferences::{self as p, Context, Control, Section},
    settings::{self, MonitorName},
    shortcut_settings,
};
use crate::{
    BoxOrientation, Button, CheckButton, ComboBoxText, Entry, Label, OwnedWidget, SpinButton,
    Window, application::ApplicationRuntime, toolkit_init::GtkInitialization,
    widget_box::WidgetBox, xfconf::XfconfValue as V,
};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};
const SPACING: i16 = 8;
const WIDTH: i32 = 720;
const HEIGHT: i32 = 680;
const PREVIEW_EDGE: u32 = 220;
const WAIT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(50);
const TOPOLOGY_POLL: Duration = Duration::from_millis(500);
const MAX_EVENTS: usize = 64;
#[derive(Clone, Copy)]
enum Event {
    Section,
    Output,
    Workspace,
    Property,
    Apply,
    Reset,
    Reload,
    Scan,
    SelectImage,
    ApplyImage,
    CancelPreview,
    All,
    Shortcut,
    SaveShortcut,
    ResetShortcut,
}
struct View {
    window: Window,
    section: ComboBoxText,
    output: ComboBoxText,
    workspace: ComboBoxText,
    property: ComboBoxText,
    boolean: CheckButton,
    number: SpinButton,
    choice: ComboBoxText,
    text: Entry,
    color: crate::ColorButton,
    detail: Label,
    notice: Label,
    capabilities: Label,
    apply: Button,
    reset: Button,
    folder: Entry,
    folder_picker: crate::FileChooserButton,
    scan: Button,
    images: ComboBoxText,
    apply_image: Button,
    cancel_preview: Button,
    all: Button,
    current: Label,
    preview: WidgetBox,
    shortcut: ComboBoxText,
    shortcut_text: Entry,
    save_shortcut: Button,
    reset_shortcut: Button,
    widgets: BTreeMap<String, crate::widget::WidgetState>,
}
struct State {
    view: View,
    runtime: ApplicationRuntime,
    display: crate::gdk_desktop::GdkNativeDisplay,
    events: Rc<RefCell<VecDeque<Event>>>,
    syncing: Rc<Cell<bool>>,
    section: Section,
    rows: Vec<Control>,
    row: Option<usize>,
    snapshot: Option<settings::Snapshot>,
    worker: settings::Worker,
    ticket: Option<settings::EditTicket>,
    monitors: Vec<MonitorName>,
    spaces: Vec<u32>,
    context: Option<Context>,
    screen: u32,
    /// The Wayland desktop has the same background on every workspace.
    x11: Option<(crate::x11::X11Connection, super::workspaces::Observer)>,
    topology_at: Instant,
    draft_snapshot: Option<settings::Snapshot>,
    preview_snapshot: Option<settings::Snapshot>,
    preview_revision: Option<super::backdrop_loader::Revision>,
    loaded: String,
    dirty: bool,
    catalog: super::cycle_catalog::Worker,
    loader: super::backdrop_loader::Worker,
    scan_key: Option<String>,
    catalog_paths: Vec<PathBuf>,
    preview_generation: Option<u64>,
    density_epoch: Rc<std::cell::Cell<u64>>,
    density_observed: u64,
    preview_path: Option<PathBuf>,
    preview_child: Option<(crate::widget_box::WidgetBoxChildId, crate::Image)>,
    shortcuts: Option<shortcut_settings::Document>,
    bindings: Vec<super::input::Binding>,
    shortcut_path: PathBuf,
    shortcut_loaded: String,
    current_image: Option<String>,
    shortcuts_at: Instant,
    last_error: Option<String>,
    last_result: Option<String>,
}
fn push(q: &Rc<RefCell<VecDeque<Event>>>, e: Event) {
    if q.borrow().len() < MAX_EVENTS {
        q.borrow_mut().push_back(e);
    }
}
fn named(
    w: crate::widget::WidgetState,
    id: &str,
    label: &str,
    widgets: &mut BTreeMap<String, crate::widget::WidgetState>,
) -> Result<()> {
    w.set_name(Some(id))?;
    w.get_accessible()?.set_name(Some(label));
    widgets.insert(id.into(), w);
    Ok(())
}
fn pack(root: &WidgetBox, child: OwnedWidget) -> Result<()> {
    root.pack_start(child, false, true, 0)?;
    Ok(())
}
fn combo(
    root: &WidgetBox,
    label: &str,
    id: &str,
    widgets: &mut BTreeMap<String, crate::widget::WidgetState>,
) -> Result<ComboBoxText> {
    let caption = Label::new(label);
    named(
        caption.widget().clone(),
        &format!("{id}-label"),
        label,
        widgets,
    )?;
    pack(root, OwnedWidget::new(caption))?;
    let c = ComboBoxText::new()?;
    named(c.widget().clone(), id, label, widgets)?;
    pack(root, OwnedWidget::new(c.clone()))?;
    Ok(c)
}
fn entry(
    root: &WidgetBox,
    label: &str,
    id: &str,
    widgets: &mut BTreeMap<String, crate::widget::WidgetState>,
) -> Result<Entry> {
    let caption = Label::new(label);
    named(
        caption.widget().clone(),
        &format!("{id}-label"),
        label,
        widgets,
    )?;
    pack(root, OwnedWidget::new(caption))?;
    let e = Entry::new("")?;
    named(e.widget().clone(), id, label, widgets)?;
    pack(root, OwnedWidget::new(e.clone()))?;
    Ok(e)
}
fn button(
    root: &WidgetBox,
    label: &str,
    id: &str,
    event: Event,
    q: &Rc<RefCell<VecDeque<Event>>>,
    widgets: &mut BTreeMap<String, crate::widget::WidgetState>,
) -> Result<Button> {
    let b = Button::new(label);
    named(b.widget().clone(), id, label, widgets)?;
    let q = q.clone();
    b.connect_clicked(move |_| push(&q, event))?;
    pack(root, OwnedWidget::new(b.clone()))?;
    Ok(b)
}
impl State {
    fn new(runtime: ApplicationRuntime, display_name: &str, section: Section) -> Result<Self> {
        use crate::x11::{X11Connection, X11Display};
        let display = runtime
            .display_manager()
            .get_default_display()
            .ok_or("Preferences display unavailable")?;
        let screen = display.get_default_screen().get_number() as u32;
        let x11 = if display.is_wayland() {
            None
        } else {
            let mut wire = X11Connection::connect(
                X11Display::parse(display_name)?,
                crate::toolkit_init::xauthority_cookie(display_name).as_ref(),
                WAIT,
            )?;
            let observer = super::workspaces::Observer::new(&mut wire)?;
            Some((wire, observer))
        };
        let sections = Section::available(x11.is_none());
        let section = if sections.contains(&section) {
            section
        } else {
            sections[0]
        };
        let window = Window::with_environment(&runtime.window_environment())?;
        window.set_wmclass(Some("hex-desktop-settings"), Some("org.hexface.Settings"))?;
        window.set_title(Some("Hex-desktop Settings"))?;
        window.widget().set_name(Some("hex-desktop-settings"))?;
        window.set_default_size(WIDTH, HEIGHT);
        let root = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        let mut widgets = BTreeMap::new();
        let q = Rc::new(RefCell::new(VecDeque::new()));
        let syncing = Rc::new(Cell::new(false));
        pack(&root, OwnedWidget::new(Label::new("Desktop Settings")))?;
        let section_box = combo(&root, "Settings section", "section", &mut widgets)?;
        for (i, s) in sections.iter().enumerate() {
            section_box.append(Some(&i.to_string()), s.label())?;
        }
        section_box.set_active(Some(sections.iter().position(|s| *s == section).unwrap()))?;
        let output = combo(&root, "Display", "output", &mut widgets)?;
        let workspace = combo(&root, "Workspace", "workspace", &mut widgets)?;
        let property = combo(&root, "Setting", "property", &mut widgets)?;
        let capabilities = Label::new("Checking feature availability…");
        capabilities.set_line_wrap(true)?;
        super::accessibility::name(
            &capabilities.widget(),
            "Desktop feature availability",
            crate::accessibility::AccessibleRole::STATUSBAR,
        )?;
        pack(&root, OwnedWidget::new(capabilities.clone()))?;
        let detail = Label::new("");
        detail.set_line_wrap(true)?;
        pack(&root, OwnedWidget::new(detail.clone()))?;
        let boolean = CheckButton::new_with_label("Enabled");
        named(boolean.widget().clone(), "boolean", "Enabled", &mut widgets)?;
        pack(&root, OwnedWidget::new(boolean.clone()))?;
        let number = SpinButton::new(
            Some(crate::adjustment::Adjustment::new(
                0.0, 0.0, 1.0, 1.0, 10.0, 0.0,
            )?),
            1.0,
            0,
        )?;
        named(
            number.widget().clone(),
            "number",
            "Setting value",
            &mut widgets,
        )?;
        pack(&root, OwnedWidget::new(number.clone()))?;
        let choice = combo(&root, "Choice", "choice", &mut widgets)?;
        let text = entry(
            &root,
            "Value (colors: [red, green, blue, alpha], 0 to 1)",
            "text",
            &mut widgets,
        )?;
        let color =
            crate::settings_choosers::color(&text, "desktop-rgba", "Choose backdrop color", true)?;
        named(
            color.widget(),
            "desktop-rgba",
            "Choose backdrop color",
            &mut widgets,
        )?;
        pack(&root, OwnedWidget::new(color.clone()))?;
        let apply = button(
            &root,
            "Apply setting",
            "apply",
            Event::Apply,
            &q,
            &mut widgets,
        )?;
        let reset = button(
            &root,
            "Reset this setting",
            "reset",
            Event::Reset,
            &q,
            &mut widgets,
        )?;
        let _reload = button(
            &root,
            "Reload / cancel draft",
            "reload",
            Event::Reload,
            &q,
            &mut widgets,
        )?;
        let all = button(
            &root,
            "Use this workspace background on all workspaces",
            "all-workspaces",
            Event::All,
            &q,
            &mut widgets,
        )?;
        let folder = entry(&root, "Wallpaper folder", "folder", &mut widgets)?;
        let folder_picker = crate::settings_choosers::path_button(
            &runtime,
            &folder,
            "wallpaper-picker",
            "Choose wallpaper folder",
            crate::file_chooser::FileChooserAction::SelectFolder,
        )?;
        named(
            folder_picker.widget(),
            "wallpaper-picker",
            "Choose wallpaper folder",
            &mut widgets,
        )?;
        let queue = q.clone();
        folder_picker.connect_file_set(move |event| {
            if event.file.is_some() {
                push(&queue, Event::Scan);
            }
        });
        pack(&root, OwnedWidget::new(folder_picker.clone()))?;
        let scan = button(
            &root,
            "Browse folder previews",
            "scan",
            Event::Scan,
            &q,
            &mut widgets,
        )?;
        let images = combo(&root, "Images in folder", "images", &mut widgets)?;
        let apply_image = button(
            &root,
            "Apply selected image",
            "apply-image",
            Event::ApplyImage,
            &q,
            &mut widgets,
        )?;
        let cancel_preview = button(
            &root,
            "Cancel previews",
            "cancel-preview",
            Event::CancelPreview,
            &q,
            &mut widgets,
        )?;
        let current = Label::new("Current background: waiting for settings");
        current.set_line_wrap(true)?;
        pack(&root, OwnedWidget::new(current.clone()))?;
        let preview = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        pack(&root, OwnedWidget::new(preview.clone()))?;
        let shortcut = combo(&root, "Action and section", "shortcut", &mut widgets)?;
        let shortcut_text = entry(
            &root,
            "Shortcut (for example <Primary><Shift>n; empty disables)",
            "shortcut-text",
            &mut widgets,
        )?;
        let save_shortcut = button(
            &root,
            "Apply shortcut",
            "save-shortcut",
            Event::SaveShortcut,
            &q,
            &mut widgets,
        )?;
        let reset_shortcut = button(
            &root,
            "Reset this shortcut",
            "reset-shortcut",
            Event::ResetShortcut,
            &q,
            &mut widgets,
        )?;
        let notice = Label::new("Connecting to desktop settings…");
        notice.set_line_wrap(true)?;
        pack(&root, OwnedWidget::new(notice.clone()))?;
        let close = Button::new("Close");
        let weak = window.downgrade();
        close.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.widget().destroy();
            }
        })?;
        named(close.widget().clone(), "close", "Close", &mut widgets)?;
        pack(&root, OwnedWidget::new(close))?;
        let scroll = crate::ScrolledWindow::new()?;
        scroll.set_child(Some(OwnedWidget::new(root)))?;
        window.set_child(Some(&OwnedWidget::new(scroll)))?;
        crate::settings_access::prepare_controls(&window)?;
        crate::settings_access::fit(&window, &display)?;
        crate::settings_access::install(
            &runtime.main_loop(),
            &window,
            &display,
            &runtime.context(),
        )?;
        for (c, event) in [
            (&section_box, Event::Section),
            (&output, Event::Output),
            (&workspace, Event::Workspace),
            (&property, Event::Property),
            (&images, Event::SelectImage),
            (&shortcut, Event::Shortcut),
        ] {
            let q = q.clone();
            let sync = syncing.clone();
            c.connect_changed(move |_| {
                if !sync.get() {
                    push(&q, event);
                }
            });
        }
        let qq = q.clone();
        text.connect_activate(move |_| push(&qq, Event::Apply));
        let qq = q.clone();
        shortcut_text.connect_activate(move |_| push(&qq, Event::SaveShortcut));
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
            });
        let mut state = Self {
            view: View {
                window,
                section: section_box,
                output,
                workspace,
                property,
                boolean,
                number,
                choice,
                text,
                color,
                detail,
                notice,
                capabilities,
                apply,
                reset,
                folder,
                folder_picker,
                scan,
                images,
                apply_image,
                cancel_preview,
                all,
                current,
                preview,
                shortcut,
                shortcut_text,
                save_shortcut,
                reset_shortcut,
                widgets,
            },
            runtime,
            display,
            events: q,
            syncing,
            section,
            rows: vec![],
            row: None,
            snapshot: None,
            worker: settings::Worker::start(),
            ticket: None,
            monitors: vec![],
            spaces: vec![],
            context: None,
            screen,
            x11,
            topology_at: Instant::now() - TOPOLOGY_POLL,
            draft_snapshot: None,
            preview_snapshot: None,
            preview_revision: None,
            loaded: String::new(),
            dirty: false,
            catalog: super::cycle_catalog::Worker::new(),
            loader: super::backdrop_loader::Worker::new(),
            scan_key: None,
            catalog_paths: vec![],
            preview_generation: None,
            density_epoch: Rc::new(std::cell::Cell::new(0)),
            density_observed: 0,
            preview_path: None,
            preview_child: None,
            shortcuts: None,
            bindings: vec![],
            shortcut_path: config.join("xfce4/desktop/accels.scm"),
            shortcut_loaded: String::new(),
            current_image: None,
            shortcuts_at: Instant::now(),
            last_error: None,
            last_result: None,
        };
        state.view.window.widget().show_all()?;
        state.topology(true)?;
        state.rebuild()?;
        Ok(state)
    }
    fn mode(&self) -> u8 {
        self.snapshot
            .as_ref()
            .and_then(|s| s.values.get("/desktop-icons/style"))
            .and_then(|o| {
                if let V::I32(v) = o.value {
                    Some(v as u8)
                } else {
                    None
                }
            })
            .unwrap_or(2)
    }
    fn message(&mut self, result: &str) {
        self.last_result = Some(result.into());
        self.last_error = None;
        let _ = self.view.notice.set_text(result);
    }
    fn fail(&mut self, error: impl ToString) {
        let message = error.to_string();
        self.last_error = Some(message.clone());
        let _ = self.view.notice.set_text(&message);
    }
    fn cancel(&mut self) {
        // A pending folder choice belongs to the previous output and workspace.
        let folder = self.view.folder_picker.dialog();
        if folder.window().widget().is_visible() {
            let _ = folder.dialog().response(crate::ResponseId::CANCEL);
        }
        self.ticket = None;
        self.cancel_preview();
    }
    fn cancel_preview(&mut self) {
        self.catalog.cancel();
        self.loader.cancel();
        self.scan_key = None;
        self.preview_generation = None;
        self.preview_path = None;
        self.preview_snapshot = None;
        self.preview_revision = None;
        self.catalog_paths.clear();
        self.syncing.set(true);
        self.view.images.remove_all();
        self.syncing.set(false);
        if let Some((id, image)) = self.preview_child.take() {
            let _ = self.view.preview.remove(id);
            image.widget().destroy();
        }
    }
    fn topology(&mut self, initial: bool) -> Result<()> {
        if !initial && self.topology_at.elapsed() < TOPOLOGY_POLL {
            return Ok(());
        }
        self.topology_at = Instant::now();
        let (outputs, spaces) = match &mut self.x11 {
            Some((wire, observer)) => {
                let Some(outputs) = super::monitors::observe(&self.runtime, &self.display, wire)?
                else {
                    return Ok(());
                };
                let outputs: Vec<_> = outputs.into_iter().map(|m| (m.index, m.snapshot)).collect();
                (outputs, observer.observe(wire)?.workspaces)
            }
            None => {
                let outputs = (0..self.display.get_n_monitors())
                    .filter_map(|n| Some((n, self.display.get_monitor(n)?.snapshot())))
                    .collect();
                (outputs, vec![0])
            }
        };
        let monitors = outputs
            .into_iter()
            .map(|(index, snapshot)| MonitorName {
                screen: self.screen,
                index,
                connector: snapshot.plug_name,
                model: snapshot.model,
            })
            .collect::<Vec<_>>();
        if monitors == self.monitors && spaces == self.spaces {
            return Ok(());
        }
        self.cancel();
        self.monitors = monitors;
        self.spaces = spaces;
        if initial {
            self.context = self
                .monitors
                .first()
                .zip(self.spaces.first())
                .map(|(m, w)| Context {
                    screen: m.screen,
                    connector: m.connector.clone(),
                    workspace: *w,
                });
        } else if self
            .context
            .as_ref()
            .is_some_and(|c| !c.valid(&self.monitors, &self.spaces))
        {
            self.context = None;
            self.fail("Selected display/workspace disappeared. Choose another binding.");
        }
        self.syncing.set(true);
        self.view.output.remove_all();
        for m in &self.monitors {
            self.view.output.append(
                Some(&m.connector),
                m.model.as_deref().unwrap_or(&m.connector),
            )?;
        }
        self.view.workspace.remove_all();
        for w in &self.spaces {
            self.view
                .workspace
                .append(Some(&w.to_string()), &format!("Workspace {}", w + 1))?;
        }
        let _ = self
            .view
            .output
            .set_active_id(self.context.as_ref().map(|c| c.connector.as_str()));
        let _ = self.view.workspace.set_active_id(
            self.context
                .as_ref()
                .map(|c| c.workspace.to_string())
                .as_deref(),
        );
        self.syncing.set(false);
        self.worker
            .topology(self.monitors.clone(), self.spaces.len() as u32)?;
        self.rebuild()?;
        Ok(())
    }
    fn rebuild(&mut self) -> Result<()> {
        self.cancel();
        self.current_image = None;
        self.rows = p::controls(self.section, self.context.as_ref())?;
        self.syncing.set(true);
        self.view.property.remove_all();
        for (i, c) in self.rows.iter().enumerate() {
            self.view.property.append(Some(&i.to_string()), &c.label)?;
        }
        self.row = (!self.rows.is_empty()).then_some(0);
        self.view.property.set_active(self.row)?;
        self.syncing.set(false);
        let mut paths = p::controls(Section::Background, self.context.as_ref())?
            .into_iter()
            .map(|c| c.path)
            .collect::<Vec<_>>();
        paths.extend(self.rows.iter().map(|c| c.path.clone()));
        paths.sort();
        paths.dedup();
        self.worker.scope(paths)?;
        self.dirty = false;
        self.load_field()?;
        if self.section == Section::Shortcuts {
            if let Err(e) = self.load_shortcuts() {
                self.shortcuts = None;
                self.bindings.clear();
                self.view.shortcut.remove_all();
                self.fail(format!("Shortcuts unavailable: {e}"));
            }
        }
        self.visibility()?;
        Ok(())
    }
    fn control(&self) -> Option<&Control> {
        self.row.and_then(|i| self.rows.get(i))
    }
    fn value(&self) -> Result<String> {
        let Some(c) = self.control() else {
            return Ok(String::new());
        };
        if !c.choices.is_empty() {
            return Ok(self
                .view
                .choice
                .active()
                .map(|v| v.to_string())
                .unwrap_or_default());
        }
        Ok(match c.spec.default {
            V::Bool(_) => self.view.boolean.is_active().to_string(),
            V::I32(_) | V::U32(_) => self.view.number.value().round().to_string(),
            V::Double(_) => self.view.number.value().to_string(),
            _ => self.view.text.get_text()?,
        })
    }
    fn load_field(&mut self) -> Result<()> {
        // Both backdrop colors share this editor. Discard pending changes
        // before rebinding it to another property or an external revision.
        if let Some(editor) = self.view.color.editor_window()
            && editor.window().widget().is_visible()
        {
            editor.dialog().response(crate::ResponseId::CANCEL)?;
        }
        self.syncing.set(true);
        self.view.choice.remove_all();
        if let Some(c) = self.control() {
            let observed = self.snapshot.as_ref().and_then(|s| s.values.get(&c.path));
            let value = observed
                .map(|o| o.value.clone())
                .unwrap_or_else(|| c.spec.default.clone());
            if !c.choices.is_empty() {
                for (i, name) in c.choices.iter().enumerate() {
                    self.view.choice.append(Some(&i.to_string()), name)?;
                }
                let n = match value {
                    V::I32(n) => n as usize,
                    V::U32(n) => n as usize,
                    _ => 0,
                };
                self.view.choice.set_active(Some(n))?;
            } else {
                match value {
                    V::Bool(v) => self.view.boolean.set_active(v)?,
                    V::I32(v) => {
                        self.view.number.set_digits(0);
                        self.view.number.set_range(c.spec.minimum, c.spec.maximum)?;
                        self.view.number.set_value(v as f64)?;
                    }
                    V::U32(v) => {
                        self.view.number.set_digits(0);
                        self.view.number.set_range(c.spec.minimum, c.spec.maximum)?;
                        self.view.number.set_value(v as f64)?;
                    }
                    V::Double(v) => {
                        self.view.number.set_digits(2);
                        self.view.number.set_range(c.spec.minimum, c.spec.maximum)?;
                        self.view.number.set_value(v)?;
                    }
                    _ => self.view.text.set_text(&p::text(&value))?,
                }
            }
            let help = if observed.is_some_and(|o| o.locked) {
                "Locked by administrator"
            } else if observed.is_none() {
                "Waiting for this binding"
            } else if !p::enabled(c, self.snapshot.as_ref().unwrap()) {
                "Unavailable in the current mode or disabled by its parent option"
            } else {
                "Apply changes only this setting. Reset restores its default; unrelated choices are preserved."
            };
            self.view.detail.set_text(help)?;
        } else {
            self.view
                .detail
                .set_text("Choose a display and workspace to edit their background.")?;
        }
        self.syncing.set(false);
        self.loaded = self.value()?;
        self.draft_snapshot = self.snapshot.clone();
        self.dirty = false;
        Ok(())
    }
    fn visibility(&mut self) -> Result<()> {
        let bg = self.section == Section::Background;
        let shortcuts = self.section == Section::Shortcuts;
        for w in [
            self.view.output.widget().clone(),
            self.view.workspace.widget().clone(),
            self.view.folder.widget().clone(),
            self.view.folder_picker.widget(),
            self.view.scan.widget().clone(),
            self.view.images.widget().clone(),
            self.view.apply_image.widget().clone(),
            self.view.cancel_preview.widget().clone(),
            self.view.all.widget().clone(),
            self.view.preview.widget().clone(),
            self.view.current.widget().clone(),
        ] {
            w.set_visible(bg)?;
        }
        for w in [
            self.view.shortcut.widget().clone(),
            self.view.shortcut_text.widget().clone(),
            self.view.save_shortcut.widget().clone(),
            self.view.reset_shortcut.widget().clone(),
        ] {
            w.set_visible(shortcuts)?;
        }
        for w in [
            self.view.property.widget().clone(),
            self.view.apply.widget().clone(),
            self.view.reset.widget().clone(),
        ] {
            w.set_visible(!shortcuts)?;
        }
        let control = self.control();
        let has_choices = control.is_some_and(|c| !c.choices.is_empty());
        self.view
            .choice
            .widget()
            .set_visible(!shortcuts && has_choices)?;
        self.view.boolean.widget().set_visible(
            !shortcuts
                && !has_choices
                && control.is_some_and(|c| matches!(c.spec.default, V::Bool(_))),
        )?;
        self.view.number.widget().set_visible(
            !shortcuts
                && !has_choices
                && control.is_some_and(|c| {
                    matches!(c.spec.default, V::I32(_) | V::U32(_) | V::Double(_))
                }),
        )?;
        self.view.text.widget().set_visible(
            !shortcuts
                && control.is_some_and(|c| matches!(c.spec.default, V::String(_) | V::Array(_))),
        )?;
        self.view.color.widget().set_visible(
            !shortcuts
                && control
                    .is_some_and(|c| c.path.ends_with("/rgba1") || c.path.ends_with("/rgba2")),
        )?;
        let enabled = (self.section != Section::Background
            || self
                .context
                .as_ref()
                .is_some_and(|c| c.valid(&self.monitors, &self.spaces)))
            && self.ticket.is_none()
            && control.zip(self.snapshot.as_ref()).is_some_and(|(c, s)| {
                s.values.get(&c.path).is_some_and(|o| !o.locked) && p::enabled(c, s)
            });
        for w in [
            self.view.apply.widget().clone(),
            self.view.reset.widget().clone(),
            self.view.boolean.widget().clone(),
            self.view.number.widget().clone(),
            self.view.choice.widget().clone(),
            self.view.text.widget().clone(),
            self.view.color.widget(),
        ] {
            w.set_sensitive(enabled)?;
        }
        let binding = self
            .context
            .as_ref()
            .is_some_and(|c| c.valid(&self.monitors, &self.spaces));
        self.view.scan.widget().set_sensitive(binding)?;
        self.view.folder_picker.widget().set_sensitive(binding)?;
        self.view
            .all
            .widget()
            .set_sensitive(binding && self.ticket.is_none())?;
        self.view
            .apply_image
            .widget()
            .set_sensitive(binding && self.preview_revision.is_some() && self.ticket.is_none())?;
        for (id, w) in &self.view.widgets {
            if let Some(control) = id
                .strip_suffix("-label")
                .and_then(|id| self.view.widgets.get(id))
            {
                w.set_visible(control.is_visible())?;
            }
        }
        let shortcut_enabled = self
            .shortcut_current()
            .is_some_and(|b| shortcut_settings::active(b.scope, self.mode()))
            && self.shortcuts.as_ref().is_some_and(|d| d.writable);
        self.view
            .save_shortcut
            .widget()
            .set_sensitive(shortcut_enabled)?;
        self.view
            .reset_shortcut
            .widget()
            .set_sensitive(shortcut_enabled)?;
        Ok(())
    }
    fn guards(&self) -> Vec<(String, Option<V>)> {
        [
            "/backdrop/single-workspace-mode",
            "/backdrop/single-workspace-number",
            "/desktop-icons/style",
        ]
        .into_iter()
        .map(|p| {
            (
                p.into(),
                self.snapshot
                    .as_ref()
                    .and_then(|s| s.raw_values.get(p))
                    .cloned(),
            )
        })
        .collect()
    }
    fn publish(&mut self, edits: Vec<settings::Edit>) -> Result<()> {
        self.topology_at = Instant::now() - TOPOLOGY_POLL;
        let context = self.context.clone();
        self.topology(false)?;
        if self.section == Section::Background && context != self.context {
            return Err("Background binding retired before publication".into());
        }

        if self.ticket.is_some() {
            return Err("A settings operation is still pending".into());
        }
        if self.section == Section::Background
            && !self
                .context
                .as_ref()
                .is_some_and(|c| c.valid(&self.monitors, &self.spaces))
        {
            return Err("Background binding retired".into());
        }
        let snapshot = self
            .snapshot
            .as_ref()
            .ok_or("Settings service unavailable")?;
        self.ticket = Some(
            self.worker
                .batch(snapshot.owner.clone(), edits, self.guards())?,
        );
        self.message("Applying setting; waiting for independent readback…");
        Ok(())
    }
    fn preview(&mut self, path: PathBuf) -> Result<()> {
        self.loader.cancel();
        if let Some((id, image)) = self.preview_child.take() {
            self.view.preview.remove(id)?;
            image.widget().destroy();
        }
        self.preview_snapshot = self.snapshot.clone();
        self.preview_revision = None;
        let edge = super::assets::physical_edge(
            PREVIEW_EDGE,
            self.view.window.widget().get_scale_factor()?,
        )?;
        self.preview_generation = Some(self.loader.submit_at_edge(vec![path.clone()], Some(edge))?);
        self.preview_path = Some(path);
        Ok(())
    }
    fn shortcut_current(&self) -> Option<&super::input::Binding> {
        self.view
            .shortcut
            .active()
            .and_then(|i| self.bindings.get(i))
    }
    fn load_shortcuts(&mut self) -> Result<()> {
        let selected = self.shortcut_current().map(|b| b.path.clone());
        let document = shortcut_settings::Document::load(&self.shortcut_path)?;
        let next = document.bindings()?;
        let same_paths = self
            .bindings
            .iter()
            .map(|b| &b.path)
            .eq(next.iter().map(|b| &b.path));
        self.bindings = next;
        self.shortcuts = Some(document);
        if same_paths {
            return self.load_shortcut_field();
        }

        self.syncing.set(true);
        self.view.shortcut.remove_all();
        for (i, b) in self.bindings.iter().enumerate() {
            let section = match b.scope {
                0 => "Desktop",
                1 => "Window icons",
                2 => "File icons",
                _ => "Icons",
            };
            self.view.shortcut.append(
                Some(&i.to_string()),
                &format!(
                    "{section}: {} ({})",
                    b.action.name().replace('-', " "),
                    b.path.rsplit('/').next().unwrap_or("")
                ),
            )?;
        }
        for name in [
            "File icons: Open File System — unavailable shortcut action",
            "File icons: Open Trash — unavailable shortcut action",
            "File icons: Empty Trash — unavailable shortcut action",
            "File icons: Paste Into Folder — unavailable shortcut action",
        ] {
            self.view.shortcut.append(None, name)?;
        }
        self.view.shortcut.set_active(
            selected
                .and_then(|p| self.bindings.iter().position(|b| b.path == p))
                .or_else(|| (!self.bindings.is_empty()).then_some(0)),
        )?;
        self.syncing.set(false);
        self.load_shortcut_field()
    }
    fn load_shortcut_field(&mut self) -> Result<()> {
        let text = self
            .shortcut_current()
            .map(|b| shortcut_settings::key_text(b.key))
            .unwrap_or_default();
        self.view.shortcut_text.set_text(&text)?;
        self.shortcut_loaded = text;
        if self.section == Section::Shortcuts {
            self.view.detail.set_text(if self.shortcut_current().is_some_and(|b|shortcut_settings::active(b.scope,self.mode())){"Edit one action. Conflicts are refused; Cancel/Reload preserves disk changes."}else{"This action section is unavailable in the current icon mode or has no shortcut consumer. Other bindings are preserved."})?;
        }

        Ok(())
    }
    fn event(&mut self, event: Event) -> Result<()> {
        match event {
            Event::Section => {
                let sections = Section::available(self.x11.is_none());
                self.section = sections[self.view.section.active().unwrap_or(0)];
                self.rebuild()?;
            }
            Event::Output | Event::Workspace => {
                self.context = self
                    .view
                    .output
                    .get_active_id()
                    .zip(self.view.workspace.get_active_id())
                    .and_then(|(connector, w)| {
                        w.parse().ok().map(|workspace| Context {
                            screen: self.screen,
                            connector,
                            workspace,
                        })
                    });
                self.rebuild()?;
            }
            Event::Property => {
                self.row = self.view.property.active();
                self.load_field()?;
                self.visibility()?;
            }
            Event::Reload => {
                self.ticket = None;
                self.load_field()?;
                if self.section == Section::Shortcuts {
                    self.load_shortcuts()?;
                }
                self.message("Draft cancelled; current values reloaded.");
            }
            Event::Apply | Event::Reset => {
                if self.draft_snapshot.as_ref().map(|s| &s.owner)
                    != self.snapshot.as_ref().map(|s| &s.owner)
                {
                    return Err("Draft service owner retired; reload before applying".into());
                }
                let control = self.control().ok_or("No setting selected")?;
                let value = if matches!(event, Event::Reset) {
                    None
                } else {
                    Some(p::parse(control, &self.value()?)?)
                };
                if control.path.ends_with("/image-style")
                    && value == Some(V::I32(6))
                    && !(self.monitors.len() > 1
                        && self.context.as_ref().is_some_and(|c| {
                            self.monitors
                                .iter()
                                .any(|m| m.connector == c.connector && m.index == 0)
                        }))
                {
                    return Err(
                        "Spanning requires the first display of a multiple-display layout".into(),
                    );
                }
                if control.path == "/backdrop/single-workspace-mode" && value == Some(V::Bool(true))
                {
                    let edits = p::all_workspaces(
                        self.draft_snapshot.as_ref().ok_or("Draft unavailable")?,
                        self.context
                            .as_ref()
                            .ok_or("Background binding unavailable")?,
                    )?;
                    return self.publish(edits);
                }
                let edit = p::edit(
                    self.draft_snapshot
                        .as_ref()
                        .ok_or("Reload the setting draft")?,
                    control,
                    value,
                )?;
                self.publish(vec![edit])?;
            }
            Event::All => {
                let c = self.context.as_ref().ok_or("Select a display/workspace")?;
                let edits =
                    p::all_workspaces(self.snapshot.as_ref().ok_or("Settings unavailable")?, c)?;
                self.publish(edits)?;
            }
            Event::Scan => {
                if self.section != Section::Background || !self.view.scan.widget().is_sensitive() {
                    return Ok(());
                }
                let folder = crate::settings_choosers::directory(&self.view.folder)?;
                self.cancel_preview();
                let key = format!(
                    "{}:{}",
                    self.context
                        .as_ref()
                        .ok_or("Background binding unavailable")?
                        .prefix()?,
                    folder.display()
                );
                self.scan_key = Some(key.clone());
                self.catalog
                    .submit(vec![(key, super::cycle_catalog::Source::Directory(folder))])?;
                self.message("Scanning wallpaper previews…");
            }
            Event::SelectImage => {
                if let Some(path) = self
                    .view
                    .images
                    .active()
                    .and_then(|i| self.catalog_paths.get(i))
                    .cloned()
                {
                    self.preview(path)?;
                }
            }
            Event::ApplyImage => {
                let path = self.preview_path.clone().ok_or("No image selected")?;
                if self.preview_revision.as_ref()
                    != Some(&super::backdrop_loader::Revision::observe(&path))
                {
                    return Err(
                        "Preview image changed or disappeared; request a fresh preview".into(),
                    );
                }
                let context = self.context.as_ref().ok_or("Background binding retired")?;
                let control = p::controls(Section::Background, Some(context))?
                    .into_iter()
                    .find(|c| c.path.ends_with("/last-image"))
                    .unwrap();
                let edit = p::edit(
                    self.preview_snapshot
                        .as_ref()
                        .ok_or("Preview receipt unavailable")?,
                    &control,
                    Some(V::String(
                        path.to_str().ok_or("Image path is not UTF-8")?.into(),
                    )),
                )?;
                self.publish(vec![edit])?;
            }
            Event::CancelPreview => {
                self.cancel_preview();
                self.message("Preview scan cancelled; background selection unchanged.");
            }
            Event::Shortcut => self.load_shortcut_field()?,
            Event::SaveShortcut | Event::ResetShortcut => {
                let b = self.shortcut_current().ok_or("No shortcut selected")?;
                let text = self.view.shortcut_text.get_text()?;
                let document = self.shortcuts.as_ref().ok_or("Shortcut file unavailable")?;
                let bytes = document.prepare(
                    &b.path,
                    (!matches!(event, Event::ResetShortcut)).then_some(text.as_str()),
                    self.mode(),
                )?;
                let observed = document.publish(&bytes)?;
                self.shortcuts = Some(observed);
                self.load_shortcuts()?;
                self.message(
                    "Shortcut saved and read back; the desktop observes the updated file.",
                );
            }
        }
        Ok(())
    }
    fn poll(&mut self) -> Result<()> {
        let notice = super::capabilities::Manifest::settings(self.snapshot.as_ref());
        if self.view.capabilities.text() != notice.settings_notice() {
            self.view.capabilities.set_text(notice.settings_notice())?;
        }
        if self.density_observed != self.density_epoch.get() {
            self.density_observed = self.density_epoch.get();
            if let Some(path) = self.preview_path.clone() {
                self.preview(path)?;
            }
        }
        self.topology(false)?;
        if self.control().is_some() && self.value()? != self.loaded {
            self.dirty = true;
        }
        if let Some(result) = self.worker.poll() {
            match result {
                Ok(snapshot) => {
                    let changed = self.snapshot.as_ref() != Some(&snapshot);
                    let owner_changed = self
                        .snapshot
                        .as_ref()
                        .is_some_and(|s| s.owner != snapshot.owner);
                    if owner_changed {
                        self.ticket = None;
                        self.fail(
                            "Settings service owner changed. Reload your draft before applying.",
                        );
                    }
                    if self.snapshot.is_none() {
                        self.message("");
                    }
                    self.snapshot = Some(snapshot);
                    if changed && !self.dirty {
                        self.load_field()?;
                    }
                }
                Err(e) => {
                    self.snapshot = None;
                    self.ticket = None;
                    self.fail(e);
                }
            }
        }
        let result = self.ticket.as_ref().and_then(|t| t.result.try_recv().ok());
        if let Some(result) = result {
            self.ticket = None;
            match result {
                Ok(()) => {
                    self.dirty = false;
                    self.message("Setting applied and independently read back.");
                }
                Err(e) => self.fail(e),
            }
        }
        if let Some(catalogs) = self.catalog.poll() {
            for catalog in catalogs {
                if self.scan_key.as_deref() != Some(&catalog.key) {
                    continue;
                }
                match catalog.items {
                    Ok(items) => {
                        if let Some(path) = self.preview_path.clone() {
                            if let Some(item) = items.iter().find(|i| i.path == path) {
                                if self
                                    .preview_revision
                                    .as_ref()
                                    .is_some_and(|r| r != &item.revision)
                                {
                                    self.preview(path)?;
                                }
                            } else {
                                self.loader.cancel();
                                self.preview_generation = None;
                                self.preview_revision = None;
                                if let Some((id, image)) = self.preview_child.take() {
                                    self.view.preview.remove(id)?;
                                    image.widget().destroy();
                                }
                            }
                        }
                        let paths = items.into_iter().map(|i| i.path).collect::<Vec<_>>();
                        if paths != self.catalog_paths {
                            self.catalog_paths = paths;
                            self.syncing.set(true);
                            self.view.images.remove_all();
                            for (i, path) in self.catalog_paths.iter().enumerate() {
                                self.view.images.append(
                                    Some(&i.to_string()),
                                    &path.file_name().unwrap_or_default().to_string_lossy(),
                                )?;
                            }
                            let index = self
                                .preview_path
                                .as_ref()
                                .and_then(|p| self.catalog_paths.iter().position(|v| v == p));
                            self.view.images.set_active(index)?;
                            self.syncing.set(false);
                        }
                        self.message(&format!("{} images available. Previews use bounded local codecs; a thumbnail service is optional.",self.catalog_paths.len()));
                    }
                    Err(e) => {
                        self.loader.cancel();
                        self.preview_generation = None;
                        self.preview_revision = None;
                        self.fail(e);
                    }
                }
            }
        }
        if let Some(completion) = self.loader.poll() {
            if self.preview_path.is_some() && completion.generation == self.loader.status()[0] {
                self.preview_generation = Some(completion.generation);
                for image in completion.images {
                    if self.preview_path.as_ref() != Some(&image.path) {
                        continue;
                    }
                    match image.result {
                        Ok(pixels) => {
                            self.preview_revision = Some(image.revision);
                            if let Some((id, image)) = self.preview_child.take() {
                                self.view.preview.remove(id)?;
                                image.widget().destroy();
                            }
                            let d = pixels.surface().dimensions();
                            let longest = d.width().max(d.height()).max(1);
                            let logical = crate::PixelDimensions::new(
                                (d.width() * PREVIEW_EDGE / longest).max(1),
                                (d.height() * PREVIEW_EDGE / longest).max(1),
                            )?;
                            let image = crate::Image::new_from_scaled_pixels(pixels, logical)?;
                            image.widget().get_accessible()?.set_name(Some(&format!(
                                "Wallpaper preview: {}",
                                self.preview_path.as_ref().unwrap().display()
                            )));
                            let id = self.view.preview.pack_start(
                                OwnedWidget::new(image.clone()),
                                false,
                                true,
                                0,
                            )?;
                            image.widget().show()?;
                            self.preview_child = Some((id, image));
                        }
                        Err(e) => {
                            self.preview_generation = None;
                            self.preview_revision = None;
                            if let Some((id, image)) = self.preview_child.take() {
                                self.view.preview.remove(id)?;
                                image.widget().destroy();
                            }
                            self.fail(e);
                        }
                    }
                }
            }
        }
        if self.section == Section::Background {
            let current = self
                .context
                .as_ref()
                .and_then(|c| c.prefix().ok())
                .and_then(|key| {
                    self.snapshot
                        .as_ref()
                        .and_then(|s| s.values.get(&format!("{key}/last-image")))
                })
                .and_then(|o| {
                    if let V::String(path) = &o.value {
                        Some(path.clone())
                    } else {
                        None
                    }
                });
            if current != self.current_image {
                self.current_image = current.clone();
                self.view.current.set_text(&format!(
                    "Current background: {}",
                    current
                        .as_deref()
                        .filter(|p| !p.is_empty())
                        .unwrap_or("none")
                ))?;
                if self.scan_key.is_none() {
                    if let Some(path) = current.filter(|s| !s.is_empty()).map(PathBuf::from) {
                        if let Some(parent) = path.parent() {
                            self.view.folder.set_text(&parent.to_string_lossy())?;
                            crate::settings_choosers::seed(
                                &self.view.folder_picker,
                                &parent.to_string_lossy(),
                            );
                        }
                        self.preview(path)?;
                    }
                }
            }
        }
        if self.section == Section::Shortcuts
            && self.shortcuts_at.elapsed() >= Duration::from_secs(1)
        {
            self.shortcuts_at = Instant::now();
            let document = shortcut_settings::Document::load(&self.shortcut_path)?;
            if self.shortcuts.as_ref() != Some(&document) {
                if self.view.shortcut_text.get_text()? == self.shortcut_loaded {
                    let path = self.shortcut_current().map(|b| b.path.clone());
                    self.load_shortcuts()?;
                    if let Some(path) = path {
                        self.syncing.set(true);
                        self.view
                            .shortcut
                            .set_active(self.bindings.iter().position(|b| b.path == path))?;
                        self.syncing.set(false);
                        self.load_shortcut_field()?;
                    }
                } else {
                    self.fail("Shortcuts changed on disk. Your draft is preserved; reload before applying.");
                }
            }
        }
        self.visibility()?;
        Ok(())
    }
    fn status(&self) -> Value {
        let root = self.view.window.widget();
        json!({"capability_manifest":super::capabilities::Manifest::settings(self.snapshot.as_ref()).value(),"window":root.get_window().map(|w|w.native_window().id()),"section":self.section.label(),"outputs":self.monitors.iter().map(|m|json!({"connector":m.connector,"index":m.index,"screen":m.screen})).collect::<Vec<_>>(),"workspaces":self.spaces,"context":self.context.as_ref().map(|c|json!({"screen":c.screen,"connector":c.connector,"workspace":c.workspace})),"property":self.control().map(|c|&c.path),"properties":self.rows.iter().map(|c|json!({"path":c.path,"label":c.label,"choices":c.choices})).collect::<Vec<_>>(),"bindings":self.bindings.iter().map(|b|json!({"path":b.path,"scope":b.scope,"key":shortcut_settings::key_text(b.key)})).collect::<Vec<_>>(),"value":self.value().ok(),"dirty":self.dirty,"busy":self.ticket.is_some(),"settings":self.snapshot.as_ref().map(|s|s.status()),"folder":self.view.folder.get_text().ok(),"catalog":self.catalog_paths,"preview":{"generation":self.preview_generation,"path":self.preview_path,"ready":self.preview_child.is_some()},"shortcut":self.shortcut_current().map(|b|json!({"path":b.path,"scope":b.scope,"key":shortcut_settings::key_text(b.key),"available":shortcut_settings::active(b.scope,self.mode())})),"error":self.last_error,"result":self.last_result,"controls":self.view.widgets.iter().map(|(id,w)|{let a=w.allocation();let (x,y)=w.translate_coordinates(&root,0,0).ok().flatten().unwrap_or((a.x,a.y));(id.clone(),json!({"accessibility":super::accessibility::snapshot(w),"visible":w.is_visible(),"sensitive":w.is_sensitive(),"focus":w.is_focus()||self.view.window.get_focus().is_some_and(|f|f.widget_state().is_ancestor(w).unwrap_or(false)),"bounds":[x,y,a.width,a.height]}))}).collect::<BTreeMap<_,_>>()})
    }
}
impl Drop for State {
    fn drop(&mut self) {
        self.cancel();
        self.catalog.shutdown();
        let _ = self.loader.shutdown();
        let _ = self.worker.shutdown();
    }
}
pub fn command(arguments: impl IntoIterator<Item = String>) -> Result<()> {
    let mut args = arguments.into_iter();
    let mut display = std::env::var("DISPLAY").unwrap_or_default();
    let mut section = Section::Background;
    let mut status = None;
    let mut duration = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--capabilities" => {
                println!("{}", super::capabilities::Manifest::pure(None).value());
                return Ok(());
            }
            "--help" | "-h" => {
                println!(
                    "Hex-desktop Settings (HexTk)\n--capabilities: read support without opening a display\n--display DISPLAY --section background|icons|menus|shortcuts --status-file PATH --duration SECONDS"
                );
                return Ok(());
            }
            "--display" => display = args.next().ok_or("Display argument missing")?,
            "--section" => {
                section = match args.next().as_deref() {
                    Some("background") => Section::Background,
                    Some("icons") => Section::Icons,
                    Some("menus") => Section::Menus,
                    Some("shortcuts") => Section::Shortcuts,
                    _ => return Err("Unknown settings section".into()),
                }
            }
            "--status-file" => {
                status = Some(PathBuf::from(args.next().ok_or("Status path missing")?))
            }
            "--duration" => {
                let n = args.next().ok_or("Duration missing")?.parse::<u64>()?;
                if n > 86400 {
                    return Err("Duration exceeds limit".into());
                }
                duration = Some(Duration::from_secs(n));
            }
            _ => return Err(format!("Unknown settings option: {arg}").into()),
        }
    }
    // DISPLAY is the one for X11 programs there.
    let wayland = std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland");
    let installed = super::installation::Installation::from_current()?;
    let _activity = installed
        .as_ref()
        .map(|i| i.activity("settings"))
        .transpose()?;
    let runtime = ApplicationRuntime::default();
    let init = GtkInitialization::new(&runtime);
    let mut gui = vec!["hex-desktop-settings".into()];
    if !wayland {
        gui.extend(["--display".into(), display.clone()]);
    }
    if !runtime
        .context()
        .wait_future(init.init_check(&mut gui), WAIT)?
    {
        return Err("Desktop settings display unavailable".into());
    }
    crate::display_end::follow_default(&runtime);
    let mut state = State::new(runtime.clone(), &display, section)?;
    let density = state.density_epoch.clone();
    state.view.window.widget().connect_scale_changed(move |_| {
        density.set(density.get().wrapping_add(1));
    });
    let start = Instant::now();
    let mut poll = Instant::now() - POLL;
    while !state.view.window.widget().is_destroyed() && duration.is_none_or(|d| start.elapsed() < d)
    {
        runtime.main_loop().main_iteration_do(false)?;
        if poll.elapsed() >= POLL {
            poll = Instant::now();
            let events = state.events.borrow_mut().drain(..).collect::<Vec<_>>();
            for e in events {
                if let Err(e) = state.event(e) {
                    state.fail(e);
                }
            }
            if let Err(e) = state.poll() {
                state.fail(e);
            }
            if let Some(path) = &status {
                let temporary = path.with_extension("tmp");
                std::fs::write(&temporary, serde_json::to_vec_pretty(&state.status())?)?;
                std::fs::rename(&temporary, path)?;
            }
        }
        if let Some(e) = state.view.window.take_native_error() {
            return Err(e.into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    state.view.window.widget().destroy();
    Ok(())
}
