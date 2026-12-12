//! Module: hexface.apps.device_settings
//! Purpose: Offer native typed configuration editing and truthful input capability discovery.
//! Created: 2026-12-06
//! Architecture: A dedicated worker owns each pinned configuration connection. Native controls
//! build validated scalar/array values; live observations preserve dirty drafts. Device controls
//! browse SDK capabilities; the explicit native daemon owns typed pointer mutation policy.

use super::*;
use hex_toolkit::desktop_bus::DesktopBusConnection;
use hex_toolkit::device_policy::DeviceInventory;
use hex_toolkit::menu_button::MenuButton;
use hex_toolkit::settings_editor::{
    ChannelSnapshot, ConfigurationEditor, MAX_EDITOR_ARRAY_ELEMENTS, PropertyObservation,
    ValueKind, list_channels, value_text,
};
use hex_toolkit::xfconf::XfconfValue;
use hex_toolkit::{CheckButton, Entry};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

const EDITOR_POLL_MS: u64 = 100;
const WORKER_STEP: Duration = Duration::from_millis(200);
const MAX_EDITOR_COMMANDS: usize = 16;
const MAX_FORM_DEPTH: usize = 8;
const MAX_PROPERTY_ROWS: usize = 128;
const PROPERTY_PREVIEW_CHARACTERS: usize = 40;
const DEVICE_NAME_PREVIEW_CHARACTERS: usize = 48;

struct ValueForm {
    root: WidgetBox,
    scalar: Entry,
    array: WidgetBox,
    kind: Cell<ValueKind>,
    children: RefCell<Vec<Rc<Self>>>,
    menus: MenuEnvironment,
    depth: usize,
    budget: Rc<Cell<usize>>,
    status: Label,
    append: Button,
}

impl Drop for ValueForm {
    fn drop(&mut self) {
        self.budget.set(self.budget.get().saturating_sub(1));
    }
}

impl ValueForm {
    fn new(
        menus: &MenuEnvironment,
        value: &XfconfValue,
        depth: usize,
        budget: Rc<Cell<usize>>,
        status: &Label,
    ) -> Result<Rc<Self>> {
        if matches!(value, XfconfValue::I16(_) | XfconfValue::U16(_)) {
            return Err("16-bit integer transport values cannot be saved to Xfconf XML. This value can be inspected or reset.".into());
        }
        if depth > 0 && matches!(value, XfconfValue::Array(_)) {
            return Err(
                "Xfconf cannot persist nested arrays. This value can be inspected or reset.".into(),
            );
        }
        if depth > MAX_FORM_DEPTH || budget.get() >= MAX_EDITOR_ARRAY_ELEMENTS {
            return Err(
                "This value exceeds the native form limit. It can still be inspected or reset."
                    .into(),
            );
        }
        let root = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        let scalar = Entry::new(&value_text(value))?;
        scalar.widget().set_name(Some(if depth == 0 {
            "configuration-value"
        } else {
            "configuration-array-value"
        }))?;
        let array = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        budget.set(budget.get() + 1);
        let form = Rc::new(Self {
            root,
            scalar,
            array,
            kind: Cell::new(ValueKind::of(value)),
            children: RefCell::new(Vec::new()),
            menus: menus.clone(),
            depth,
            budget,
            status: status.clone(),
            append: Button::new("Add array element"),
        });
        let controls = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        let type_name = Label::new(form.kind.get().name());
        let choose = MenuButton::new();
        choose.set_caption("Type")?;
        let menu = Menu::new(&form.menus)?;
        for kind in ValueKind::ALL {
            if matches!(kind, ValueKind::I16 | ValueKind::U16)
                || depth > 0 && kind == ValueKind::Array
            {
                continue;
            }
            let item = MenuItem::new_with_label(kind.name())?;
            let weak = Rc::downgrade(&form);
            let label = type_name.clone();
            item.connect_activate(move |_| {
                if let Some(form) = weak.upgrade() {
                    form.kind.set(kind);
                    let _ = label.set_text(kind.name());
                    form.visibility();
                }
            });
            menu.shell().append(&item)?;
        }
        menu.widget().show_all()?;
        choose.set_popup(Some(&menu))?;
        add(&controls, OwnedWidget::new(type_name), false)?;
        add(&controls, OwnedWidget::new(choose), false)?;
        add(&form.root, OwnedWidget::new(controls), false)?;
        add(&form.root, OwnedWidget::new(form.scalar.clone()), false)?;
        add(&form.root, OwnedWidget::new(form.array.clone()), false)?;
        if let XfconfValue::Array(values) = value {
            for value in values {
                form.append(value)?;
            }
        }
        let append = form.append.clone();
        let weak = Rc::downgrade(&form);
        append.connect_clicked(move |_| {
            if let Some(form) = weak.upgrade() {
                if let Err(error) = form.append(&XfconfValue::String(String::new())) {
                    let _ = form.status.set_text(error.to_string());
                }
            }
        })?;
        add(&form.root, OwnedWidget::new(append), false)?;
        form.visibility();
        Ok(form)
    }

