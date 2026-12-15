//! Expose native HexTk accessible objects to the desktop AT-SPI transport.
pub use hextk::accessibility::{Accessible, AccessibleRelationType, AccessibleRole};
use hextk::{accessibility::WeakAccessible, widget::WidgetState};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use accesskit::{Action, ActionRequest, Node, NodeId, Role, Tree, TreeId, TreeUpdate};
use hextk::Window;
fn next_id() -> NodeId {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NodeId(NEXT.fetch_add(1, Ordering::Relaxed))
}

// HexTk owns role, labels, relations and lifetime. Keep only adapter state
// across snapshots so a queued action cannot target a replacement widget.
struct Record {
    id: NodeId,
    owner: WeakAccessible,
    installed: Cell<bool>,
    active: RefCell<Option<WeakAccessible>>,
}
thread_local! {
    static NODES: RefCell<Vec<Rc<Record>>> = const {RefCell::new(Vec::new())};
}
fn record(a: &Accessible) -> Rc<Record> {
    NODES.with(|nodes| {
        let mut nodes = nodes.borrow_mut();
        if let Some(found) = nodes
            .iter()
            .find(|n| n.owner.upgrade().is_some_and(|other| a.same_object(&other)))
        {
            return found.clone();
        }
        let entry = Rc::new(Record {
            id: next_id(),
            owner: a.downgrade(),
            installed: Cell::new(false),
            active: RefCell::default(),
        });
        let weak = Rc::downgrade(&entry);
        a.connect_active_descendant_changed(move |event| {
            if let Some(entry) = weak.upgrade() {
                entry
                    .active
                    .replace(event.descendant.as_ref().map(Accessible::downgrade));
            }
        });
        nodes.push(entry.clone());
        entry
    })
}

fn controls(window: &Window) -> Vec<(Rc<Record>, Accessible, WidgetState)> {
    NODES.with(|nodes| {
        nodes
            .borrow_mut()
            .retain(|n| n.owner.upgrade().is_some_and(|a| !a.is_defunct()))
    });
    let mut live = Vec::new();
    let mut pending: Vec<_> = window.child().into_iter().collect();
    while let Some(object) = pending.pop() {
        let w = object.widget_state();
        if w.is_destroyed() || !w.is_effectively_visible() {
            continue;
        }
        let accessible = if w.can_focus() {
            w.get_accessible().ok()
        } else {
            w.peek_accessible()
        };
        if let Some(a) = accessible.filter(|a| !a.is_defunct()) {
            live.push((record(&a), a, w));
        }
        if let Ok(children) = object.all_children() {
            pending.extend(children.into_iter().rev());
        }
    }
    live
}

/// The adapter requests a snapshot on the main thread, after layout and focus settle.
pub fn snapshot(window: &Window) -> TreeUpdate {
    let mut root = Node::new(Role::Window);
    let mut focus = NodeId(0);
    if let Some(title) = window.title() {
        root.set_label(title.as_ref());
    }
    let live = controls(window);
    let ids: Vec<_> = live.iter().map(|(r, _, _)| r.id).collect();
    root.set_children(ids.clone());
    let mut nodes = vec![(NodeId(0), root)];
    for (r, n, w) in live {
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
            // Some HexTk classes only set a generic accessible role.
            _ => match w.style_class().get_type_name().trim_start_matches("Gtk") {
                "Label" => Role::Label,
                "Entry" | "SearchEntry" => Role::TextInput,
                "SpinButton" => Role::SpinButton,
                "CheckButton" => Role::CheckBox,
                "Button" | "ToggleButton" | "ToolButton" | "MenuButton" => Role::Button,
                "MenuItem" | "ImageMenuItem" => Role::MenuItem,
                "ListBox" => Role::ListBox,
                "ListBoxRow" => Role::ListBoxOption,
                _ => Role::Group,
            },
        };
        let mut item = Node::new(role);
        if let Some(label) = n
            .get_name()
            .or_else(|| {
                let body = w.owned_body()?;
                body.downcast_ref::<hextk::Button>()
                    .map(hextk::Button::label)
                    .or_else(|| {
                        body.downcast_ref::<hextk::CheckButton>()
                            .map(hextk::CheckButton::label)
                    })
            })
            .or_else(|| w.get_tooltip_text())
        {
            item.set_label(label);
        }
        if let Some(desc) = n.get_description() {
            item.set_description(desc);
        }
        let labels: Vec<_> = n
            .relation_targets(AccessibleRelationType::LabelledBy)
            .into_iter()
            .filter(|a| !a.is_defunct())
            .map(|a| record(&a).id)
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
            focus = r
                .active
                .borrow()
                .as_ref()
                .and_then(WeakAccessible::upgrade)
                .map(|a| record(&a).id)
                .filter(|id| ids.contains(id))
                .unwrap_or(r.id);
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
        nodes.push((r.id, item));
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
    let record = record(&window.widget().get_accessible()?);
    if record.installed.get() {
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
            if let Some((_, _, w)) = controls(&win)
                .into_iter()
                .find(|(r, _, w)| r.id == req.target_node && w.is_effectively_sensitive())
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
                            } else if let Some(tool) =
                                body.downcast_ref::<hextk::tool_item::ToolButton>()
                            {
                                let _ = tool.clicked();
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
    record.installed.set(true);
    Ok(())
}
