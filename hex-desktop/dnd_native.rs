//! Installed-SDK XDND adapter. One incoming receipt owns data, chooser and completion.
use super::{
    dnd::{self, Action, Destination, Qualified},
    drop_io::{self, Reply, Stage},
    icon_grid::{Area, Grid, Placement},
    icon_metadata::Item,
    icon_viewport::Viewport,
};
use crate::{
    application::ApplicationRuntime,
    gdk_desktop::GdkNativeDisplay,
    gdk_drag::{GdkDropContext, GdkDropPhase},
    menu::{Menu, MenuEnvironment, MenuItem},
    selection_data::{
        SelectionFormat, SelectionTarget, SelectionTargetEntry, SelectionTargetFlags,
    },
    widget::{WeakWidgetState, WidgetDragDataContext, WidgetState},
    x11::*,
    x11_worker::{X11Operation as Op, X11OperationResult as R},
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    io,
    path::PathBuf,
    rc::Rc,
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};
fn bad(e: impl ToString) -> io::Error {
    io::Error::other(e.to_string())
}
#[derive(Clone)]
pub(super) struct CellIcon {
    pub item: Item,
    pub placement: Placement,
}
#[derive(Clone)]
pub(super) struct Output {
    pub grid: Grid,
    pub offset: [i32; 2],
    pub icons: Vec<CellIcon>,
}
#[derive(Clone, Default)]
pub(super) struct Scene {
    pub mode: u8,
    pub blocked: bool,
    pub editor_active: bool,
    pub directory: PathBuf,
    pub outputs: BTreeMap<String, Output>,
    pub service: bool,
    pub owner: Option<String>,
    pub icon_size: i32,
}
#[derive(Clone)]
struct Source {
    context: crate::widget::WidgetDragContext,
    output: String,
    anchor: u64,
    icons: Vec<CellIcon>,
    token: String,
    mode: u8,
    grab: [f64; 2],
}
struct Prepared {
    output: String,
    anchor: u64,
    icons: Vec<CellIcon>,
    token: String,
    mode: u8,
    /// Where the pointer holds the anchor's cell.
    grab: [f64; 2],
}
#[derive(Clone, PartialEq, Eq)]
struct Target {
    destination: Destination,
    id: Option<u64>,
    uri: String,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Read {
    Actions,
    Authorize,
    Uris,
    Name,
    Xds,
    Bytes,
    Internal,
    Url,
}
enum Event {
    Data(u64, Read, io::Result<Vec<u8>>),
    Choice(u64, Option<Action>),
}
#[derive(Clone, Copy, Debug)]
enum Job {
    Inspect,
    Prepare,
    Transfer,
    Save,
}
struct Incoming {
    id: u64,
    context: GdkDropContext,
    widget: WeakWidgetState,
    output: String,
    point: [f64; 2],
    target: Option<Target>,
    time: u32,
    format: Read,
    dropped: bool,
    reading: bool,
    task: Option<crate::context::TaskId>,
    uris: Option<Vec<String>>,
    plan: Option<Qualified>,
    offered: Vec<Action>,
    pending_action: Option<Action>,
    retired: bool,
    stage: Option<Stage>,
    job: Option<(Job, Receiver<io::Result<Reply>>)>,
    choice: bool,
    dismiss_due: Option<Instant>,
    started: Instant,
    position_pending: bool,
    editor_pending: bool,
    delegated: bool,
}
pub(super) struct UrlDrop {
    pub ticket: u64,
    pub output: String,
    pub directory: PathBuf,
    pub point: [f64; 2],
    pub value: super::launcher::Url,
}
pub(super) struct MoveDrop {
    pub ticket: u64,
    pub output: String,
    pub origin: String,
    pub icons: Vec<CellIcon>,
    pub cells: BTreeMap<u64, super::icon_grid::Cell>,
    pub mode: u8,
}
struct Hub {
    runtime: ApplicationRuntime,
    display: GdkNativeDisplay,
    scene: Scene,
    source: Option<Source>,
    starting: bool,
    prepared: Option<Prepared>,
    source_task: Option<crate::context::TaskId>,
    incoming: Option<Incoming>,
    active: u64,
    events: Rc<RefCell<VecDeque<Event>>>,
    moves: Vec<MoveDrop>,
    urls: Vec<UrlDrop>,
    worker: drop_io::Worker,
    menu: Option<Menu>,
    errors: Vec<String>,
    outcomes: VecDeque<serde_json::Value>,
}
#[derive(Clone)]
pub(super) struct Runtime(Rc<RefCell<Hub>>);
fn targets() -> Vec<SelectionTargetEntry> {
    [dnd::INTERNAL, dnd::URI, dnd::URL, dnd::XDS, dnd::STREAM]
        .iter()
        .enumerate()
        .map(|(i, t)| {
            SelectionTargetEntry::new(
                t,
                if *t == dnd::INTERNAL {
                    SelectionTargetFlags::new(SelectionTargetFlags::SAME_APP).unwrap()
                } else {
                    SelectionTargetFlags::default()
                },
                i as u32,
            )
            .unwrap()
        })
        .collect()
}
fn all_actions() -> crate::gdk_drag::GdkDragActions {
    crate::gdk_drag::GdkDragActions::new(
        [
            Action::Copy,
            Action::Move,
            Action::Link,
            Action::Ask,
            Action::Private,
        ]
        .map(Action::native),
    )
}
fn local(source: &Option<Source>, drop: &GdkDropContext) -> bool {
    source
        .as_ref()
        .map(|s| s.context.clone())
        .zip(drop.local_source())
        .is_some_and(|(s, d)| s.native().same_context(&d))
}
fn icon(i: &CellIcon) -> dnd::Icon {
    dnd::Icon {
        id: i.item.id,
        key: i.item.position_key().into(),
        uri: i.item.uri.clone(),
        cell: i.placement.cell,
        page: i.placement.page,
    }
}
fn same(a: &CellIcon, b: &CellIcon) -> bool {
    a.item.id == b.item.id
        && a.item.uri == b.item.uri
        && a.item.stamp == b.item.stamp
        && a.item.target_stamp == b.item.target_stamp
        && a.placement.cell == b.placement.cell
        && a.placement.page == b.placement.page
        && a.placement.bounds == b.placement.bounds
}
/// Shows the dragged icons themselves under the pointer, just where they were held.
fn show_picture(
    h: &Hub,
    context: &crate::widget::WidgetDragContext,
    p: &Prepared,
) -> super::Result<()> {
    let theme = h.runtime.window_environment().icon_theme();
    let held = p
        .icons
        .iter()
        .find(|i| i.item.id == p.anchor)
        .ok_or("Drag anchor retired")?
        .placement
        .bounds;
    let shown: Vec<_> = p
        .icons
        .iter()
        .filter(|i| {
            let b = i.placement.bounds;
            dnd::pictured([held.x, held.y], [b.x, b.y])
        })
        .collect();
    let left = shown.iter().map(|i| i.placement.bounds.x).min();
    let top = shown.iter().map(|i| i.placement.bounds.y).min();
    let [left, top] = [left.unwrap_or(held.x), top.unwrap_or(held.y)];
    let far = |b: Area| [b.x - left + b.width as i32, b.y - top + b.height as i32];
    let mut size = [0, 0];
    let sheet = crate::Fixed::new();
    for icon in shown {
        let (item, bounds) = (&icon.item, icon.placement.bounds);
        let (cell, _, _) = super::caption::icon_cell_widget(
            &theme,
            &item.icons,
            if item.directory {
                "folder"
            } else {
                "text-x-generic"
            },
            item.custom.as_ref(),
            &item.emblems,
            &item.label,
            h.scene.icon_size,
            [bounds.width as i32, bounds.height as i32],
        )?;
        sheet.put(
            &crate::OwnedWidget::new(cell),
            bounds.x - left,
            bounds.y - top,
        )?;
        let far = far(bounds);
        size = [size[0].max(far[0]), size[1].max(far[1])];
    }
    let layer = crate::OffscreenWindow::new()?;
    layer.set_child(Some(&crate::OwnedWidget::new(sheet)))?;
    layer.widget().show_all()?;
    let scale = context
        .source_widget()
        .ok_or("Drag source retired")?
        .get_scale_factor()?;
    layer.render_at_scale(scale)?;
    let pixels = layer.get_pixbuf()?.ok_or("Empty drag picture")?;
    let logical = crate::geometry::PixelDimensions::new(size[0] as u32, size[1] as u32)?;
    layer.widget().destroy();
    let image = crate::image::Image::new_from_scaled_pixels(pixels, logical)?;
    let hotspot = [
        p.grab[0] + f64::from(held.x - left),
        p.grab[1] + f64::from(held.y - top),
    ];
    context.set_icon(&image, (hotspot[0] as i16, hotspot[1] as i16))?;
    Ok(())
}

impl Scene {
    fn target(&self, output: &str, p: [f64; 2]) -> Option<Target> {
        let o = self.outputs.get(output)?;
        let point = [
            p[0] - f64::from(o.grid.area.x) + f64::from(o.offset[0]),
            p[1] - f64::from(o.grid.area.y) + f64::from(o.offset[1]),
        ];
        if let Some(i) = o.icons.iter().find(|i| {
            let b = i.placement.bounds;
            point[0] >= f64::from(b.x)
                && point[1] >= f64::from(b.y)
                && point[0] < f64::from(b.x) + f64::from(b.width)
                && point[1] < f64::from(b.y) + f64::from(b.height)
        }) {
            let destination = if i.item.uri == "trash:///" {
                Destination::Trash
            } else if i.item.directory {
                Destination::Directory(i.item.path.clone()?)
            } else {
                Destination::Executable(i.item.path.clone()?)
            };
            Some(Target {
                destination,
                id: Some(i.item.id),
                uri: i.item.uri.clone(),
            })
        } else {
            Some(Target {
                destination: Destination::Directory(self.directory.clone()),
                id: None,
                uri: super::policy::file_uri(&self.directory).ok()?,
            })
        }
    }
    fn source_current(&self, s: &Source) -> bool {
        self.mode == s.mode
            && self
                .outputs
                .get(&s.output)
                .is_some_and(|o| s.icons.iter().all(|a| o.icons.iter().any(|b| same(a, b))))
    }
    fn placement(
        &self,
        s: &Source,
        output: &str,
        p: [f64; 2],
    ) -> io::Result<BTreeMap<u64, super::icon_grid::Cell>> {
        if !self.source_current(s) {
            return Err(bad("Dragged identities/layout retired"));
        }
        let o = self
            .outputs
            .get(output)
            .ok_or_else(|| bad("Drop output retired"))?;
        if s.icons
            .iter()
            .any(|i| i.item.assigned.as_ref().is_some_and(|a| a != output))
        {
            return Err(bad("An explicit monitor hint pins this icon"));
        }
        let corner = [0, 1].map(|i| (p[i] - s.grab[i]).round() as i32 + o.offset[i]);
        dnd::placement(
            &s.icons.iter().map(icon).collect::<Vec<_>>(),
            s.anchor,
            &o.grid,
            corner,
            &o.icons.iter().map(icon).collect::<Vec<_>>(),
        )
    }
}
impl Runtime {
    pub fn new(runtime: &ApplicationRuntime, display: &GdkNativeDisplay) -> Self {
        Self(Rc::new(RefCell::new(Hub {
            runtime: runtime.clone(),
            display: display.clone(),
            scene: Scene::default(),
            source: None,
            starting: false,
            prepared: None,
            source_task: None,
            incoming: None,
            active: 0,
            events: Rc::new(RefCell::new(VecDeque::new())),
            moves: vec![],
            urls: vec![],
            worker: drop_io::Worker::new(),
            menu: None,
            errors: vec![],
            outcomes: VecDeque::new(),
        })))
    }
    pub fn refresh(&self, scene: Scene) {
        self.0.borrow_mut().scene = scene;
        let invalid = {
            let h = self.0.borrow();
            h.incoming
                .as_ref()
                .is_some_and(|i| !i.retired && !Self::current(&h, i))
        };
        if invalid {
            self.cancel("Drop target/output changed");
        }
    }
    fn current(h: &Hub, i: &Incoming) -> bool {
        !h.scene.blocked
            && h.active == i.id
            && h.scene.mode != 0
            && h.scene.outputs.contains_key(&i.output)
            && match &i.target {
                Some(t) => {
                    h.scene.mode == 2 && h.scene.target(&i.output, i.point).as_ref() == Some(t)
                }
                None => {
                    i.position_pending
                        || (local(&h.source, &i.context)
                            && h.source.as_ref().is_some_and(|s| h.scene.source_current(s)))
                }
            }
    }
    pub fn bind_view(
        &self,
        output: &str,
        widget: &WidgetState,
        viewport: &Viewport,
    ) -> super::Result<()> {
        let this = self.clone();
        let output_name = output.to_string();
        let viewport = viewport.clone();
        let weak_widget = widget.downgrade();
        widget.connect_specific_event(crate::widget::WidgetEventKind::Motion, move |e| {
            let Some(id) = viewport
                .drag_candidate()
                .and_then(|s| s.parse::<u64>().ok())
            else {
                return false;
            };
            let mut h = this.0.borrow_mut();
            if h.starting || h.source.is_some() || h.scene.mode == 0 {
                return false;
            }
            let Some(output) = h.scene.outputs.get(&output_name) else {
                return false;
            };
            let ids = viewport.selected();
            let icons = output
                .icons
                .iter()
                .filter(|i| ids.contains(&i.item.id.to_string()))
                .cloned()
                .collect::<Vec<_>>();
            if icons.is_empty() {
                return false;
            }
            let Some(widget) = weak_widget.upgrade() else {
                return false;
            };
            let Some(held) = icons.iter().find(|i| i.item.id == id) else {
                return false;
            };
            let Some(pressed) = viewport.pressed_at() else {
                return false;
            };
            let bounds = held.placement.bounds;
            let grab = [
                pressed[0] + f64::from(output.offset[0] - output.grid.area.x - bounds.x),
                pressed[1] + f64::from(output.offset[1] - output.grid.area.y - bounds.y),
            ];
            let mode = h.scene.mode;
            h.starting = true;
            let token = format!("{}:{}:{}", std::process::id(), id, h.active);
            h.prepared = Some(Prepared {
                output: output_name.clone(),
                anchor: id,
                icons,
                token,
                mode,
                grab,
            });
            let shared = this.0.clone();
            let event = e.event.clone();
            let runtime = h.runtime.clone();
            drop(h);
            viewport.prepare_drag(&id.to_string());
            let task = runtime.context().spawn_local(async move {
                let list = crate::selection_data::SharedTargetList::new(
                    &targets()[..if mode == 1 { 1 } else { 2 }],
                );
                let actions = crate::gdk_drag::GdkDragActions::new(if mode == 1 {
                    vec![Action::Move.native()]
                } else {
                    vec![
                        Action::Copy.native(),
                        Action::Move.native(),
                        Action::Link.native(),
                    ]
                });
                match widget
                    .drag_begin_with_coordinates(Some(&list), actions, 1, Some(&event), -1, -1)
                    .await
                {
                    Ok(context) => {
                        let mut h = shared.borrow_mut();
                        h.starting = false;
                        h.source_task = None;

                        if h.source.is_none() {
                            context.native().request_managed_cancel(
                                crate::gdk_drag::GdkDragCancelReason::User,
                                0,
                            );
                        }
                    }
                    Err(error) => {
                        let mut h = shared.borrow_mut();
                        h.starting = false;
                        h.source_task = None;
                        h.prepared = None;
                        h.errors.push(error.to_string());
                    }
                }
            });
            this.0.borrow_mut().source_task = Some(task);
            true
        })?;
        let this = self.clone();
        widget.connect_drag_begin(move |e| {
            let mut h = this.0.borrow_mut();

            if let Some(p) = h.prepared.take() {
                // Without its own picture the drag still works with the toolkit's.
                if let Err(error) = show_picture(&h, &e.context, &p) {
                    h.errors.push(error.to_string());
                }
                h.source = Some(Source {
                    context: e.context.clone(),
                    output: p.output,
                    anchor: p.anchor,
                    icons: p.icons,
                    token: p.token,
                    mode: p.mode,
                    grab: p.grab,
                });
            }
        })?;
        let this = self.clone();
        widget.connect_drag_failed(false, move |e| {
            if e.result != crate::widget::WidgetDragResult::UserCancelled {
                this.0
                    .borrow_mut()
                    .errors
                    .push(format!("Native drag failed: {:?}", e.result));
            }
            false
        })?;
        let this = self.clone();
        widget.connect_drag_data_get(move |e| {
            let h = this.0.borrow();
            let Some(s) = h.source.as_ref().filter(|s| {
                s.context.native().same_context(e.event.context.native())
                    && h.scene.source_current(s)
            }) else {
                return;
            };
            let Ok(mut data) = e.data() else { return };
            let bytes = match data.target().name() {
                dnd::INTERNAL => s.token.as_bytes().to_vec(),
                dnd::URI if s.mode == 2 => s
                    .icons
                    .iter()
                    .map(|i| format!("{}\r\n", i.item.uri))
                    .collect::<String>()
                    .into_bytes(),
                _ => return,
            };
            if bytes.len() > dnd::MAX_BYTES {
                return;
            }
            data.set(data.target().clone(), SelectionFormat::Bits8, &bytes);
            let _ = e.set_data(data);
        })?;
        let this = self.clone();
        widget.connect_drag_end(move |e| {
            let mut h = this.0.borrow_mut();

            if h.source
                .as_ref()
                .map(|s| s.context.clone())
                .is_some_and(|c| c.native().same_context(e.context.native()))
            {
                h.source = None;
            }
        })?;
        widget.drag_dest_set(
            crate::widget::WidgetDragDefaults::new(0)?,
            Some(&targets()),
            all_actions(),
        )?;
        widget.drag_dest_set_track_motion(true)?;
        let this = self.clone();
        let name = output.to_string();
        widget.connect_drag_motion(false, move |e| this.receive(&name, e, false))?;
        let this = self.clone();
        let name = output.to_string();
        widget.connect_drag_drop(false, move |e| this.receive(&name, e, true))?;
        let this = self.clone();
        widget.connect_drag_leave(false,move|e|{let cancel={let h=this.0.borrow();matches!(&e.context,WidgetDragDataContext::Destination(c)if h.incoming.as_ref().is_some_and(|i|i.context.same_context(c)&&!i.dropped&&c.observation().phase!=crate::gdk_drag::GdkDropPhase::Dropped))};if cancel{this.leave();}})?;
        Ok(())
    }
    fn receive(
        &self,
        output: &str,
        event: &crate::widget::WidgetDragDestinationEvent,
        dropped: bool,
    ) -> bool {
        let WidgetDragDataContext::Destination(context) = &event.context else {
            return false;
        };
        let mut h = self.0.borrow_mut();
        if h.scene.blocked
            || h.scene.editor_active
            || h.scene.mode == 0
            || !h.scene.outputs.contains_key(output)
        {
            let c = context.clone();
            let display = h.display.clone();
            let time = event.time;
            h.runtime.context().spawn_local(async move {
                if dropped {
                    let _ = finish(&display, &c, false, None, time).await;
                } else {
                    let _ = c.drag_status(None, time).await;
                }
            });
            return true;
        }
        if h.incoming.as_ref().is_some_and(|i| i.retired) {
            return false;
        }
        let is_local = local(&h.source, context);

        let p = [event.position.x, event.position.y];
        let target = h.scene.target(output, p);
        let internal = is_local
            && h.source.as_ref().is_some_and(|s| {
                target.as_ref().is_none_or(|t| {
                    t.id.is_none()
                        || s.icons.iter().any(|i| Some(i.item.id) == t.id)
                        || matches!(&t.destination, Destination::Executable(p) if !dnd::launches(p))
                }) || h.scene.mode == 1
            });
        let names = context
            .list_targets()
            .iter()
            .map(|a| a.name().to_string())
            .collect::<Vec<_>>();
        let format = if internal {
            Read::Internal
        } else if names.iter().any(|t| t == dnd::URL) {
            Read::Url
        } else if names.iter().any(|t| t == dnd::URI) {
            Read::Uris
        } else if names.iter().any(|t| t == dnd::XDS) {
            Read::Name
        } else if names.iter().any(|t| t == dnd::STREAM) {
            Read::Bytes
        } else {
            return false;
        };
        let target = if internal { None } else { target };
        if h.incoming
            .as_ref()
            .is_some_and(|i| i.dropped && i.context.same_context(context))
        {
            return true;
        }

        let reuse = h.incoming.as_ref().is_some_and(|i| {
            i.context.same_context(context)
                && i.output == output
                && i.target == target
                && i.format == format
        });
        if !reuse {
            if let Some(old) = h.incoming.take() {
                let mut old = old;
                if let Some(t) = old.task.take() {
                    h.runtime.context().cancel(t);
                }
                h.worker.cancel();
                if old.dropped {
                    Self::complete(
                        &mut h,
                        &mut old,
                        false,
                        None,
                        Some("Another drag replaced this drop".into()),
                    );
                }
            }
            h.active = h.active.wrapping_add(1);
            let id = h.active;
            h.incoming = Some(Incoming {
                id,
                context: context.clone(),
                widget: event.widget.downgrade(),
                output: output.into(),
                point: p,
                target,
                time: event.time,
                format,
                dropped: false,
                reading: false,
                task: None,
                uris: None,
                plan: None,
                offered: Vec::new(),
                pending_action: None,
                retired: false,
                stage: None,
                job: None,
                choice: false,
                dismiss_due: None,
                started: Instant::now(),
                position_pending: false,
                editor_pending: false,
                delegated: false,
            });
        }
        let Some(mut i) = h.incoming.take() else {
            return false;
        };
        i.point = p;
        i.time = event.time;
        i.dropped |= dropped;
        if i.format == Read::Internal {
            let allowed = h
                .source
                .as_ref()
                .and_then(|s| h.scene.placement(s, output, p).ok())
                .is_some();
            if dropped {
                if allowed {
                    if let Some(source) = h.source.clone() {
                        match h.scene.placement(&source, &i.output, i.point) {
                            Ok(cells) => {
                                h.moves.push(MoveDrop {
                                    ticket: i.id,
                                    output: i.output.clone(),
                                    origin: source.output,
                                    icons: source.icons,
                                    cells,
                                    mode: source.mode,
                                });
                                i.position_pending = true;
                            }
                            Err(e) => {
                                Self::complete(&mut h, &mut i, false, None, Some(e.to_string()))
                            }
                        }
                    }
                } else {
                    Self::complete(
                        &mut h,
                        &mut i,
                        false,
                        None,
                        Some("Drop cells are unavailable".into()),
                    );
                }
            } else {
                Self::send_status(&h, &i, allowed.then_some(Action::Move));
            }
        } else if i.target.is_none() || h.scene.mode != 2 {
            if dropped {
                Self::complete(
                    &mut h,
                    &mut i,
                    false,
                    None,
                    Some("Invalid file-drop target".into()),
                );
            } else {
                Self::send_status(&h, &i, None);
            }
        } else if i.format == Read::Uris {
            if let Some(plan) = i.plan.clone() {
                if dropped && !i.choice && i.job.is_none() {
                    i.plan = None;
                    i.uris = None;
                    Self::request(&self.0, &mut h, &mut i, Read::Uris);
                } else if !dropped {
                    Self::send_status(&h, &i, Some(plan.selected));
                }
            } else if !i.reading && i.uris.is_none() {
                Self::request(&self.0, &mut h, &mut i, Read::Uris);
            }
        } else {
            let valid = matches!(
                i.target.as_ref().map(|t| &t.destination),
                Some(Destination::Directory(_))
            ) && context.get_actions().contains(Action::Copy.native());
            if dropped && valid && !i.reading && i.job.is_none() {
                if matches!(i.format, Read::Name | Read::Url) {
                    let kind = i.format;
                    Self::request(&self.0, &mut h, &mut i, kind);
                } else {
                    Self::prepare(&mut h, &mut i, "Dropped data");
                }
            } else if !dropped {
                if i.offered.is_empty() && !i.reading {
                    Self::request(&self.0, &mut h, &mut i, Read::Actions);
                }
                Self::send_status(&h, &i, valid.then_some(Action::Copy));
            }
        }
        if h.active == i.id {
            h.incoming = Some(i);
        }
        true
    }
    fn send_status(h: &Hub, i: &Incoming, action: Option<Action>) {
        let c = i.context.clone();
        let display = h.display.clone();
        let time = i.time;
        h.runtime.context().spawn_local(async move {
            if action == Some(Action::Private) {
                let _ = private_status(&display, &c).await;
            } else {
                let _ = c.drag_status(action.map(Action::native), time).await;
            }
        });
    }
    fn request(shared: &Rc<RefCell<Hub>>, h: &mut Hub, i: &mut Incoming, kind: Read) {
        if i.reading {
            return;
        }
        let Some(widget) = i.widget.upgrade() else {
            return;
        };
        let Some(service) = widget.drop_selection_service(&i.context) else {
            return;
        };
        i.reading = true;
        let (id, c, display, weak) = (
            i.id,
            i.context.clone(),
            h.display.clone(),
            Rc::downgrade(shared),
        );
        let time = i.time;
        let task = h.runtime.context().spawn_local(async move {
            let result = async {
                source_owner(&display, &c).await?;
                let offered = read_actions(&display, &c).await?;
                if let Some(shared) = weak.upgrade() {
                    let h = shared.borrow();
                    if h.active == id {
                        let bits = offered.iter().fold(0u8, |b, a| b | a.native() as u8);
                        h.events.borrow_mut().push_back(Event::Data(
                            id,
                            Read::Actions,
                            Ok(vec![bits]),
                        ));
                    }
                }
                let bytes = if kind == Read::Actions || kind == Read::Authorize {
                    return Ok(vec![]);
                } else if kind == Read::Name {
                    read_name(&display, &c).await?
                } else {
                    let name = match kind {
                        Read::Uris => dnd::URI,
                        Read::Url => dnd::URL,
                        Read::Xds => dnd::XDS,
                        Read::Bytes => dnd::STREAM,
                        Read::Internal => dnd::INTERNAL,
                        Read::Name | Read::Actions | Read::Authorize => unreachable!(),
                    };
                    let data = service
                        .request(&c, SelectionTarget::new(name).map_err(bad)?, time)
                        .await
                        .map_err(|e| bad(format!("Drop selection {name}: {e}")))?
                        .ok_or_else(|| bad("Drag data was refused"))?;
                    if data.format() != Some(SelectionFormat::Bits8) {
                        return Err(bad("Drop data must use 8-bit format"));
                    }
                    let b = data.data().ok_or_else(|| bad("Empty drag conversion"))?;
                    if b.len() > dnd::MAX_BYTES {
                        return Err(bad("Drop data byte bound"));
                    }
                    b.to_vec()
                };
                source_owner(&display, &c).await?;
                Ok(bytes)
            }
            .await;
            if let Some(shared) = weak.upgrade() {
                let h = shared.borrow();
                if h.active == id {
                    h.events
                        .borrow_mut()
                        .push_back(Event::Data(id, kind, result));
                }
            }
        });
        i.task = Some(task);
    }
    fn prepare(h: &mut Hub, i: &mut Incoming, name: &str) {
        let Some(Target {
            destination: Destination::Directory(path),
            ..
        }) = &i.target
        else {
            return;
        };
        let path = path.clone();
        let name = name.to_string();
        match h.worker.submit(move |current| {
            if !current() {
                return Err(bad("Drop cancelled"));
            }
            Ok(Reply::Stage(Stage::prepare(&path, &name)?))
        }) {
            Ok(rx) => i.job = Some((Job::Prepare, rx)),
            Err(e) => Self::complete(h, i, false, None, Some(e.to_string())),
        }
    }
    fn execute_or_ask(shared: &Rc<RefCell<Hub>>, h: &mut Hub, i: &mut Incoming, plan: Qualified) {
        if plan.selected == Action::Ask {
            if !i.choice {
                if let Err(e) = Self::ask(shared, h, i, &plan) {
                    Self::complete(h, i, false, None, Some(e.to_string()));
                }
            }
        } else {
            i.pending_action = Some(plan.selected);
            i.plan = Some(plan);
            Self::request(shared, h, i, Read::Authorize);
        }
    }
    fn ask(
        _shared: &Rc<RefCell<Hub>>,
        h: &mut Hub,
        i: &mut Incoming,
        plan: &Qualified,
    ) -> super::Result<()> {
        let env = MenuEnvironment::default();
        env.set_window_environment(&h.runtime.window_environment());
        let menu = Menu::new(&env)?;
        for (action, label) in [
            (Some(Action::Copy), "Copy here"),
            (Some(Action::Move), "Move here"),
            (Some(Action::Link), "Link here"),
            (None, "Cancel"),
        ] {
            if action.is_some_and(|a| !plan.allowed.contains(&a)) {
                continue;
            }
            let item = MenuItem::new_with_label(label)?;
            let queue = h.events.clone();
            let id = i.id;
            item.connect_activate(move |_| {
                queue.borrow_mut().push_back(Event::Choice(id, action));
            });
            menu.shell().append(&item)?;
        }
        let queue = h.events.clone();
        let id = i.id;
        menu.shell().connect_deactivate(move |_| {
            queue.borrow_mut().push_back(Event::Choice(id, None));
        });
        let parent = i.widget.upgrade().ok_or("Drop surface disappeared")?;
        menu.attach_to_widget(&parent, None)?;
        menu.widget().show_all()?;
        menu.popup_at_rect(crate::menu::MenuNativePopupAnchor {
            rect: crate::geometry::GdkRectangle {
                x: i.point[0] as i32,
                y: i.point[1] as i32,
                width: 1,
                height: 1,
            },
            rect_anchor: crate::gdk_window::GdkGravity::SouthWest,
            menu_anchor: crate::gdk_window::GdkGravity::NorthWest,
        })?;
        h.menu = Some(menu);
        i.choice = true;
        Ok(())
    }
    fn transfer(h: &mut Hub, i: &mut Incoming, plan: Qualified, action: Action) {
        if !h.scene.service {
            Self::complete(
                h,
                i,
                false,
                None,
                Some("File-manager transfer service is unavailable".into()),
            );
            return;
        }
        i.delegated = true;
        let owner = h.scene.owner.clone();
        let display = h.display.get_name().to_string();
        let time = i.time;
        let request_plan = plan.clone();
        match h.worker.submit(move |current| {
            let plan = request_plan;
            let mut bus =
                crate::desktop_bus::DesktopBusConnection::connect_session().map_err(bad)?;
            let active = super::file_actions::owner(&mut bus)?;
            if owner.is_some() && owner != active {
                return Err(bad("Drop service owner changed"));
            }
            if active.is_none() {
                let m = bus
                    .call_timeout(
                        "org.freedesktop.DBus",
                        "/org/freedesktop/DBus",
                        "org.freedesktop.DBus",
                        "StartServiceByName",
                        vec![
                            crate::desktop_bus::BusValue::String(
                                super::file_actions::SERVICE.into(),
                            ),
                            crate::desktop_bus::BusValue::U32(0),
                        ],
                        Duration::from_millis(750),
                    )
                    .map_err(bad)?;
                if m.kind != crate::desktop_bus::BusMessageKind::MethodReturn {
                    return Err(bad("File manager activation refused"));
                }
            }
            let active = super::file_actions::owner(&mut bus)?
                .ok_or_else(|| bad("No file manager is available"))?;
            drop_io::transfer(&mut bus, &active, &plan, action, &display, time, current)?;
            Ok(Reply::Transferred)
        }) {
            Ok(rx) => {
                i.plan = Some(Qualified {
                    selected: action,
                    ..plan
                });
                i.job = Some((Job::Transfer, rx));
            }
            Err(e) => Self::complete(h, i, false, None, Some(e.to_string())),
        }
    }
    fn complete(
        h: &mut Hub,
        i: &mut Incoming,
        success: bool,
        action: Option<Action>,
        error: Option<String>,
    ) {
        if let Some(t) = i.task.take() {
            h.runtime.context().cancel(t);
        }
        if let Some(menu) = h.menu.take() {
            let _ = menu.popdown();
            menu.widget().destroy();
        }
        i.choice = false;
        if let Some(error) = &error {
            h.errors.push(error.clone());
        }
        if h.outcomes.len() >= 64 {
            h.outcomes.pop_front();
        }
        let operation_result=i.delegated.then(||serde_json::json!({"state":if success{"admitted"}else if error.as_ref().is_some_and(|e|e.contains("uncertain")){"uncertain"}else{"rejected"},"completed_io":false}));
        h.outcomes.push_back(serde_json::json!({"operation_result":operation_result,"ticket":i.id,"success":success,"action":action.map(Action::name),"output":i.output,"error":error}));
        let (c, display, time) = (i.context.clone(), h.display.clone(), i.time);
        let xds = i.format == Read::Name;
        h.runtime.context().spawn_local(async move {
            if xds && !success {
                let _ = write_name(&display, &c, "").await;
            }
            let _ = finish(&display, &c, success, action, time).await;
        });
        h.active = h.active.wrapping_add(1);
    }
    pub fn tick(&self) {
        let mut h = self.0.borrow_mut();
        let Some(mut i) = h.incoming.take() else {
            h.events.borrow_mut().clear();
            return;
        };
        if !i.retired
            && ((!i.editor_pending && i.started.elapsed() > Duration::from_secs(40))
                || !Self::current(&h, &i))
        {
            h.worker.cancel();
            if i.job
                .as_ref()
                .is_some_and(|(kind, _)| matches!(kind, Job::Save | Job::Transfer))
            {
                // A worker may already have committed. Retain its result receipt
                // so cancellation cannot report a successful creation as failure.
                i.retired = true;
            } else {
                Self::complete(
                    &mut h,
                    &mut i,
                    false,
                    None,
                    Some("Drop expired or its destination retired".into()),
                );
                return;
            }
        }
        let events = std::mem::take(&mut *h.events.borrow_mut());
        for event in events {
            match event {
                Event::Data(id, kind, result) if id == i.id => {
                    if kind != Read::Actions
                        || result.as_ref().is_ok_and(|b| b.is_empty())
                        || result.is_err()
                    {
                        i.reading = false;
                        i.task = None;
                    }
                    match result {
                        Err(e) => {
                            Self::complete(&mut h, &mut i, false, None, Some(e.to_string()));
                            break;
                        }
                        Ok(bytes) => match kind {
                            Read::Authorize => {
                                if let (Some(action), Some(plan)) =
                                    (i.pending_action.take(), i.plan.clone())
                                {
                                    if i.offered.contains(&action) {
                                        Self::transfer(&mut h, &mut i, plan, action);
                                    } else {
                                        Self::complete(
                                            &mut h,
                                            &mut i,
                                            false,
                                            None,
                                            Some(
                                                "Drag actions changed while the chooser was open"
                                                    .into(),
                                            ),
                                        );
                                    }
                                }
                            }
                            Read::Actions => {
                                if let Some(bits) = bytes.first() {
                                    i.offered = [
                                        Action::Copy,
                                        Action::Move,
                                        Action::Link,
                                        Action::Ask,
                                        Action::Private,
                                    ]
                                    .into_iter()
                                    .filter(|a| bits & (a.native() as u8) != 0)
                                    .collect();
                                    if !i.dropped && i.format != Read::Uris {
                                        let valid = matches!(
                                            i.target.as_ref().map(|t| &t.destination),
                                            Some(Destination::Directory(_))
                                        ) && i.offered.contains(&Action::Copy);
                                        Self::send_status(&h, &i, valid.then_some(Action::Copy));
                                    }
                                }
                            }
                            Read::Uris => match dnd::decode_uris(&bytes) {
                                Ok(uris) => {
                                    i.uris = Some(uris.clone());
                                    let Some(target) = i.target.clone() else {
                                        continue;
                                    };
                                    let offered = i.offered.clone();
                                    let suggested = i
                                        .context
                                        .get_suggested_action()
                                        .and_then(Action::from_native);
                                    match h.worker.submit(move |current| {
                                        let sources = uris
                                            .iter()
                                            .map(|u| dnd::receipt(dnd::local_path(u)?))
                                            .collect::<io::Result<Vec<_>>>()?;
                                        if !current() {
                                            return Err(bad("Drop cancelled"));
                                        }
                                        Ok(Reply::Qualified(dnd::negotiate(
                                            target.destination,
                                            sources,
                                            &offered,
                                            suggested,
                                        )?))
                                    }) {
                                        Ok(rx) => i.job = Some((Job::Inspect, rx)),
                                        Err(e) => Self::complete(
                                            &mut h,
                                            &mut i,
                                            false,
                                            None,
                                            Some(e.to_string()),
                                        ),
                                    }
                                }
                                Err(e) => {
                                    Self::complete(&mut h, &mut i, false, None, Some(e.to_string()))
                                }
                            },
                            Read::Url => match super::launcher::decode_url(&bytes) {
                                Ok(value) => {
                                    if let Some(Target {
                                        destination: Destination::Directory(directory),
                                        ..
                                    }) = &i.target
                                    {
                                        if !i.editor_pending {
                                            h.urls.push(UrlDrop {
                                                ticket: i.id,
                                                output: i.output.clone(),
                                                directory: directory.clone(),
                                                point: i.point,
                                                value,
                                            });
                                            i.editor_pending = true;
                                        }
                                    }
                                }
                                Err(error) => Self::complete(
                                    &mut h,
                                    &mut i,
                                    false,
                                    None,
                                    Some(error.to_string()),
                                ),
                            },
                            Read::Name => match std::str::from_utf8(&bytes)
                                .map_err(bad)
                                .and_then(|s| dnd::basename(s).map(str::to_owned))
                            {
                                Ok(name) => Self::prepare(&mut h, &mut i, &name),
                                Err(e) => {
                                    Self::complete(&mut h, &mut i, false, None, Some(e.to_string()))
                                }
                            },
                            Read::Xds => {
                                if bytes == b"S" {
                                    if let Some(mut stage) = i.stage.take() {
                                        match h.worker.submit(move |current| {
                                            Ok(Reply::Saved(
                                                stage.publish(current, drop_io::Fault::None)?,
                                            ))
                                        }) {
                                            Ok(rx) => i.job = Some((Job::Save, rx)),
                                            Err(e) => Self::complete(
                                                &mut h,
                                                &mut i,
                                                false,
                                                None,
                                                Some(e.to_string()),
                                            ),
                                        }
                                    }
                                } else if bytes == b"F"
                                    && i.context
                                        .list_targets()
                                        .iter()
                                        .any(|a| a.name() == dnd::STREAM)
                                {
                                    Self::request(&self.0, &mut h, &mut i, Read::Bytes);
                                } else {
                                    Self::complete(&mut h,&mut i,false,None,Some("Direct-save source refused or returned an invalid completion".into()));
                                }
                            }
                            Read::Bytes => {
                                if let Some(mut stage) = i.stage.take() {
                                    match h.worker.submit(move |current| {
                                        Ok(Reply::Saved(stage.write(
                                            &bytes,
                                            current,
                                            drop_io::Fault::None,
                                        )?))
                                    }) {
                                        Ok(rx) => i.job = Some((Job::Save, rx)),
                                        Err(e) => Self::complete(
                                            &mut h,
                                            &mut i,
                                            false,
                                            None,
                                            Some(e.to_string()),
                                        ),
                                    }
                                }
                            }
                            Read::Internal => {
                                if let Some(s) = h.source.clone().filter(|s| {
                                    s.token.as_bytes() == bytes && local(&h.source, &i.context)
                                }) {
                                    match h.scene.placement(&s, &i.output, i.point) {
                                        Ok(cells) => {
                                            h.moves.push(MoveDrop {
                                                ticket: i.id,
                                                output: i.output.clone(),
                                                origin: s.output,
                                                icons: s.icons,
                                                cells,
                                                mode: s.mode,
                                            });
                                            i.position_pending = true;
                                        }
                                        Err(e) => Self::complete(
                                            &mut h,
                                            &mut i,
                                            false,
                                            None,
                                            Some(e.to_string()),
                                        ),
                                    }
                                } else {
                                    Self::complete(
                                        &mut h,
                                        &mut i,
                                        false,
                                        None,
                                        Some("Foreign or stale internal drag token".into()),
                                    );
                                }
                            }
                        },
                    }
                }
                Event::Choice(id, choice) if id == i.id && i.choice => {
                    if choice.is_none() {
                        i.dismiss_due = Some(Instant::now() + Duration::from_millis(75));
                        continue;
                    }
                    i.dismiss_due = None;
                    i.choice = false;
                    if let Some(menu) = h.menu.take() {
                        let _ = menu.popdown();
                        menu.widget().destroy();
                    }
                    if let (Some(action), Some(_plan)) = (choice, i.plan.clone()) {
                        i.pending_action = Some(action);
                        Self::request(&self.0, &mut h, &mut i, Read::Authorize);
                    } else {
                        Self::complete(&mut h, &mut i, false, None, None);
                    }
                }
                _ => (),
            }
            if h.active != i.id {
                break;
            }
        }
        // A drop can overtake the motion-time action-list request. Continue the
        // save pipeline when that request completes instead of waiting forever
        // for another native Drop event (the protocol sends only one).
        if h.active == i.id
            && i.dropped
            && matches!(i.format, Read::Name | Read::Bytes | Read::Url)
            && !i.reading
            && !i.editor_pending
            && i.job.is_none()
            && i.stage.is_none()
        {
            if !i.offered.contains(&Action::Copy) {
                Self::complete(
                    &mut h,
                    &mut i,
                    false,
                    None,
                    Some("Source does not offer a copy drop".into()),
                );
            } else if matches!(i.format, Read::Name | Read::Url) {
                let kind = i.format;
                Self::request(&self.0, &mut h, &mut i, kind);
            } else {
                Self::prepare(&mut h, &mut i, "Dropped data");
            }
        }
        if h.active == i.id {
            let ready = i.job.as_ref().and_then(|(kind, rx)| match rx.try_recv() {
                Ok(result) => Some((*kind, result)),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some((
                    *kind,
                    Err(bad("Drop worker stopped before returning a result")),
                )),
            });
            if let Some((kind, result)) = ready {
                i.job = None;
                match result {
                    Err(e) => {
                        if !i.dropped && matches!(kind, Job::Inspect) {
                            Self::send_status(&h, &i, None);
                            h.errors.push(e.to_string());
                        } else {
                            Self::complete(&mut h, &mut i, false, None, Some(e.to_string()));
                        }
                    }
                    Ok(reply) => match reply {
                        Reply::Qualified(plan) => {
                            i.plan = Some(plan.clone());
                            if i.dropped {
                                Self::execute_or_ask(&self.0, &mut h, &mut i, plan);
                            } else {
                                Self::send_status(&h, &i, Some(plan.selected));
                            }
                        }
                        Reply::Stage(stage) => {
                            if i.format == Read::Name {
                                match stage.uri() {
                                    Ok(uri) => {
                                        let c = i.context.clone();
                                        let display = h.display.clone();
                                        let weak = Rc::downgrade(&self.0);
                                        let id = i.id;
                                        let widget = i.widget.clone();
                                        let time = i.time;
                                        i.reading = true;
                                        i.task =
                                            Some(h.runtime.context().spawn_local(async move {
                                                let result = async {
                                                    source_owner(&display, &c).await?;
                                                    write_name(&display, &c, &uri).await?;
                                                    let w = widget.upgrade().ok_or_else(|| {
                                                        bad("Drop widget retired")
                                                    })?;
                                                    let service =
                                                        w.drop_selection_service(&c).ok_or_else(
                                                            || bad("Drop selection retired"),
                                                        )?;
                                                    let d = service
                                                        .request(
                                                            &c,
                                                            SelectionTarget::new(dnd::XDS)
                                                                .map_err(bad)?,
                                                            time,
                                                        )
                                                        .await
                                                        .map_err(bad)?
                                                        .ok_or_else(|| {
                                                            bad("Direct-save source refused")
                                                        })?;
                                                    if d.format() != Some(SelectionFormat::Bits8) {
                                                        return Err(bad(
                                                            "Invalid direct-save reply format",
                                                        ));
                                                    }
                                                    source_owner(&display, &c).await?;
                                                    let b = d.data().ok_or_else(|| {
                                                        bad("Empty direct-save reply")
                                                    })?;
                                                    if b.len() != 1 {
                                                        return Err(bad(
                                                            "Invalid direct-save reply length",
                                                        ));
                                                    }
                                                    Ok(b.to_vec())
                                                }
                                                .await;
                                                if let Some(h) = weak.upgrade() {
                                                    let h = h.borrow();
                                                    if h.active == id {
                                                        h.events.borrow_mut().push_back(
                                                            Event::Data(id, Read::Xds, result),
                                                        );
                                                    }
                                                }
                                            }));
                                    }
                                    Err(e) => Self::complete(
                                        &mut h,
                                        &mut i,
                                        false,
                                        None,
                                        Some(e.to_string()),
                                    ),
                                };
                            } else {
                                Self::request(&self.0, &mut h, &mut i, Read::Bytes);
                            }
                            i.stage = Some(stage);
                        }
                        Reply::Saved(saved) => {
                            if i.retired {
                                h.errors.push(
                                    "The file was committed before cancellation completed".into(),
                                );
                            }
                            if let Some(w) = saved.warning {
                                h.errors.push(w);
                            }
                            Self::complete(&mut h, &mut i, true, Some(Action::Copy), None);
                        }
                        Reply::Transferred => {
                            let action = i.plan.as_ref().map(|p| p.selected);
                            Self::complete(&mut h, &mut i, true, action, None);
                        }
                    },
                }
            }
        }
        if h.active == i.id && i.choice && i.dismiss_due.is_some_and(|t| Instant::now() >= t) {
            Self::complete(&mut h, &mut i, false, None, None);
        }
        if h.active == i.id {
            h.incoming = Some(i);
        }
    }
    pub fn urls(&self) -> Vec<UrlDrop> {
        std::mem::take(&mut self.0.borrow_mut().urls)
    }
    pub fn finish_url(&self, ticket: u64, result: io::Result<()>) {
        let mut h = self.0.borrow_mut();
        if let Some(mut i) = h.incoming.take() {
            if i.id == ticket && i.editor_pending {
                let error = result.err().map(|e| e.to_string());
                Self::complete(&mut h, &mut i, error.is_none(), Some(Action::Copy), error);
            } else {
                h.incoming = Some(i);
            }
        }
    }
    pub fn moves(&self) -> Vec<MoveDrop> {
        std::mem::take(&mut self.0.borrow_mut().moves)
    }
    pub fn finish_move(&self, ticket: u64, result: io::Result<()>) {
        let mut h = self.0.borrow_mut();
        if let Some(mut i) = h.incoming.take() {
            if i.id == ticket {
                let error = result.err().map(|e| e.to_string());
                Self::complete(&mut h, &mut i, error.is_none(), Some(Action::Move), error);
            } else {
                h.incoming = Some(i);
            }
        }
    }
    pub fn errors(&self) -> Vec<String> {
        std::mem::take(&mut self.0.borrow_mut().errors)
    }
    fn leave(&self) {
        // Leaving one desktop output does not end a source drag: the next output
        // may accept it. DROP_START's cosmetic leave is filtered by the callback.
        let mut h = self.0.borrow_mut();
        if let Some(mut i) = h.incoming.take() {
            if let Some(task) = i.task.take() {
                h.runtime.context().cancel(task);
            }
        }
        h.worker.cancel();
        h.active = h.active.wrapping_add(1);
        h.events.borrow_mut().clear();
    }
    pub fn cancel(&self, reason: &str) {
        let mut h = self.0.borrow_mut();

        h.worker.cancel();
        if let Some(mut i) = h.incoming.take() {
            if i.dropped
                && i.job
                    .as_ref()
                    .is_some_and(|(kind, _)| matches!(kind, Job::Save | Job::Transfer))
            {
                i.retired = true;
                h.incoming = Some(i);
            } else if i.dropped {
                Self::complete(&mut h, &mut i, false, None, Some(reason.into()));
            } else {
                if let Some(t) = i.task.take() {
                    h.runtime.context().cancel(t);
                }
                h.active = h.active.wrapping_add(1);
            }
        }
        h.moves.clear();
        h.urls.clear();
        h.events.borrow_mut().clear();
        if let Some(menu) = h.menu.take() {
            let _ = menu.popdown();
            menu.widget().destroy();
        }
        h.starting = false;
        h.prepared = None;
        let source_task = h.source_task.take();
        let context = h.runtime.context().clone();
        let source = h.source.take();
        drop(h);
        if let Some(task) = source_task {
            context.cancel(task);
        }
        if let Some(s) = source {
            s.context
                .native()
                .request_managed_cancel(crate::gdk_drag::GdkDragCancelReason::User, 0);
        }
    }
    pub fn shutdown(&self) {
        self.cancel("Desktop stopped");
        self.0.borrow_mut().worker.shutdown();
        self.tick();
    }
    fn chooser_ready(&self) -> bool {
        let h = self.0.borrow();
        let Some(menu) = h.menu.as_ref() else {
            return false;
        };
        let id = menu
            .widget()
            .get_window()
            .map(|w| u64::from(w.native_window().id()));
        let Some(seat) = h.display.get_default_seat() else {
            return false;
        };
        let Some(pointer) = seat.get_pointer() else {
            return false;
        };
        let Some(keyboard) = seat.get_keyboard() else {
            return false;
        };
        id.is_some()
            && [pointer, keyboard].iter().all(|d| {
                d.grab_info_libgtk_only()
                    .ok()
                    .flatten()
                    .is_some_and(|g| Some(g.window.native_id()) == id)
            })
    }
    pub fn status(&self) -> serde_json::Value {
        let h = self.0.borrow();
        serde_json::json!({"source":h.source.as_ref().map(|s|serde_json::json!({"output":s.output,"phase":format!("{:?}",s.context.native().phase()),"destination":s.context.native().get_dest_window().map(|w|w.id()),"action":s.context.native().get_selected_action().and_then(Action::from_native).map(Action::name),"ids":s.icons.iter().map(|i|i.item.id).collect::<Vec<_>>()})),"incoming":h.incoming.as_ref().map(|i|serde_json::json!({"ticket":i.id,"output":i.output,"point":i.point,"dropped":i.dropped,"format":format!("{:?}",i.format),"reading":i.reading,"job":i.job.as_ref().map(|(k,_)|format!("{k:?}")),"action":i.plan.as_ref().map(|p|p.selected.name()),"allowed":i.plan.as_ref().map(|p|p.allowed.iter().map(|a|a.name()).collect::<Vec<_>>())})),"chooser":h.menu.as_ref().map(|m|serde_json::json!({"window":m.widget().get_window().map(|w|w.native_window().id()),"open":m.widget().get_mapped(),"ready":self.chooser_ready()})),"outcomes":h.outcomes})
    }
}
async fn atom(display: &GdkNativeDisplay, name: &str) -> io::Result<X11Atom> {
    match display
        .worker()
        .submit(Op::InternAtom {
            name: X11AtomName::new(name.as_bytes().to_vec()).map_err(bad)?,
            only_if_exists: false,
        })
        .map_err(|e| bad(e.error))?
        .await
        .map_err(bad)?
    {
        R::AtomInterned(Some(a)) => Ok(a),
        _ => Err(bad("Drag atom reply")),
    }
}
async fn source_owner(display: &GdkNativeDisplay, c: &GdkDropContext) -> io::Result<()> {
    let selection = atom(display, "XdndSelection").await?;
    match display
        .native_operation(X11NativeDesktopOperation::SelectionOwnerGet { selection })
        .await
        .map_err(bad)?
    {
        X11NativeDesktopResult::SelectionOwner(o) if o.window == Some(c.get_source_window()) => {
            Ok(())
        }
        _ => Err(bad("Drag selection owner was replaced")),
    }
}
async fn read_name(display: &GdkNativeDisplay, c: &GdkDropContext) -> io::Result<Vec<u8>> {
    let property = atom(display, dnd::XDS).await?;
    let X11NativeDesktopResult::Property(p) = display
        .native_operation(X11NativeDesktopOperation::PropertyGet {
            window: c.get_source_window(),
            property,
            expected_type: None,
            offset: 0,
            length: 64,
            delete: false,
        })
        .await
        .map_err(bad)?
    else {
        return Err(bad("Direct-save property reply"));
    };
    if p.format != 8 || p.bytes_after != 0 {
        return Err(bad("Direct-save filename property bound"));
    }
    let t = p
        .property_type
        .ok_or_else(|| bad("Missing direct-save filename"))?;
    let name = match display
        .worker()
        .submit(Op::AtomNameId(t.id()))
        .map_err(|e| bad(e.error))?
        .await
        .map_err(bad)?
    {
        R::AtomName(n) => String::from_utf8(n.as_bytes().to_vec()).map_err(bad)?,
        _ => return Err(bad("Direct-save type reply")),
    };
    if name != "text/plain" && !name.starts_with("text/plain; charset=") {
        return Err(bad("Direct-save filename must be plain text"));
    }
    Ok(p.data
        .ok_or_else(|| bad("Missing filename bytes"))?
        .encoded()
        .to_vec())
}
async fn write_name(display: &GdkNativeDisplay, c: &GdkDropContext, uri: &str) -> io::Result<()> {
    let property = atom(display, dnd::XDS).await?;
    let property_type = atom(display, "text/plain").await?;
    display
        .native_operation(X11NativeDesktopOperation::PeerPropertyChange {
            window: c.get_source_window(),
            property,
            property_type,
            data: X11PropertyData::from_bytes(uri.as_bytes().to_vec()).map_err(bad)?,
        })
        .await
        .map_err(bad)?;
    Ok(())
}
async fn finish(
    display: &GdkNativeDisplay,
    c: &GdkDropContext,
    success: bool,
    action: Option<Action>,
    time: u32,
) -> io::Result<()> {
    if c.observation().phase != GdkDropPhase::Dropped {
        return Ok(());
    }
    if !success
        || (action != Some(Action::Private)
            && action.map(Action::native) == c.get_selected_action())
    {
        return c.drop_finish(success, time).await.map_err(bad);
    }
    // The installed SDK cannot change the selected action after Drop (needed by Ask).
    // Use its typed transport for one truthful Finished, then retire the destination observation.
    let source = c.get_source_window();
    let target = c.get_dest_window().native_window().id();
    let message_type = atom(display, "XdndFinished").await?;
    let action_atom = atom(
        display,
        match action {
            Some(Action::Move) => "XdndActionMove",
            Some(Action::Link) => "XdndActionLink",
            Some(Action::Private) => "XdndActionPrivate",
            _ => "XdndActionCopy",
        },
    )
    .await?;
    let payload = [target, 1, action_atom.id(), 0, 0];
    if let Some(local) = c.local_source() {
        let mut data = [0; 20];
        for (v, b) in payload.iter().zip(data.chunks_exact_mut(4)) {
            b.copy_from_slice(&v.to_le_bytes());
        }
        local
            .handle_event(&X11Event {
                sequence: None,
                synthetic: true,
                kind: X11EventKind::ClientMessage {
                    window: source.id(),
                    message_type: message_type.id(),
                    format: 32,
                    data,
                },
            })
            .await
            .map_err(bad)?;
    } else {
        display
            .worker()
            .submit(Op::Desktop(X11DesktopOperation::ClientMessage {
                destination: source,
                window: source,
                message_type,
                payload,
            }))
            .map_err(|e| bad(e.error))?
            .await
            .map_err(bad)?;
    }
    let leave = atom(display, "XdndLeave").await?;
    let mut data = [0; 20];
    data[..4].copy_from_slice(&source.id().to_le_bytes());
    c.observe_event(&X11Event {
        sequence: None,
        synthetic: true,
        kind: X11EventKind::ClientMessage {
            window: target,
            message_type: leave.id(),
            format: 32,
            data,
        },
    })
    .map_err(bad)?;
    Ok(())
}

async fn read_actions(display: &GdkNativeDisplay, c: &GdkDropContext) -> io::Result<Vec<Action>> {
    if c.local_source().is_some() {
        return Ok([
            Action::Copy,
            Action::Move,
            Action::Link,
            Action::Ask,
            Action::Private,
        ]
        .into_iter()
        .filter(|a| c.get_actions().contains(a.native()))
        .collect());
    }
    let property = atom(display, "XdndActionList").await?;
    let kind = atom(display, "ATOM").await?;
    let X11NativeDesktopResult::Property(p) = display
        .native_operation(X11NativeDesktopOperation::PropertyGet {
            window: c.get_source_window(),
            property,
            expected_type: Some(kind),
            offset: 0,
            length: 16,
            delete: false,
        })
        .await
        .map_err(bad)?
    else {
        return Err(bad("Drag action-list reply"));
    };
    if p.property_type.is_none() {
        return Ok(c
            .get_suggested_action()
            .and_then(Action::from_native)
            .into_iter()
            .collect());
    }
    if p.property_type != Some(kind) || p.format != 32 || p.bytes_after != 0 {
        return Err(bad("Malformed drag action list"));
    }
    let data = p.data.ok_or_else(|| bad("Missing drag actions"))?;
    let ids = data
        .encoded()
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect::<Vec<_>>();
    let mut out = vec![];
    for (a, name) in [
        (Action::Copy, "XdndActionCopy"),
        (Action::Move, "XdndActionMove"),
        (Action::Link, "XdndActionLink"),
        (Action::Ask, "XdndActionAsk"),
        (Action::Private, "XdndActionPrivate"),
    ] {
        if ids.contains(&atom(display, name).await?.id()) {
            out.push(a);
        }
    }
    Ok(out)
}

async fn private_status(display: &GdkNativeDisplay, c: &GdkDropContext) -> io::Result<()> {
    let source = c.get_source_window();
    let target = c.get_dest_window().native_window().id();
    let message_type = atom(display, "XdndStatus").await?;
    let action = atom(display, "XdndActionPrivate").await?;
    display
        .worker()
        .submit(Op::Desktop(X11DesktopOperation::ClientMessage {
            destination: source,
            window: source,
            message_type,
            payload: [target, 3, 0, 0, action.id()],
        }))
        .map_err(|e| bad(e.error))?
        .await
        .map_err(bad)?;
    Ok(())
}