    fn append(self: &Rc<Self>, value: &XfconfValue) -> Result<()> {
        let child = Self::new(
            &self.menus,
            value,
            self.depth + 1,
            self.budget.clone(),
            &self.status,
        )?;
        let row = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        add(&row, OwnedWidget::new(child.root.clone()), true)?;
        let remove = Button::new("Remove element");
        let parent = Rc::downgrade(self);
        let target = Rc::downgrade(&child);
        let widget = row.widget();
        remove.connect_clicked(move |_| {
            if let (Some(parent), Some(target)) = (parent.upgrade(), target.upgrade()) {
                parent
                    .children
                    .borrow_mut()
                    .retain(|child| !Rc::ptr_eq(child, &target));
                widget.destroy();
            }
        })?;
        add(&row, OwnedWidget::new(remove), false)?;
        add(&self.array, OwnedWidget::new(row), false)?;
        self.children.borrow_mut().push(child);
        Ok(())
    }

    fn visibility(&self) {
        let array = self.kind.get() == ValueKind::Array;
        let _ = self.scalar.widget().set_visible(!array);
        let _ = self.array.widget().set_visible(array);
        let _ = self.append.widget().set_visible(array);
    }

    fn read(&self) -> Result<XfconfValue> {
        let value = if self.kind.get() == ValueKind::Array {
            XfconfValue::Array(
                self.children
                    .borrow()
                    .iter()
                    .map(|child| child.read())
                    .collect::<Result<Vec<_>>>()?,
            )
        } else {
            self.kind.get().parse(&self.scalar.get_text()?)?
        };
        value.validate()?;
        Ok(value)
    }
}

enum EditorCommand {
    Open(String),
    Inspect(String),
    Publish(PropertyObservation, XfconfValue),
    Reset {
        path: String,
        recursive: bool,
        expected: ChannelSnapshot,
    },
    Stop,
}

enum EditorUpdate {
    Channels(Vec<String>),
    View {
        snapshot: ChannelSnapshot,
        property: Option<PropertyObservation>,
        replace_draft: bool,
    },
    Error(String),
}

