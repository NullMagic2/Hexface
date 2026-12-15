//! Desktop semantics for the streamlined toolkit. Records never own widgets.
use hextk::widget::{
    WeakWidgetState, WidgetError, WidgetParentCapture, WidgetParentEpochError, WidgetState,
    WidgetStateFlags,
};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AccessibleRole(pub i32);
impl AccessibleRole {
    pub const PAGE_TAB: Self = Self(36);
    pub const TOGGLE_BUTTON: Self = Self(61);
    pub const LINK: Self = Self(86);
    pub const PUSH_BUTTON: Self = Self(42);
    pub const STATUSBAR: Self = Self(53);
    pub const ICON: Self = Self(25);
    pub const LAYERED_PANE: Self = Self(29);
    fn of(widget: &WidgetState) -> Self {
        let class = widget.style_class().get_type_name();
        match class.trim_start_matches("Gtk") {
            "Label" => Self(28),
            "Entry" => Self(77),
            "CheckButton" => Self(7),
            "Button" => Self::PUSH_BUTTON,
            "Window" => Self(22),
            "Dialog" | "MessageDialog" => Self(16),
            "MenuItem" | "ImageMenuItem" => Self(34),
            "ScrolledWindow" => Self(48),
            _ => Self(38),
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AccessibleRelationType {
    LabelFor,
    LabelledBy,
}
struct Record {
    id: accesskit::NodeId,
    installed: Cell<bool>,
    owner: WeakWidgetState,
    role: Cell<AccessibleRole>,
    name: RefCell<Option<String>>,
    description: RefCell<Option<String>>,
    active: RefCell<Option<Weak<Record>>>,
    links: RefCell<Vec<(AccessibleRelationType, Weak<Record>)>>,
}
#[derive(Clone)]
pub struct Accessible(Rc<Record>);
thread_local! {
    static NODES:RefCell<Vec<Accessible>>=const {RefCell::new(Vec::new())};
}
pub trait WidgetAccessibility {
    fn desktop_accessible(&self) -> Result<Accessible, WidgetError>;
    fn peek_desktop_accessible(&self) -> Option<Accessible>;
}
impl WidgetAccessibility for WidgetState {
    fn peek_desktop_accessible(&self) -> Option<Accessible> {
        let key = WidgetParentCapture::capture(self);
        NODES.with(|all| {
            let mut all = all.borrow_mut();
            all.retain(|n| !n.is_defunct());
            all.iter()
                .find(|n| {
                    n.0.owner.upgrade().is_some_and(|w| {
                        matches!(
                            key.check(&w),
                            Ok(()) | Err(WidgetParentEpochError::Reparented)
                        )
                    })
                })
                .cloned()
        })
    }
    fn desktop_accessible(&self) -> Result<Accessible, WidgetError> {
        if self.is_destroyed() {
            return Err(WidgetError::Destroyed);
        }
        if let Some(n) = self.peek_desktop_accessible() {
            return Ok(n);
        }
        let n = Accessible(Rc::new(Record {
            id: next_id(),
            installed: Cell::new(false),
            owner: self.downgrade(),
            role: Cell::new(AccessibleRole::of(self)),
            name: RefCell::default(),
            description: RefCell::default(),
            active: Default::default(),
            links: RefCell::default(),
        }));
        NODES.with(|all| all.borrow_mut().push(n.clone()));
        Ok(n)
    }
}
impl Accessible {
    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    pub fn notify_active_descendant(&self, child: Option<&Self>) {
        self.0.active.replace(child.map(|c| Rc::downgrade(&c.0)));
    }
    pub fn set_name(&self, value: Option<&str>) {
        self.0.name.replace(value.map(str::to_owned));
    }
    pub fn set_description(&self, value: Option<&str>) {
        self.0.description.replace(value.map(str::to_owned));
    }
    pub fn get_description(&self) -> Option<String> {
        self.0.description.borrow().clone()
    }
    pub fn get_name(&self) -> Option<String> {
        self.explicit_name()
            .or_else(|| self.0.owner.upgrade()?.get_tooltip_text())
    }
    pub fn explicit_name(&self) -> Option<String> {
        self.0.name.borrow().clone()
    }
    pub fn get_role(&self) -> AccessibleRole {
        self.0.role.get()
    }
    pub fn set_role(&self, value: AccessibleRole) {
        self.0.role.set(value)
    }
    pub fn is_defunct(&self) -> bool {
        self.0.owner.upgrade().is_none_or(|w| w.is_destroyed())
    }
    pub fn is_selected(&self) -> Result<bool, WidgetError> {
        let w = self
            .0
            .owner
            .upgrade()
            .filter(|w| !w.is_destroyed())
            .ok_or(WidgetError::Destroyed)?;
        Ok(w.get_state_flags().contains(WidgetStateFlags::SELECTED))
    }
    pub fn add_relationship(&self, kind: AccessibleRelationType, target: &Self) {
        let mut links = self.0.links.borrow_mut();
        let other = Rc::downgrade(&target.0);
        links.retain(|(_, w)| w.strong_count() != 0);
        if !links.iter().any(|(k, w)| *k == kind && w.ptr_eq(&other)) {
            links.push((kind, other));
        }
    }
    pub fn relation_targets(&self, kind: AccessibleRelationType) -> Vec<Self> {
        self.0
            .links
            .borrow()
            .iter()
            .filter(|(k, _)| *k == kind)
            .filter_map(|(_, w)| w.upgrade().map(Self))
            .filter(|n| !n.is_defunct())
            .collect()
    }
}

use accesskit::{Action, ActionRequest, Node, NodeId, Role, Tree, TreeId, TreeUpdate};
use hextk::Window;
fn next_id() -> NodeId {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NodeId(NEXT.fetch_add(1, Ordering::Relaxed))
}

fn controls(window: &Window) -> Vec<(Accessible, WidgetState)> {
    let root = WidgetParentCapture::capture(&window.widget());
    NODES.with(|nodes| {
        nodes
            .borrow()
            .iter()
            .filter_map(|node| {
                let w = node.0.owner.upgrade()?;
                if w.is_destroyed()
                    || root.check(&w).is_ok()
                    || root.check(&w.get_toplevel().ok()?).is_err()
                {
                    return None;
                }
                if !w.is_effectively_visible() {
                    return None;
                }
                Some((node.clone(), w))
            })
            .collect()
    })
}

/// The adapter requests a snapshot on the main thread, after layout and focus settle.
pub fn snapshot(window: &Window) -> TreeUpdate {
    let mut root = Node::new(Role::Window);
    let mut focus = NodeId(0);
    if let Some(title) = window.title() {
        root.set_label(title.as_ref());
    }
    // Discover ordinary controls as well as explicitly named desktop widgets.
    // Rebuild from the current children so removed proxies cannot retain focus.
    let mut pending: Vec<_> = window.child().into_iter().collect();
    while let Some(object) = pending.pop() {
        let w = object.widget_state();
        if !w.is_effectively_visible() {
            continue;
        }
        if w.can_focus() && w.peek_desktop_accessible().is_none() {
            let caption = object
                .downcast_ref::<hextk::Button>()
                .map(hextk::Button::label)
                .or_else(|| {
                    object
                        .downcast_ref::<hextk::CheckButton>()
                        .map(hextk::CheckButton::label)
                });
            if let Ok(item) = w.desktop_accessible() {
                item.set_name(caption.as_deref());
            }
        }
        if let Ok(children) = object.all_children() {
            pending.extend(children.into_iter().rev());
        }
    }
    let live = controls(window);
    let ids: Vec<_> = live.iter().map(|(n, _)| n.0.id).collect();
    root.set_children(ids.clone());
    let mut nodes = vec![(NodeId(0), root)];
    for (n, w) in live {
        let role = match n.get_role().0 {
            36 => Role::Tab,
            42 | 61 => Role::Button,
            28 => Role::Label,
            7 => Role::CheckBox,
            77 => Role::TextInput,
            86 => Role::Link,
            25 => Role::Image,
            34 => Role::MenuItem,
            53 => Role::Status,
            _ => Role::Group,
        };
        let mut item = Node::new(role);
        if let Some(label) = n.get_name() {
            item.set_label(label);
        }
        if let Some(desc) = n.get_description() {
            item.set_description(desc);
        }
        let labels: Vec<_> = n
            .relation_targets(AccessibleRelationType::LabelledBy)
            .into_iter()
            .map(|a| a.0.id)
            .filter(|id| ids.contains(id))
            .collect();
        if !labels.is_empty() {
            item.set_labelled_by(labels);
        }
        if !w.is_effectively_sensitive() {
            item.set_disabled();
        }
        if w.can_focus() {
            item.add_action(Action::Focus);
        }
        if matches!(
            role,
            Role::Button | Role::CheckBox | Role::MenuItem | Role::Link
        ) {
            item.add_action(Action::Click);
        }
        if w.is_focus() {
            focus =
                n.0.active
                    .borrow()
                    .as_ref()
                    .and_then(Weak::upgrade)
                    .map(|r| r.id)
                    .filter(|id| ids.contains(id))
                    .unwrap_or(n.0.id);
        }
        if let Some(object) = w.owned_body() {
            if let Some(check) = object.downcast_ref::<hextk::CheckButton>() {
                item.set_toggled(if check.is_active() {
                    accesskit::Toggled::True
                } else {
                    accesskit::Toggled::False
                });
            }
        }
        if n.is_selected().unwrap_or(false) {
            item.set_selected(true);
        }
        if let Ok(Some((x, y))) = w.translate_coordinates(&window.widget(), 0, 0) {
            item.set_bounds(accesskit::Rect::new(
                x as f64,
                y as f64,
                x as f64 + w.allocated_width() as f64,
                y as f64 + w.allocated_height() as f64,
            ));
        }
        nodes.push((n.0.id, item));
    }
    TreeUpdate {
        nodes,
        tree: Some(Tree::new(NodeId(0))),
        tree_id: TreeId::ROOT,
        focus,
    }
}
struct Activation;
impl accesskit::ActivationHandler for Activation {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        None
    }
}
impl accesskit::DeactivationHandler for Activation {
    fn deactivate_accessibility(&mut self) {}
}
struct Requests(std::sync::mpsc::Sender<ActionRequest>);
impl accesskit::ActionHandler for Requests {
    fn do_action(&mut self, request: ActionRequest) {
        let _ = self.0.send(request);
    }
}
pub fn install(main: &hextk::MainLoop, window: &Window) -> super::Result<()> {
    let record = window.widget().desktop_accessible()?;
    if record.0.installed.get() {
        return Ok(());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let mut adapter = accesskit_unix::Adapter::new(Activation, Requests(tx), Activation);
    let weak = window.downgrade();
    main.timeout_add(80, move || {
        let Some(win) = weak.upgrade().filter(|w| !w.widget().is_destroyed()) else {
            return false;
        };
        for req in rx.try_iter().take(32) {
            if req.target_tree != TreeId::ROOT {
                continue;
            }
            if let Some((_, w)) = controls(&win)
                .into_iter()
                .find(|(n, w)| n.0.id == req.target_node && w.is_effectively_sensitive())
            {
                match req.action {
                    Action::Focus => {
                        let _ = w.grab_focus();
                    }
                    Action::Click => {
                        // WidgetState::activate can defer a button click to a
                        // native animation. Dispatch the same class action directly.
                        if let Some(body) = w.owned_body() {
                            if let Some(button) = body.downcast_ref::<hextk::Button>() {
                                let _ = button.clicked();
                            } else if let Some(check) = body.downcast_ref::<hextk::CheckButton>() {
                                let _ = check.set_active(!check.is_active());
                            } else if let Some(proxy) =
                                body.downcast_ref::<hextk::action::ActionProxy>()
                            {
                                let _ = proxy.activate();
                            } else if let Some(label) = body.downcast_ref::<hextk::Label>() {
                                let _ = label.activate_current_link();
                            } else {
                                let _ = w.activate();
                            }
                        } else {
                            let _ = w.activate();
                        }
                    }
                    _ => {}
                }
            }
        }
        adapter.update_window_focus_state(win.is_active());
        adapter.update_if_active(|| snapshot(&win));
        true
    })?;
    record.0.installed.set(true);
    Ok(())
}