fn editor_worker(
    requests: mpsc::Receiver<EditorCommand>,
    updates: mpsc::Sender<EditorUpdate>,
    stop: Arc<AtomicBool>,
) {
    let mut editor: Option<ConfigurationEditor> = None;
    let mut selected = None::<String>;
    while !stop.load(Ordering::Acquire) {
        let command = match requests.recv_timeout(WORKER_STEP) {
            Ok(EditorCommand::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(command) => Some(command),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
        };
        let result = (|| -> Result<()> {
            let mut replace_draft = false;
            match command {
                Some(EditorCommand::Open(channel)) => {
                    editor = None;
                    selected = None;
                    let channels = list_channels(DesktopBusConnection::connect_session()?)?;
                    let _ = updates.send(EditorUpdate::Channels(channels));
                    editor = Some(ConfigurationEditor::connect_session(&channel)?);
                    selected = None;
                    replace_draft = true;
                }
                Some(EditorCommand::Inspect(path)) => {
                    editor
                        .as_mut()
                        .ok_or("Open a configuration channel first.")?
                        .observe(&path)?;
                    selected = Some(path);
                    replace_draft = true;
                }
                Some(EditorCommand::Publish(expected, value)) => {
                    editor
                        .as_mut()
                        .ok_or("Open the channel again before applying.")?
                        .publish(&expected, value)?;
                    selected = Some(expected.path);
                    replace_draft = true;
                }
                Some(EditorCommand::Reset {
                    path,
                    recursive,
                    expected,
                }) => {
                    let editor = editor
                        .as_mut()
                        .ok_or("Open the channel again before resetting.")?;
                    if let Err(error) = editor.reset(&path, recursive, &expected) {
                        if let hex_toolkit::settings_editor::EditorError::ResetUncertain {
                            observed: Some(snapshot),
                            ..
                        } = &error
                        {
                            let property = selected
                                .as_deref()
                                .map(|path| editor.observe(path))
                                .transpose()
                                .ok()
                                .flatten();
                            let _ = updates.send(EditorUpdate::View {
                                snapshot: snapshot.clone(),
                                property,
                                replace_draft: false,
                            });
                        }
                        return Err(error.into());
                    }
                    replace_draft = true;
                }
                Some(EditorCommand::Stop) => return Ok(()),
                None => {
                    let Some(editor) = editor.as_mut() else {
                        return Ok(());
                    };
                    if !editor.poll(Duration::ZERO)? {
                        return Ok(());
                    }
                }
            }
            let editor = editor
                .as_mut()
                .ok_or("Open a configuration channel first.")?;
            let snapshot = editor.snapshot()?;
            let property = selected
                .as_deref()
                .map(|path| editor.observe(path))
                .transpose()?;
            let _ = updates.send(EditorUpdate::View {
                snapshot,
                property,
                replace_draft,
            });
            Ok(())
        })();
        if let Err(error) = result {
            let _ = updates.send(EditorUpdate::Error(error.to_string()));
        }
    }
}

struct EditorView {
    snapshot: Option<ChannelSnapshot>,
    edit_snapshot: Option<ChannelSnapshot>,
    property: Option<PropertyObservation>,
    form: Option<Rc<ValueForm>>,
}

fn clear_box(root: &WidgetBox) -> Result<()> {
    for child in OwnedWidget::new(root.clone()).children()? {
        child.widget_state().destroy();
    }
    Ok(())
}

fn populate_properties(
    root: &WidgetBox,
    snapshot: &ChannelSnapshot,
    query: &str,
    sender: &mpsc::SyncSender<EditorCommand>,
    path: &Entry,
    summary: &Label,
) -> Result<()> {
    clear_box(root)?;
    let query = query.to_lowercase();
    let matching: Vec<_> = snapshot
        .properties
        .iter()
        .filter(|(key, value)| {
            format!("{key} {}", value_text(value))
                .to_lowercase()
                .contains(&query)
        })
        .collect();
    summary.set_text(format!(
        "{} of {} matching properties shown; refine the filter for more.",
        matching.len().min(MAX_PROPERTY_ROWS),
        matching.len()
    ))?;
    for (key, value) in matching.into_iter().take(MAX_PROPERTY_ROWS) {
        let preview: String = value_text(value)
            .chars()
            .take(PROPERTY_PREVIEW_CHARACTERS)
            .collect();
        let button = Button::new(format!(
            "{key} · {} · {preview}",
            ValueKind::of(value).name()
        ));
        let sender = sender.clone();
        let path = path.clone();
        let key = key.clone();
        button.connect_clicked(move |_| {
            let _ = path.set_text(&key);
            let _ = sender.try_send(EditorCommand::Inspect(key.clone()));
        })?;
        add(root, OwnedWidget::new(button), false)?;
    }
    Ok(())
}

impl App {
    pub(super) fn configuration_editor(self: &Rc<Self>) -> Result<()> {
        let root = column();
        let channel = Entry::new("xsettings")?;
        channel.widget().set_name(Some("configuration-channel"))?;
        add(
            &root,
            OwnedWidget::new(Label::new("Configuration channel")),
            false,
        )?;
        add(&root, OwnedWidget::new(channel.clone()), false)?;
        let open = Button::new("Open / Reload channel");
        open.widget().set_name(Some("configuration-open-channel"))?;
        add(&root, OwnedWidget::new(open.clone()), false)?;
        let channels = MenuButton::new();
        channels.set_caption("Known channels")?;
        add(&root, OwnedWidget::new(channels.clone()), false)?;
        let search = Entry::new("")?;
        search.widget().set_name(Some("configuration-search"))?;
        add(
            &root,
            OwnedWidget::new(Label::new("Filter properties by name or value")),
            false,
        )?;
        add(&root, OwnedWidget::new(search.clone()), false)?;
        let property_summary = Label::new("");
        add(&root, OwnedWidget::new(property_summary.clone()), false)?;
        let properties = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        add(&root, OwnedWidget::new(properties.clone()), false)?;
        let path = Entry::new("/new-property")?;
        path.widget().set_name(Some("configuration-path"))?;
        add(
            &root,
            OwnedWidget::new(Label::new("Property path (new or existing)")),
            false,
        )?;
        add(&root, OwnedWidget::new(path.clone()), false)?;
        let inspect = Button::new("Load property / Create value");
        inspect
            .widget()
            .set_name(Some("configuration-load-property"))?;
        add(&root, OwnedWidget::new(inspect.clone()), false)?;
        let form = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        add(&root, OwnedWidget::new(form.clone()), false)?;
        let status = Label::new("Loading configuration channels…");
        status.widget().set_name(Some("configuration-status"))?;
        status.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(status.clone()), false)?;
        let apply = Button::new("Apply typed value");
        apply.widget().set_name(Some("configuration-apply"))?;
        apply.widget().set_sensitive(false)?;
        add(&root, OwnedWidget::new(apply.clone()), false)?;
        let recursive = CheckButton::new("Reset this property and all descendants");
        recursive.set_active(false)?;
        add(&root, OwnedWidget::new(recursive.clone()), false)?;
        let reset = Button::new("Reset selected property");
        reset.widget().set_name(Some("configuration-reset"))?;
        add(&root, OwnedWidget::new(reset.clone()), false)?;
        let window = self.dialog(
            &format!("Configuration Editor — {DESKTOP_SESSION_NAME}"),
            &root,
        )?;
        let state = Rc::new(RefCell::new(EditorView {
            snapshot: None,
            edit_snapshot: None,
            property: None,
            form: None,
        }));
        let (sender, requests) = mpsc::sync_channel(MAX_EDITOR_COMMANDS);
        let (updates, receiver) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let completed = self.job_sender.clone();
        self.pending_jobs.set(self.pending_jobs.get() + 1);
        std::thread::spawn(move || {
            editor_worker(requests, updates, stopped);
            let _ = completed.send(Ok(()));
        });
        let send = sender.clone();
        let selected = channel.clone();
        open.connect_clicked(move |_| {
            let _ = selected
                .get_text()
                .map(|channel| send.try_send(EditorCommand::Open(channel)));
        })?;
        let send = sender.clone();
        let selected = path.clone();
        inspect.connect_clicked(move |_| {
            let _ = selected
                .get_text()
                .map(|path| send.try_send(EditorCommand::Inspect(path)));
        })?;
        let draft = state.clone();
        let send = sender.clone();
        let message = status.clone();
        let apply_path = path.clone();
        let apply_channel = channel.clone();
        apply.connect_clicked(move |_| {
            let result = (|| -> Result<()> {
                let draft = draft.borrow();
                let property = draft.property.clone().ok_or("Load a property first.")?;
                if property.path != apply_path.get_text()?
                    || property.channel != apply_channel.get_text()?
                {
                    return Err("Open this channel and load this property before applying.".into());
                }
                let value = draft
                    .form
                    .as_ref()
                    .ok_or("This property has no editable form.")?
                    .read()?;
                send.try_send(EditorCommand::Publish(property, value))?;
                Ok(())
            })();
            if let Err(error) = result {
                let _ = message.set_text(error.to_string());
            }
        })?;
        let draft = state.clone();
        let send = sender.clone();
        let message = status.clone();
        let selected = path.clone();
        let reset_channel = channel.clone();
        reset.connect_clicked(move |_| {
            let result = (|| -> Result<()> {
                let snapshot = draft
                    .borrow()
                    .edit_snapshot
                    .clone()
                    .ok_or("Open a channel first.")?;
                if snapshot.channel != reset_channel.get_text()? {
                    return Err("Open this channel before resetting properties.".into());
                }
                let path = selected.get_text()?;
                send.try_send(EditorCommand::Reset {
                    path,
                    recursive: recursive.is_active(),
                    expected: snapshot,
                })?;
                Ok(())
            })();
            if let Err(error) = result {
                let _ = message.set_text(error.to_string());
            }
        })?;
        let search_state = state.clone();
        let search_properties = properties.clone();
        let search_sender = sender.clone();
        let search_path = path.clone();
        let search_summary = property_summary.clone();
        let search_status = status.clone();
        search.editable().connect_text_changed(move |snapshot| {
            if let Some(current) = search_state.borrow().snapshot.as_ref() {
                if let Err(error) = populate_properties(
                    &search_properties,
                    current,
                    &snapshot.text,
                    &search_sender,
                    &search_path,
                    &search_summary,
                ) {
                    let _ = search_status.set_text(error.to_string());
                }
            }
        });
        let weak = window.downgrade();
        let menus = self.menus.clone();
        let send = sender.clone();
        self.session_application.main_loop().timeout_add(EDITOR_POLL_MS,move || {
            if weak.upgrade().is_none_or(|window|window.widget().is_destroyed()) {stop.store(true,Ordering::Release);let _=send.try_send(EditorCommand::Stop);return false;}
            for update in receiver.try_iter() {
                let result=(||->Result<()> {
                    match update {
                        EditorUpdate::Channels(names)=>{
                            let menu=Menu::new(&menus)?;
                            for name in names {let item=MenuItem::new_with_label(&name)?;let send=send.clone();let selected=channel.clone();item.connect_activate(move |_|{let _=selected.set_text(&name);let _=send.try_send(EditorCommand::Open(name.clone()));});menu.shell().append(&item)?;}
                            menu.widget().show_all()?;channels.set_popup(Some(&menu))?;
                        }
                        EditorUpdate::View {snapshot,property,replace_draft}=>{
                            populate_properties(&properties,&snapshot,&search.get_text()?,&send,&path,&property_summary)?;
                            let mut view=state.borrow_mut();view.snapshot=Some(snapshot);
                            if replace_draft || view.property.is_none() {
                                view.edit_snapshot=view.snapshot.clone();
                                view.property=property.clone();clear_box(&form)?;view.form=None;
                                if let Some(observation)=property {
                                    path.set_text(&observation.path)?;
                                    let value=observation.value.as_ref().cloned().unwrap_or(XfconfValue::String(String::new()));
                                    match ValueForm::new(&menus,&value,0,Rc::new(Cell::new(0)),&status) {
                                        Ok(field)=>{add(&form,OwnedWidget::new(field.root.clone()),false)?;view.form=Some(field);status.set_text(if observation.locked {"This property is locked by policy."}else{"Edit a typed value, then Apply. Reset restores server defaults or removes an override."})?;},Err(error)=>{status.set_text(error.to_string())?;}
                                    }
                                    apply.widget().set_sensitive(!observation.locked && view.form.is_some())?;
                                } else {apply.widget().set_sensitive(false)?;status.set_text("Select a property, or enter a path to create one.")?;}
                            } else if view.property.as_ref().map(|value|&value.value)!=property.as_ref().map(|value|&value.value) {
                                status.set_text("The selected property changed in another client. Reload it before applying; your draft was preserved.")?;
                            }
                        }
                        EditorUpdate::Error(error)=>{status.set_text(format!("{error}\nReload the channel if its service restarted."))?;}
                    }Ok(())
                })();if let Err(error)=result{let _=status.set_text(error.to_string());}
            }
            true
        })?;
        sender.try_send(EditorCommand::Open("xsettings".into()))?;
        Ok(())
    }

    pub(super) fn input_devices(self: &Rc<Self>) -> Result<()> {
        let root = column();
        add(
            &root,
            OwnedWidget::new(Label::new("Input devices and supported capabilities")),
            false,
        )?;
        let explanation = Label::new(
            "This window shows device capabilities. Use Configuration Editor for pointers, keyboards, keyboard-layout and xfce4-keyboard-shortcuts preferences. The explicitly selected Hexface settings daemon applies native policies; the default session still uses xfsettingsd until handoff.",
        );
        explanation.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(explanation), false)?;
        let list = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        add(&root, OwnedWidget::new(list.clone()), false)?;
        let status = Label::new("Loading native XInput inventory…");
        status.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(status.clone()), false)?;
        let reload = Button::new("Refresh devices");
        reload.widget().set_name(Some("input-devices-refresh"))?;
        add(&root, OwnedWidget::new(reload.clone()), false)?;
        let window = self.dialog(&format!("Input Devices — {DESKTOP_SESSION_NAME}"), &root)?;
        let (sender, receiver) = mpsc::channel();
        let busy = Rc::new(Cell::new(false));
        let begin: Rc<dyn Fn()> = {
            let weak = Rc::downgrade(self);
            let busy = busy.clone();
            let display = self.display.get_name().to_owned();
            Rc::new(move || {
                let Some(app) = weak.upgrade() else {
                    return;
                };
                if busy.replace(true) {
                    return;
                }
                app.pending_jobs.set(app.pending_jobs.get() + 1);
                let completed = app.job_sender.clone();
                let sender = sender.clone();
                let display = display.clone();
                std::thread::spawn(move || {
                    let result = DeviceInventory::connect(&display)
                        .and_then(|mut inventory| inventory.refresh())
                        .map_err(|error| error.to_string());
                    let _ = sender.send(result);
                    let _ = completed.send(Ok(()));
                });
            })
        };
        let refresh = begin.clone();
        reload.connect_clicked(move |_| refresh())?;
        let weak = window.downgrade();
        self.session_application.main_loop().timeout_add(EDITOR_POLL_MS, move || {
            if weak.upgrade().is_none_or(|window| closed_window(&window)) {
                return false;
            }
            if let Ok(result) = receiver.try_recv() {
                busy.set(false);
                let render = (|| -> Result<()> {
                    match result {
                        Ok(snapshot) => {
                            clear_box(&list)?;
                            for device in snapshot.devices {
                                let capabilities = &device.capabilities;
                                let tapping = capabilities.tapping.map_or("unavailable", |value| if value { "enabled" } else { "disabled" });
                                let ambiguity = if device.ambiguous_identity { "\nAmbiguous description; session IDs stay unsaved." } else { "" };
                                let mut name = device.name.chars().take(DEVICE_NAME_PREVIEW_CHARACTERS).collect::<String>();
                                if device.name.chars().count() > DEVICE_NAME_PREVIEW_CHARACTERS { name.push('…'); }
                                let label = Label::new(format!(
                                    "{}\n{} · session ID {}\nKeys: {} · buttons: {} · axes: {} relative, {} absolute\nScrolling: {} · touch: {} · tapping: {}{}",
                                    name, device.role.name(), device.id, capabilities.keys,
                                    capabilities.buttons, capabilities.relative_axes, capabilities.absolute_axes,
                                    capabilities.scrolling, capabilities.touch, tapping, ambiguity,
                                ));
                                label.widget().set_tooltip_text(Some(&device.name))?;
                                add(&list, OwnedWidget::new(label), false)?;
                            }
                            status.set_text("Inventory refreshed. No settings were written.\nSession IDs can change after hotplug.")?;
                            list.widget().queue_resize()?;
                            list.widget().queue_draw()?;
                        }
                        Err(error) => status.set_text(error)?,
                    }
                    Ok(())
                })();
                if let Err(error) = render {
                    let _ = status.set_text(error.to_string());
                }
            }
            true
        })?;
        begin();
        Ok(())
    }
}
