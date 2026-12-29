//! Native Start panel. XDG owns application visibility and launch policy.
//! Each output owns its popup. Widget callbacks hold only weak references.
use super::*;
use crate::Entry;
use crate::fixed::Fixed;
use crate::gdk_event::{GdkEventMask as Mask, GdkScrollDirection as Scroll};
use crate::geometry::{GdkRectangle, PixelDimensions, PixelRect};
use crate::panel_applications::{ApplicationsSettings, MenuInventory, MenuNode};
use crate::widget::{WidgetEventKind as Event, WidgetState};
use std::rc::Weak;
use std::time::Instant;
#[path = "start_glass.rs"]
mod glass;
use glass::Tail;
pub(super) use glass::back_with_card;
#[path = "start_preferences.rs"]
mod preferences;
#[path = "start_session.rs"]
mod session;
use preferences::Preferences;

const TABS: [&str; 6] = ["Pinned", "Office", "Internet", "Media", "Games", "System"];
const SYSTEM: usize = 5;
const GAP: i32 = 14;

#[derive(Clone, Default)]
pub(super) struct Host {
    popup: Rc<RefCell<Option<Rc<View>>>>,
    policy: ApplicationsSettings,
    items: Rc<[Item]>,
    icons: Option<Rc<StartIcons>>,
}
impl Host {
    pub(super) fn open(&self) -> bool {
        self.popup
            .borrow()
            .as_ref()
            .is_some_and(|v| v.window.widget().get_mapped())
    }
    pub(super) fn animating(&self) -> bool {
        self.popup
            .borrow()
            .as_ref()
            .is_some_and(|v| v.window.widget().get_mapped() && v.animating.get())
    }
    pub(super) fn status(&self) -> serde_json::Value {
        let slot = self.popup.borrow();
        let Some(v) = slot.as_ref().filter(|v| v.window.widget().get_mapped()) else {
            return serde_json::Value::Null;
        };
        serde_json::json!({"gpu":v.window.widget().get_window().as_ref().and_then(presentation_device),"category":TABS[v.tab.get()],"page":v.page.get(),"count":v.filtered.borrow().len(),
            "reflection":v.shine.get(),"light_x":v.light_x.get(),"focused_tab":v.tabs.iter().position(|b|b.widget().is_focus()),"focused_tile":v.tiles.iter().position(|t|t.button.widget().is_focus())})
    }
    pub(super) fn close(&self) {
        if let Some(v) = self.popup.take() {
            v.dismiss();
        }
    }
    pub(super) fn reposition(
        &self,
        app: &App,
        p: &PanelPlacement,
        edge: PanelEdge,
        button: Option<PixelRect>,
    ) -> Result<()> {
        let Some(view) = self.popup.borrow().clone() else {
            return Ok(());
        };
        if !view.window.widget().get_mapped() {
            return Ok(());
        }
        let Some(layout) = Layout::for_panel(p, edge, button)? else {
            self.close();
            return Ok(());
        };
        if *view.placement.borrow() != *p || view.layout.get().bounds != layout.bounds {
            view.resize(app, layout, p)?;
        }
        Ok(())
    }

    pub(super) fn set_policy(
        &mut self,
        app: &App,
        policy: ApplicationsSettings,
        inventory: &MenuInventory,
        placement: Option<&PanelPlacement>,
        edge: PanelEdge,
    ) {
        self.items = catalog(app, &policy, inventory);
        let icons = Rc::new(StartIcons {
            source: launcher::application_icons(app),
            theme: app.runtime.window_environment().icon_theme(),
            cache: Default::default(),
        });
        if policy.icons
            && policy.custom_file.is_none()
            && let Some(p) = placement
            && let Ok(Some(layout)) = Layout::for_panel(p, edge, None)
        {
            let side = layout.icon_size() as u32;
            let physical = p.scale.snap_edge(i64::from(side)).unwrap_or(side.into()) as u32;
            let pins = pinned_items(&self.items, &Preferences::load(app));
            let mut jobs = Vec::new();
            for i in pins.into_iter().take(layout.capacity()) {
                let name = &self.items[i].icon;
                if name.starts_with('/') {
                    continue;
                }
                jobs.push((name.clone(), side));
                if side != physical {
                    jobs.push((name.clone(), physical));
                }
            }
            icons.prepare(app, jobs, None);
        }
        self.icons = Some(icons);
        self.policy = policy;
    }
}

impl OutputSurfaces {
    // Only the task viewport expands. Balance the space left after the actual
    // task buttons, preserving the right-aligned tray and overflow viewport.
    pub(super) fn center_start_group(&self, app: &App) -> Result<()> {
        let (Some(layout), Some(placement)) = (&self.layout, &self.placement) else {
            return Ok(());
        };
        if !layout.mode.horizontal() {
            return Ok(());
        }
        let left = if layout.rows == 1
            && self
                .applications_view
                .start_menu
                .policy
                .custom_file
                .is_none()
        {
            self.itembar.centered_inset(
                i32::try_from(
                    placement
                        .scale
                        .unscale_edge(i64::from(placement.bounds.width()))?,
                )?,
                self.task_view.full_width(),
            )?
        } else {
            None
        }
        .unwrap_or_default()
        .max(PANEL_START_INSET);
        let grid = self.panel_grid.widget();
        if grid.layout_properties().margins().left != left {
            grid.set_margin_left(left);
            app.task_layout_changed.set(true);
        }
        Ok(())
    }
}
impl App {
    pub(in super::super) fn toggle_start(
        self: &Rc<Self>,
        key: &str,
        pointer: bool,
    ) -> Result<bool> {
        let (host, placement, edge, menu, bounds, button) = {
            let Ok(surfaces) = self.surfaces.try_borrow() else {
                return Ok(false);
            };
            let Some(s) = surfaces.get(key) else {
                return Ok(false);
            };
            let (Some(p), Some(l)) = (&s.placement, &s.layout) else {
                return Ok(false);
            };
            let (m, b) = s.application_menu();
            (
                s.applications_view.start_menu.clone(),
                p.clone(),
                l.edge,
                m,
                s.button_bounds(&b),
                b,
            )
        };
        if host.open() {
            host.close();
            return Ok(true);
        }
        host.close();
        let Some(layout) =
            Layout::for_panel(&placement, edge, bounds)?
                .filter(|_| host.policy.custom_file.is_none())
        else {
            if pointer {
                menu.popup(None, None, None, 0, 0)?
            } else {
                use crate::gdk_window::GdkGravity;
                menu.popup_at_widget(&button, GdkGravity::SouthWest, GdkGravity::NorthWest)?;
            }
            return Ok(true);
        };
        let view = View::new(
            self,
            layout,
            host.policy.clone(),
            host.items.clone(),
            host.icons.clone().ok_or("Start inventory unavailable")?,
            placement,
        )?;
        if let Err(error) = view.show(self) {
            release_popup_grabs(self);
            view.window.widget().destroy();
            return Err(error);
        }
        host.popup.replace(Some(view));
        Ok(true)
    }
}

/// Physical bounds and logical size of a popup beside the panel, up to the given logical size.
/// It is centred on the button along the panel, as far as the screen allows.
pub(super) fn beside_panel(
    p: &PanelPlacement,
    edge: PanelEdge,
    button: Option<PixelRect>,
    most: (i32, i32),
) -> Result<Option<(PixelRect, (i32, i32))>> {
    let b = p.bounds;
    let r = p.region;

    let gap = p.scale.snap_edge(GAP.into())?;
    let (mut l, mut t, mut right, mut bottom) =
        (r.x() + gap, r.y() + gap, r.right() - gap, r.bottom() - gap);
    match edge {
        PanelEdge::Top => t = b.bottom() + gap,
        PanelEdge::Bottom => bottom = b.y() - gap,
        PanelEdge::Left => l = b.right() + gap,
        PanelEdge::Right => right = b.x() - gap,
        PanelEdge::Floating => {
            if b.y() - t > bottom - b.bottom() {
                bottom = b.y() - gap
            } else {
                t = b.bottom() + gap
            }
        }
    }
    let w = (p.scale.unscale_edge(right - l)? as i32).min(most.0);
    let h = (p.scale.unscale_edge(bottom - t)? as i32).min(most.1);
    if w < 1 || h < 1 {
        return Ok(None);
    }
    let pw = p.scale.snap_edge(w.into())?;
    let ph = p.scale.snap_edge(h.into())?;
    let (across, along) = button.map_or(((l + right) / 2, (t + bottom) / 2), |b| {
        ((b.x() + b.right()) / 2, (b.y() + b.bottom()) / 2)
    });
    let x = match edge {
        PanelEdge::Left => l,
        PanelEdge::Right => right - pw,
        _ => (across - pw / 2).clamp(l, right - pw),
    };
    let y = match edge {
        PanelEdge::Top => t,
        PanelEdge::Floating if t > b.y() => t,
        PanelEdge::Left | PanelEdge::Right => (along - ph / 2).clamp(t, bottom - ph),
        _ => bottom - ph,
    };
    Ok(Some((PixelRect::new(x, y, pw as u32, ph as u32)?, (w, h))))
}

#[derive(Clone, Copy)]
struct Layout {
    bounds: PixelRect,
    w: i32,
    h: i32,
    pad: i32,
    cell: i32,
    rows: usize,
    cols: usize,
}
impl Layout {
    fn for_panel(
        p: &PanelPlacement,
        edge: PanelEdge,
        button: Option<PixelRect>,
    ) -> Result<Option<Self>> {
        let Some((bounds, (w, h))) = beside_panel(p, edge, button, (742, 578))? else {
            return Ok(None);
        };
        if w < 520 || h < 368 {
            return Ok(None);
        }
        let pad = if w < 650 { 12 } else { 27 };
        let cols = ((w - 2 * pad) / 102).min(6) as usize;
        let rows = ((h - 244) / 88).clamp(1, 3) as usize;
        Ok(Some(Self {
            bounds,
            w,
            h,
            pad,
            cell: (w - 2 * pad - 12) / 6,
            rows,
            cols,
        }))
    }
    fn icon_size(&self) -> i32 {
        (self.tile(0, self.capacity()).3 - 32).clamp(32, 48)
    }
    fn capacity(&self) -> usize {
        self.rows * self.cols
    }
    fn tile(&self, index: usize, count: usize) -> (i32, i32, i32, i32) {
        let row = index / self.cols;
        let n = (count - row * self.cols).min(self.cols) as i32;
        let width = (self.w - 2 * self.pad) / self.cols as i32;
        let height = (self.h - 260) / self.rows as i32;
        (
            (self.w - width * n) / 2 + (index % self.cols) as i32 * width,
            170 + row as i32 * height,
            width,
            height,
        )
    }
}

#[derive(Clone)]
enum Action {
    Desktop(String),
    Files,
    Documents,
    Settings,
    Display,
    Appearance,
    Finder,
    Run,
    Lock,
    Power,
}
struct Item {
    name: String,
    icon: String,
    action: Action,
    tab: usize,
    search: String,
}
// Reuse the panel's filtered inventory until the next revision. Launch
// still revalidates the desktop entry through open_desktop_id.
fn catalog(app: &App, policy: &ApplicationsSettings, inventory: &MenuInventory) -> Rc<[Item]> {
    let theme = app.runtime.window_environment().icon_theme();
    let mut entries = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    fn collect<'a>(nodes: &'a [MenuNode], ids: &mut std::collections::BTreeSet<&'a str>) {
        for n in nodes {
            match n {
                MenuNode::Application(id) => {
                    ids.insert(id);
                }
                MenuNode::Menu { children, .. } => collect(children, ids),
                MenuNode::Separator => {}
            }
        }
    }
    collect(&inventory.model.entries, &mut seen);
    for a in seen
        .into_iter()
        .filter_map(|id| inventory.catalog.entries.get(id))
    {
        let any = |names: &[&str]| names.iter().any(|&name| a.categories.contains(name));
        let tab = if any(&["Game"]) {
            4
        } else if any(&["Office", "Education"]) {
            1
        } else if any(&["Network", "WebBrowser", "Email"]) {
            2
        } else if any(&["AudioVideo", "Audio", "Video", "Graphics", "Photography"]) {
            3
        } else {
            SYSTEM
        };
        let mut icon = a.icon.as_deref().unwrap_or("application-x-executable");
        if !icon.starts_with('/') && !theme.has_icon(icon) {
            let id = a.id.to_lowercase();
            icon = if id.contains("firefox") || any(&["WebBrowser"]) {
                "web-browser"
            } else if id.contains("thunderbird") || any(&["Email"]) {
                "mail-client"
            } else {
                [
                    "applications-other",
                    "applications-office",
                    "applications-internet",
                    "applications-multimedia",
                    "applications-games",
                    "application-x-executable",
                ][tab]
            };
        }
        entries.push(Item {
            name: if policy.generic_names && !a.generic_name.is_empty() {
                a.generic_name.clone()
            } else {
                a.name.clone()
            },
            icon: icon.into(),
            action: Action::Desktop(a.id.clone()),
            tab,
            search: format!(
                "{} {} {} {} {}",
                a.name, a.generic_name, a.keywords, a.id, a.comment
            )
            .to_lowercase(),
        });
    }
    for (name, icon, action) in [
        ("Files", "folder", Action::Files),
        ("Settings", "preferences-system", Action::Settings),
        ("Display scaling", "video-display", Action::Display),
        (
            "Appearance",
            "preferences-desktop-theme",
            Action::Appearance,
        ),
        ("App Finder", "system-search", Action::Finder),
        ("Run Program…", "system-run", Action::Run),
    ] {
        entries.push(Item {
            name: name.into(),
            icon: icon.into(),
            action,
            tab: SYSTEM,
            search: name.to_lowercase(),
        });
    }
    entries.sort_by_cached_key(|a| a.name.to_lowercase());
    entries.into()
}
fn favorites(items: &[Item]) -> Vec<usize> {
    let mut out = Vec::new();
    for names in [
        "files",
        "firefox|browser|chromium",
        "thunderbird|mail",
        "calendar",
        "photos|image viewer",
        "music|rhythmbox",
        "terminal|konsole",
        "text editor|mousepad",
        "settings",
        "slate",
        "calculator",
        "clock",
        "writer",
        "calc",
        "impress",
        "video|vlc",
        "maps",
        "software",
    ] {
        let pick = items
            .iter()
            .enumerate()
            .filter(|(i, _)| !out.contains(i))
            .filter_map(|(i, a)| {
                let label = a.name.to_lowercase();
                let exact = label == names;
                let native = matches!(a.action, Action::Files | Action::Settings);
                (exact || names.split('|').any(|n| label.contains(n)))
                    .then_some((!exact, !native, i))
            })
            .min();
        if let Some((_, _, i)) = pick {
            out.push(i)
        }
    }
    for (i, a) in items.iter().enumerate() {
        if out.len() < 18 && !matches!(a.action, Action::Desktop(_)) && !out.contains(&i) {
            out.push(i)
        }
    }
    out
}

fn pinned_items(items: &[Item], prefs: &Preferences) -> Vec<usize> {
    match &prefs.pins {
        Some(ids) => ids
            .iter()
            .filter_map(|id| items.iter().position(|a| a.id() == *id))
            .collect(),
        None => favorites(items),
    }
}

// Only exact, non-symbolic theme hits are independent of widget state.
// Absolute files, symbolic colors and fallback icons use the regular provider.
struct StartIcons {
    source: Rc<dyn ImageIconProvider>,
    theme: crate::icon_theme::IconTheme,
    cache: RefCell<std::collections::VecDeque<(u64, String, u32, Arc<ImagePixels>)>>,
}
impl StartIcons {
    fn lookup(&self, name: &str, side: u32) -> Option<crate::icon_theme::IconInfo> {
        let flags = crate::icon_theme::IconLookupFlags {
            force_size: true,
            allow_builtin: true,
            ..Default::default()
        };
        self.theme
            .lookup_icon(name, side, flags)
            .ok()
            .flatten()
            .filter(|info| !info.is_symbolic())
    }
    fn cached(&self, name: &str, side: u32) -> Option<Arc<ImagePixels>> {
        let rev = self.theme.revision();
        self.cache
            .borrow()
            .iter()
            .rev()
            .find(|(v, n, s, _)| *v == rev && n == name && *s == side)
            .map(|(_, _, _, p)| p.clone())
    }
    fn remember(&self, name: String, side: u32, pixels: Arc<ImagePixels>) {
        if pixels.dimensions().pixel_count() > 256 * 256 {
            return;
        }
        let mut cache = self.cache.borrow_mut();
        // The first page in two sizes and one page of every category.
        if cache.len() == (TABS.len() + 1) * 3 * TABS.len() {
            cache.pop_front();
        }
        cache.push_back((self.theme.revision(), name, side, pixels));
    }
    // Warm first-page icons, two SDK decoder jobs at a time.
    // Never wait for these jobs on the event loop or after a theme change.
    fn prepare(self: &Rc<Self>, app: &App, jobs: Vec<(String, u32)>, popup: Option<Weak<View>>) {
        let weak = Rc::downgrade(self);
        let mut revision = self.theme.revision();
        let ctx = app.runtime.context().clone();
        let mut queue = jobs.clone().into_iter();
        let mut active: Vec<(String, u32, crate::icon_theme::IconLoadFuture)> = Vec::new();
        let _ = app
            .session_application
            .main_loop()
            .timeout_add(20, move || {
                let Some(icons) = weak.upgrade() else {
                    return false;
                };
                if let Some(popup) = popup.as_ref() {
                    let Some(v) = popup.upgrade() else {
                        return false;
                    };
                    if !v.window.widget().get_mapped() {
                        return false;
                    }
                    if v.animating.get() {
                        return true;
                    }
                }
                if icons.theme.revision() != revision {
                    // Settings can publish the user's theme while the first
                    // page is decoding. Discard results from the old theme.
                    revision = icons.theme.revision();
                    active.clear();
                    queue = jobs.clone().into_iter();
                }
                active.retain_mut(|(name, side, job)| {
                    let Some(result) = job.take_result() else {
                        return true;
                    };
                    if let Ok((pixels, _)) = result
                        && let Ok(image) = crate::hex_desktop::assets::working(pixels)
                        && icons.cached(name, *side).is_none()
                    {
                        icons.remember(name.clone(), *side, image);
                    }
                    false
                });
                while active.len() < 2 {
                    let Some((name, side)) = queue.next() else {
                        break;
                    };
                    if icons.cached(&name, side).is_none()
                        && let Some(info) = icons.lookup(&name, side)
                    {
                        active.push((name, side, info.load_icon_async(&ctx)));
                    }
                }
                !active.is_empty()
            });
    }
}
impl ImageIconProvider for StartIcons {
    fn load(
        &self,
        r: &ImageIconRequest,
    ) -> std::result::Result<Option<Arc<ImagePixels>>, ImageError> {
        if let crate::image::ImageIcon::Name(name) = &r.icon
            && r.force_size
            && !name.starts_with('/')
        {
            let side = r.width.min(r.height);
            if let Some(image) = self.cached(name, side) {
                return Ok(Some(image));
            }
            if let Some(info) = self.lookup(name, side)
                && let Ok(pixels) = info.load_icon()
                && let Ok(image) = crate::hex_desktop::assets::working(pixels)
            {
                self.remember(name.to_string(), side, image.clone());
                return Ok(Some(image));
            }
        }
        self.source.load(r)
    }
}

struct Tile {
    button: Button,
    id: crate::fixed::FixedChildId,
    icon: Image,
    label: Label,
    /// What the tile shows: item, pinned, label width, tooltips, icons.
    shown: std::cell::Cell<Option<(usize, bool, usize, bool, bool)>>,
}
struct View {
    app: Weak<App>,
    window: Window,
    root: Fixed,
    query: Entry,
    layout: Cell<Layout>,
    controls_layout: RefCell<Vec<(Slot, crate::fixed::FixedChildId, WidgetState)>>,
    policy: ApplicationsSettings,
    items: Rc<[Item]>,
    pinned: RefCell<Vec<usize>>,
    filtered: RefCell<Vec<usize>>,
    page: Cell<usize>,
    tab: Cell<usize>,
    tabs: Vec<Button>,
    tiles: Vec<Tile>,
    empty: Label,
    more: Button,
    pill: RefCell<Option<(glass::Pill, Image)>>,
    pill_cache: RefCell<Vec<(glass::Pill, Image)>>,
    position: Cell<f32>,
    drag_target: Cell<Option<f32>>,
    wheel: Cell<input::Wheel>,
    wheel_target: Cell<Option<usize>>,
    shine: Cell<f32>,
    light_x: Cell<f32>,
    pointer_x: Cell<f32>,
    hover: Cell<Option<usize>>,
    animating: Cell<bool>,
    drag: Cell<Option<(f64, f64, Option<usize>)>>,
    moved: Cell<bool>,
    prefs: RefCell<Preferences>,
    placement: RefCell<PanelPlacement>,
    background: Rc<RefCell<Image>>,
    controls: RefCell<Option<(WidgetBox, crate::scale::Scale, crate::scale::Scale)>>,
}

// A single set of anchors for first layout and subsequent resizes.
enum Slot {
    Search,
    Appearance,
    Tab(i32),
    Empty,
    Account,
    User,
    Page,
    Footer(i32),
    Preferences,
}

impl Slot {
    fn rect(&self, l: Layout) -> (i32, i32, i32, i32) {
        let (w, h, pad) = (l.w, l.h, l.pad);
        match *self {
            Self::Search => (pad, 27, w - 2 * pad - 62, 50),
            Self::Appearance => (w - pad - 50, 27, 50, 50),
            Self::Tab(i) => ((w - 6 * l.cell) / 2 + l.cell * i, 107, l.cell, 38),
            Self::Empty => ((w - 260) / 2, h / 2, 260, 32),
            Self::Account => (pad, h - 60, 44, 44),
            Self::User => (pad + 54, h - 60, 108, 44),
            Self::Page => (w / 2 - 64, h - 58, 110, 40),
            Self::Footer(i) => (w - pad - 44 - (3 - i) * 49, h - 60, 44, 44),
            Self::Preferences => (pad, (h / 2 - 35).max(154), w - 2 * pad, 130),
        }
    }
}

fn on_click(
    b: &Button,
    v: &Rc<View>,
    action: impl Fn(&Rc<View>) -> Result<()> + 'static,
) -> Result<()> {
    let weak = Rc::downgrade(v);
    b.connect_clicked(move |_| {
        if let Some(v) = weak.upgrade()
            && !v.moved.replace(false)
            && let Some(app) = v.app.upgrade()
        {
            app.report(action(&v));
        }
    })?;
    Ok(())
}
impl View {
    fn new(
        app: &Rc<App>,
        layout: Layout,
        policy: ApplicationsSettings,
        items: Rc<[Item]>,
        icons: Rc<StartIcons>,
        placement: PanelPlacement,
    ) -> Result<Rc<Self>> {
        let saved = Preferences::load(app);
        let pinned = RefCell::new(pinned_items(&items, &saved));
        let root = Fixed::new();
        root.widget()
            .get_style_context()?
            .add_class("start-surface")?;
        let window = Window::with_environment(&app.runtime.window_environment())?;
        window.set_title(Some("Hexface Start"))?;
        window.request_decorated(false)?;
        // Undecorated popups need their own bounding shape. The default
        // titlebar shape would reset it to a rectangle during allocation.
        glass::cut_corners(&window, app)?;
        prefer_large_image_renderer(&window, layout.bounds.width(), layout.bounds.height());
        window.set_default_size(layout.w, layout.h);
        let controls_layout = RefCell::new(Vec::new());
        let put = |slot, child: OwnedWidget| -> Result<()> {
            let id = root.put(&child, 0, 0)?;
            // The sliding pill repaints the tabs, which rarely change themselves.
            if matches!(slot, Slot::Tab(_)) {
                child.widget_state().set_retain_drawing(true)?;
            }
            controls_layout
                .borrow_mut()
                .push((slot, id, child.widget_state()));
            Ok(())
        };
        window.set_child(Some(&OwnedWidget::new(root.clone())))?;
        let query = Entry::new("")?;
        query.set_placeholder_text(Some("Search apps"))?;
        query.set_width_chars(12);
        query.set_icon_from_icon_name(
            crate::entry::EntryIconPosition::Primary,
            Some("system-search-symbolic"),
            Some(Rc::new(DeviceIcons(
                app.runtime.window_environment().icon_theme(),
            ))),
        )?;
        settings_access::name(&query.widget(), "Search apps")?;
        put(Slot::Search, OwnedWidget::new(query.clone()))?;
        let icon_button = |icon: &str, name: &str, slot| -> Result<Button> {
            let b = Button::new("");
            let image = app.application_image(icon)?;
            image.set_pixel_size(21)?;
            b.set_child(Some(&OwnedWidget::new(image)))?;
            b.widget().set_tooltip_text(Some(name))?;
            settings_access::name(&b.widget(), name)?;
            put(slot, OwnedWidget::new(b.clone()))?;
            Ok(b)
        };
        let prefs = icon_button(
            "preferences-system-symbolic",
            "Start appearance",
            Slot::Appearance,
        )?;
        prefs
            .widget()
            .get_style_context()?
            .add_class("start-preferences")?;
        let mut tabs = vec![];
        for (i, name) in TABS.iter().enumerate() {
            let b = Button::new(*name);
            b.widget().get_style_context()?.add_class("category")?;
            settings_access::name(&b.widget(), name)?;
            put(Slot::Tab(i as i32), OwnedWidget::new(b.clone()))?;
            tabs.push(b);
        }
        let mut tiles = vec![];
        // Keep native buttons alive when the available row/column count changes.
        for _ in 0..3 * TABS.len() {
            let b = Button::new("");
            let body = WidgetBox::new(BoxOrientation::Vertical, 6);
            let image = Image::new_from_icon_name(
                Some("application-x-executable"),
                crate::icon_set::IconSize::DIALOG,
                icons.clone(),
            )?;
            let label = Label::new("");
            label.set_max_width_chars(12);
            add(&body, OwnedWidget::new(image.clone()), true)?;
            add(&body, OwnedWidget::new(label.clone()), false)?;
            body.widget()
                .set_margins(crate::widget_layout::WidgetMargins {
                    top: 4,
                    bottom: 8,
                    ..Default::default()
                });
            // A hover changes the button chrome, not its icon and caption.
            body.widget().set_retain_drawing(true)?;
            b.set_child(Some(&OwnedWidget::new(body)))?;
            b.widget().set_retain_drawing(true)?;
            let id = root.put(&OwnedWidget::new(b.clone()), 0, 0)?;
            tiles.push(Tile {
                button: b,
                id,
                icon: image,
                label,
                shown: Default::default(),
            });
        }
        let empty = Label::new("No applications");
        put(Slot::Empty, OwnedWidget::new(empty.clone()))?;
        let name = std::env::var("USER").unwrap_or_else(|_| "Home".into());
        let account = Button::new(
            name.chars()
                .next()
                .unwrap_or('H')
                .to_uppercase()
                .to_string(),
        );
        account
            .widget()
            .get_style_context()?
            .add_class("start-avatar")?;
        settings_access::name(&account.widget(), "Account settings")?;
        put(Slot::Account, OwnedWidget::new(account.clone()))?;
        let user = Label::new(name.chars().take(12).collect::<String>());
        user.set_xalign(0.);
        put(Slot::User, OwnedWidget::new(user))?;
        let more = Button::new("");
        put(Slot::Page, OwnedWidget::new(more.clone()))?;
        let mut footer = vec![];
        for (i, (icon, name, action)) in [
            ("folder-symbolic", "Documents", Action::Documents),
            ("preferences-system-symbolic", "Settings", Action::Settings),
            ("system-lock-screen-symbolic", "Lock screen", Action::Lock),
            ("system-shutdown-symbolic", "Session actions", Action::Power),
        ]
        .into_iter()
        .enumerate()
        {
            footer.push((icon_button(icon, name, Slot::Footer(i as i32))?, action));
        }
        let v = Rc::new(Self {
            app: Rc::downgrade(app),
            window,
            root,
            query,
            layout: Cell::new(layout),
            controls_layout,
            policy,
            items,
            pinned,
            filtered: Default::default(),
            page: Cell::new(0),
            tab: Cell::new(0),
            tabs,
            tiles,
            empty,
            more,
            pill: RefCell::new(None),
            pill_cache: RefCell::new(Vec::new()),
            position: Cell::new(0.),
            drag_target: Cell::new(None),
            wheel: Cell::default(),
            wheel_target: Cell::new(None),
            shine: Cell::new(1.),
            light_x: Cell::new(0.5),
            pointer_x: Cell::new(0.5),
            hover: Cell::new(None),
            animating: Cell::new(false),
            drag: Cell::new(None),
            moved: Cell::new(false),
            prefs: RefCell::new(saved),
            controls: Default::default(),
            placement: RefCell::new(placement),
            background: Rc::new(RefCell::new(Image::new())),
        });
        on_click(&account, &v, |v| v.launch(&Action::Settings))?;
        for (b, action) in footer {
            on_click(&b, &v, move |v| v.launch(&action))?;
        }
        v.setup_preferences()?;
        v.arrange(layout)?;
        on_click(&prefs, &v, |v| v.toggle_preferences())?;
        on_click(&v.more, &v, |v| v.turn(1, true))?;
        v.connect()?;
        // Opening a large category should not stall the first animation
        // frame on synchronous icon decoding. Only prefetch while Start is
        // visible and idle, leaving cache space for the pinned page.
        if v.policy.icons {
            let side = layout.icon_size() as u32;
            let physical = v.placement.borrow().scale.snap_edge(side.into())? as u32;
            let mut jobs = Vec::new();
            for tab in 1..TABS.len() {
                for item in v
                    .items
                    .iter()
                    .filter(|a| a.tab == tab)
                    .take(layout.capacity())
                {
                    if !item.icon.starts_with('/')
                        && !jobs.iter().any(|(name, _)| name == &item.icon)
                    {
                        jobs.push((item.icon.clone(), physical));
                    }
                }
            }
            icons.prepare(app, jobs, Some(Rc::downgrade(&v)));
        }
        Ok(v)
    }

    fn arrange(&self, layout: Layout) -> Result<()> {
        for (slot, id, widget) in self.controls_layout.borrow().iter() {
            let (x, y, w, h) = slot.rect(layout);
            widget.set_size_request(w, h);
            self.root.move_child(*id, x, y)?;
        }
        let (_, _, w, h) = layout.tile(0, layout.capacity());
        for tile in &self.tiles {
            tile.icon.set_pixel_size(layout.icon_size())?;
            tile.button.widget().set_size_request(w, h);
        }
        Ok(())
    }

    fn resize(&self, app: &App, layout: Layout, p: &PanelPlacement) -> Result<()> {
        let widget = self.window.widget();
        let Some(native) = widget.get_window() else {
            return Ok(());
        };
        let prefs = self.prefs.borrow().clone();
        prefer_large_image_renderer(&self.window, layout.bounds.width(), layout.bounds.height());
        let bg = glass::background(
            &layout,
            p,
            prefs.opacity as f32 / 100.,
            prefs.blur,
            app.display.is_wayland(),
        )?;
        let old = self.layout.replace(layout);
        if (old.w, old.h) != (layout.w, layout.h) {
            let focus = self.tiles.iter().position(|t| t.button.widget().is_focus());
            let index = self.page.get() * old.capacity() + focus.unwrap_or_default();
            self.arrange(layout)?;
            self.page.set(index / layout.capacity());
            self.display()?;
            if focus.is_some() && !self.editing() {
                self.tiles[index % layout.capacity()]
                    .button
                    .widget()
                    .grab_focus()?;
            }
        }
        self.background.replace(bg);
        native.set_scale_factor(p.scale)?;
        app.runtime.context().wait_future(
            self.window
                .native_adapter()
                .ok_or("Missing Start adapter")?
                .set_physical_bounds(Some(layout.bounds)),
            NATIVE_TIMEOUT,
        )??;
        if !app.display.is_wayland() {
            clip_corners(&self.window, app, p, layout.bounds, None)?;
        }
        widget.queue_resize()?;
        widget.queue_draw()?;
        self.placement.replace(p.clone());
        self.paint_tabs()
    }

    fn show(self: &Rc<Self>, app: &App) -> Result<()> {
        let p = self.placement.borrow().clone();
        let prefs = self.prefs.borrow();
        let bg = glass::background(
            &self.layout.get(),
            &p,
            prefs.opacity as f32 / 100.,
            prefs.blur,
            app.display.is_wayland(),
        )?;
        drop(prefs);
        let root = self.root.widget();
        self.background.replace(bg);
        // The raster already matches the physical window. Paint it on the
        // native target before child clips introduce fractional translations.
        self.window.widget().set_app_paintable(true)?;
        glass::underlay(&self.window.widget(), self.background.clone())?;
        // Draw one continuous image under all six transparent native buttons.
        // Moving across a tab boundary must not split or resample the rim.
        let weak = Rc::downgrade(self);
        self.window.widget().connect_draw(move |draw| {
            if let Some(v) = weak.upgrade()
                && let Some((_, image)) = v.pill.borrow().as_ref()
            {
                let _ = image.widget().draw(&draw.context);
            }
            false
        })?;
        root.show_all()?;
        if let Some((panel, _, _)) = self.controls.borrow().as_ref() {
            panel.widget().hide()?;
        }
        self.filter()?;
        self.paint_tabs()?;
        show_popup(&self.window, app, &p, self.layout.get().bounds, None)?;
        self.window
            .set_focus(Some(&OwnedWidget::new(self.query.clone())))?;
        Ok(())
    }

    fn filter(&self) -> Result<()> {
        let query = self.query.editable().text().trim().to_lowercase();
        let list = if query.is_empty() && self.tab.get() == 0 {
            self.pinned.borrow().clone()
        } else {
            self.items
                .iter()
                .enumerate()
                .filter(|(_, a)| {
                    if query.is_empty() {
                        a.tab == self.tab.get()
                    } else {
                        query.split_whitespace().all(|t| a.search.contains(t))
                    }
                })
                .map(|(i, _)| i)
                .collect()
        };
        self.filtered.replace(list);
        self.page.set(0);
        self.display()
    }
    fn editing(&self) -> bool {
        self.controls
            .borrow()
            .as_ref()
            .is_some_and(|(p, _, _)| p.widget().is_visible())
    }
    fn display(&self) -> Result<()> {
        if self.editing() {
            return Ok(());
        }
        let ids = self.filtered.borrow();
        let cap = self.layout.get().capacity();
        let page = self.page.get();
        let count = (ids.len() - page * cap).min(cap);
        let pages = ids.len().div_ceil(cap);
        self.more.widget().set_visible(pages > 1)?;
        if pages > 1 {
            self.more
                .set_label(format!("{} / {}   ›", page + 1, pages))?;
        }
        self.empty.widget().set_visible(count == 0)?;
        for (i, tile) in self.tiles.iter().enumerate() {
            let b = tile.button.widget();
            if b.is_visible() != (i < count) {
                b.set_visible(i < count)?;
            }
            if i >= count {
                continue;
            }
            let (x, y, width, _) = self.layout.get().tile(i, count);
            if self.root.child_position(tile.id)? != (x, y) {
                self.root.move_child(tile.id, x, y)?;
            }
            let item = ids[page * cap + i];
            let a = &self.items[item];
            let max = (width / 8 - 1) as usize;
            // Typing refilters on every key; leave tiles that still show the same item alone.
            let pinned = self.pinned.borrow().contains(&item);
            let shown = Some((item, pinned, max, self.policy.tooltips, self.policy.icons));
            if tile.shown.replace(shown) == shown {
                continue;
            }
            let short = a.name.strip_prefix("LibreOffice ").unwrap_or(&a.name);
            let short = match &a.action {
                Action::Desktop(id) if id.to_lowercase().contains("thunderbird") => "Thunderbird",
                Action::Desktop(id) if id.to_lowercase().contains("vlc") => "VLC",
                _ => short,
            };
            let mut text = short.chars().take(max).collect::<String>();
            if short.chars().count() > max {
                text.pop();
                text.push('…');
            }
            tile.label.set_text(text)?;
            settings_access::name(&b, &a.name)?;
            let pin = if pinned {
                "Unpin"
            } else {
                "Pin"
            };
            b.set_tooltip_text(self.policy.tooltips.then_some(&format!(
                "{} · Right-click to {}",
                a.name,
                pin.to_lowercase()
            )))?;
            tile.icon.widget().set_visible(self.policy.icons)?;
            if self.policy.icons {
                tile.icon
                    .set_from_icon_name(Some(&a.icon), crate::icon_set::IconSize::MENU)?;
            }
        }
        Ok(())
    }
    fn turn(&self, step: i32, cycle: bool) -> Result<()> {
        let pages = self
            .filtered
            .borrow()
            .len()
            .div_ceil(self.layout.get().capacity()) as i32;
        if pages < 2 {
            return Ok(());
        }
        let n = self.page.get() as i32 + step;
        let next = if cycle {
            n.rem_euclid(pages)
        } else {
            n.clamp(0, pages - 1)
        } as usize;
        if next != self.page.replace(next) {
            self.display()?
        }
        Ok(())
    }
    fn open_tile(&self, i: usize) -> Result<()> {
        let id = self
            .filtered
            .borrow()
            .get(self.page.get() * self.layout.get().capacity() + i)
            .copied();
        if let Some(id) = id {
            self.launch(&self.items[id].action)?;
        }
        Ok(())
    }
    fn dismiss(&self) {
        if let Some(app) = self.app.upgrade() {
            release_popup_grabs(&app);
        }
        if !self.window.widget().is_destroyed() {
            self.window.widget().destroy();
        }
    }
    fn launch(&self, action: &Action) -> Result<()> {
        let Some(app) = self.app.upgrade() else {
            return Ok(());
        };
        self.dismiss();
        use crate::hex_desktop::shortcuts::Shortcut;
        match action {
            Action::Desktop(id) => app.open_desktop_id(id, &self.policy)?,
            Action::Documents => Shortcut::Documents.open_with_scale_config(Some(&app.config))?,
            Action::Files => Shortcut::Computer.open_with_scale_config(Some(&app.config))?,
            Action::Settings => app.settings_manager()?,
            Action::Display => app.scaling()?,
            Action::Appearance => app.appearance()?,
            Action::Finder => app.applications(false)?,
            Action::Run => app.applications(true)?,
            Action::Power => app.session_sheet(Some(&self.placement.borrow()))?,
            Action::Lock => {
                use crate::session_actions::*;
                let policy = ActionPolicy::load(&ActionPolicy::path_for(&app.config))?;
                request_lock(policy, None);
            }
        }
        Ok(())
    }
    fn paint_tabs(&self) -> Result<()> {
        let searching = !self.query.editable().text().trim().is_empty();
        for (i, b) in self.tabs.iter().enumerate() {
            let current = !searching
                && self.position.get().round() as usize == i
                && self.prefs.borrow().accent != 2;
            window_kit::set_class(b.widget(), "current", current)?;
        }
        let mut pill = self.pill.borrow_mut();
        let old = pill.as_ref().map(|(_, image)| image.widget().allocation());
        let l = self.layout.get();
        let (left, y, width, height) = Slot::Tab(0).rect(l);
        let x = left + (self.position.get() * width as f32).round() as i32;
        let window = self.window.widget();
        if searching {
            pill.take();
            if let Some(a) = old {
                window.queue_draw_area(a.x, a.y, a.width, a.height)?;
            }
            return Ok(());
        }
        let key = glass::Pill::quantized(
            width,
            self.shine.get(),
            self.light_x.get(),
            self.prefs.borrow().accent,
            self.placement.borrow().scale,
        );
        let changed = pill.as_ref().is_none_or(|(prev, _)| *prev != key);
        if changed {
            let mut cache = self.pill_cache.borrow_mut();
            let image = if let Some((_, cached)) = cache.iter().find(|(k, _)| *k == key) {
                cached.clone()
            } else {
                let rendered = key.render()?;
                if cache.len() >= 48 {
                    cache.remove(0);
                }
                cache.push((key, rendered.clone()));
                rendered
            };
            *pill = Some((key, image));
        }
        if let Some((_, image)) = pill.as_ref() {
            let mut a = image.widget().allocation();
            (a.x, a.y, a.width, a.height) = (x, y, width, height);
            if !changed && old == Some(a) {
                return Ok(());
            }
            image.widget().size_allocate(a)?;
        }
        // Restore the previous location and paint the new one in a single
        // damage region. The rest of the popup can keep its backing pixels.
        let lo = old.map_or(x, |a| x.min(a.x));
        let hi = old.map_or(x + width, |a| (x + width).max(a.x + a.width));
        window.queue_draw_area(lo, y, hi - lo, height)?;
        Ok(())
    }
    fn animate(self: &Rc<Self>) -> Result<()> {
        if !crate::motion::effective_motion_enabled() {
            let reflections = crate::effects::current_effect_settings()
                .effective_reflections()
                .needs_reflection_pass();
            let end = self.target_tab() as f32;
            let next_pos = self.drag_target.get().unwrap_or(end);
            let next_shine = if reflections && self.hover.get() == Some(self.target_tab()) {
                0.
            } else {
                1.
            };
            let next_light = if next_shine == 0. {
                self.pointer_x.get()
            } else {
                self.light_x.get()
            };
            let previous = (self.position.get(), self.shine.get(), self.light_x.get());
            self.position.set(next_pos);
            self.shine.set(next_shine);
            self.light_x.set(next_light);
            self.commit_wheel()?;
            self.wheel_target.set(None);
            self.animating.set(false);
            if previous != (next_pos, next_shine, next_light) {
                self.paint_tabs()?;
            }
            return Ok(());
        }
        if self.animating.replace(true) {
            return Ok(());
        }
        // One update per presentation, even if many pointer events arrived.
        // Restart from the visible position on reversal or release.
        let weak = Rc::downgrade(self);
        let last = Cell::new(None::<i64>);
        let slide = Cell::new(None::<(f32, f32, f32)>);
        let velocity = Cell::new(0.);
        let result = self.window.widget().add_tick_callback(move |tick| {
            let Some(v) = weak.upgrade() else {
                return false;
            };
            if !tick.widget.get_mapped() {
                v.animating.set(false);
                return false;
            }
            let motion = crate::motion::current_motion_settings();
            let reflections = crate::effects::current_effect_settings()
                .effective_reflections()
                .needs_reflection_pass();
            let end = v.target_tab() as f32;
            let target = if reflections && v.hover.get() == Some(v.target_tab()) {
                0.
            } else {
                1.
            };
            if !motion.effective_motion_enabled() {
                let snapped = v.drag_target.get().unwrap_or(end);
                let next_light = if target == 0. {
                    v.pointer_x.get()
                } else {
                    v.light_x.get()
                };
                let previous = (v.position.get(), v.shine.get(), v.light_x.get());
                v.position.set(snapped);
                v.shine.set(target);
                v.light_x.set(next_light);
                let _ = v.commit_wheel();
                v.wheel_target.set(None);
                if previous != (snapped, target, next_light)
                    && let Err(e) = v.paint_tabs()
                {
                    eprintln!("Start animation: {e}");
                }
                v.animating.set(false);
                return false;
            }
            let Ok(now) = tick.clock.get_frame_time() else {
                v.animating.set(false);
                return false;
            };
            // Icon decoding or a slow first frame must not skip the slide.
            let elapsed = last
                .replace(Some(now))
                .map_or(0., |prev| (now - prev).clamp(0, 50000) as f32 / 1_000_000.);
            let dt = elapsed.min(0.024);
            let previous = (v.position.get(), v.shine.get(), v.light_x.get());
            let step = |x: f32, y: f32, rate: f32| x + (y - x).clamp(-dt * rate, dt * rate);
            // Quick illumination, slower release. Smooth pointer motion on
            // the same clock as the sliding tab, even on high-rate mice.
            let rate_scale = motion.effective_speed_scale();
            v.shine.set(step(
                v.shine.get(),
                target,
                (if target == 0. { 8. } else { 4. }) * rate_scale,
            ));
            let x = if target == 0. {
                v.pointer_x.get()
            } else {
                v.light_x.get()
            };
            let delta = x - v.light_x.get();
            if delta.abs() < 0.004 || v.shine.get() == 1. {
                v.light_x.set(x);
            } else {
                v.light_x.set(x - delta * (-dt * 30. * rate_scale).exp());
            }
            if v.wheel_target.get().is_none() || v.drag_target.get().is_some() {
                velocity.set(0.);
            }
            if let Some(x) = v.drag_target.get() {
                slide.set(None);
                v.position.set(x);
            } else if v.wheel_target.get().is_some() {
                slide.set(None);
                let (position, speed) = input::follow(v.position.get(), end, velocity.get(), elapsed);
                v.position.set(position);
                velocity.set(speed);
                // Rebuild the grid only as the pill arrives. Intermediate
                // categories in a burst never need their icons or layout.
                if (position - end).abs() < 0.1
                    && let Err(e) = v.commit_wheel()
                {
                    eprintln!("Start category: {e}");
                }
                if position == end {
                    v.wheel_target.set(None);
                }
            } else if v.position.get() != end {
                let (from, _, elapsed) = slide
                    .get()
                    .filter(|(_, dest, _)| *dest == end)
                    .unwrap_or((v.position.get(), end, 0.));
                let base_duration = 0.11 + 0.065 * (end - from).abs().sqrt();
                let duration = motion.scale_duration_seconds(base_duration).max(1e-4);
                let elapsed = elapsed + dt;
                let t = (elapsed / duration).min(1.);
                let ease = motion.selector_easing.sample(t);
                v.position.set(if t == 1. {
                    end
                } else {
                    from + (end - from) * ease
                });
                slide.set(Some((from, end, elapsed)));
            }
            if previous != (v.position.get(), v.shine.get(), v.light_x.get())
                && let Err(e) = v.paint_tabs()
            {
                eprintln!("Start animation: {e}");
            }
            let running = v.position.get() != v.drag_target.get().unwrap_or(end)
                || v.shine.get() != target
                || v.light_x.get() != x;
            v.animating.set(running);
            running
        });
        if let Err(e) = result {
            self.animating.set(false);
            return Err(e.into());
        }
        Ok(())
    }
    fn target_tab(&self) -> usize {
        self.wheel_target.get().unwrap_or(self.tab.get())
    }
    fn scroll_category(self: &Rc<Self>, step: i32) -> Result<()> {
        let current = self.target_tab();
        let next = (current as i32 + step).clamp(0, TABS.len() as i32 - 1) as usize;
        if current == next && self.query.editable().text().is_empty() {
            return Ok(());
        }
        self.wheel_target.set(Some(next));
        if !self.query.editable().text().is_empty() {
            self.commit_wheel()?;
        }
        self.animate()
    }
    fn commit_wheel(&self) -> Result<()> {
        if let Some(next) = self.wheel_target.get()
            && (self.tab.get() != next || !self.query.editable().text().is_empty())
        {
            self.apply_category(next, self.tabs.iter().any(|b| b.widget().is_focus()))?;
        }
        Ok(())
    }
    fn select(self: &Rc<Self>, i: usize, focus: bool) -> Result<()> {
        self.wheel_target.set(None);
        self.apply_category(i, focus)?;
        self.animate()
    }
    fn apply_category(&self, i: usize, focus: bool) -> Result<()> {
        let old = self.tab.replace(i);
        if self.query.editable().text().is_empty() {
            if i != old {
                self.filter()?;
            }
        } else {
            self.query.set_text("")?;
        }
        if focus {
            self.tabs[i].widget().grab_focus()?;
        }
        Ok(())
    }
}
#[path = "start_input.rs"]
mod input;

fn clip_corners(
    window: &Window,
    app: &App,
    p: &PanelPlacement,
    bounds: PixelRect,
    tail: Option<Tail>,
) -> Result<()> {
    use crate::x11::{X11NativeDesktopOperation, X11ShapeKind};
    let native = window
        .widget()
        .get_window()
        .ok_or("Start window unavailable")?;

    let density = p.scale.numerator() as f32 / p.scale.denominator() as f32;
    let shape = glass::outline(bounds, density, tail)?;
    app.runtime.context().wait_future(
        app.display
            .native_operation(X11NativeDesktopOperation::ShapeSet {
                window: native.native_window(),
                kind: X11ShapeKind::Bounding,
                rectangles: Some(shape),
                x: 0,
                y: 0,
            }),
        NATIVE_TIMEOUT,
    )??;
    Ok(())
}

pub(super) fn release_popup_grabs(app: &App) {
    release_grabs(&app.runtime, &app.display);
}

fn release_grabs(runtime: &ApplicationRuntime, display: &GdkNativeDisplay) {
    // A Wayland grab ends with its popup. An ungrab could already hit the next popup's.
    if display.is_wayland() {
        return;
    }
    let _ = runtime
        .context()
        .wait_future(display.keyboard_ungrab(0), NATIVE_TIMEOUT);
    let _ = runtime
        .context()
        .wait_future(display.pointer_ungrab(0), NATIVE_TIMEOUT);
}

impl App {
    fn panel_window(&self, output: &str) -> Option<Window> {
        let surfaces = self.surfaces.try_borrow().ok()?;
        let surface = surfaces
            .values()
            .find(|s| s.placement.as_ref().is_some_and(|p| p.output == output))?;
        surface.panel.clone()
    }
}

/// Give a popup its place beside the panel before it is shown.
fn prepare_popup(
    window: &Window,
    app: &App,
    p: &PanelPlacement,
    bounds: PixelRect,
    kind: GdkWindowTypeHint,
    tail: Option<Tail>,
) -> Result<()> {
    let widget = window.widget();
    widget.realize()?;
    let native = widget.get_window().ok_or("Start window unavailable")?;
    let ctx = app.runtime.context();
    native.set_scale_factor(p.scale)?;
    if app.display.is_wayland() {
        // Only a popup of the panel can be placed; without a panel this stays a window.
        if let Some(panel) = app.panel_window(&p.output) {
            window.set_transient_for(Some(&panel))?;
            ctx.wait_future(native.set_override_redirect(true), NATIVE_TIMEOUT)??;
        }
    } else {
        ctx.wait_future(native.set_override_redirect(true), NATIVE_TIMEOUT)??;
    }
    ctx.wait_future(native.set_type_hint(kind), NATIVE_TIMEOUT)??;
    ctx.wait_future(native.set_skip_taskbar_hint(true), NATIVE_TIMEOUT)??;
    ctx.wait_future(
        window
            .native_adapter()
            .ok_or("Missing Start adapter")?
            .set_physical_bounds(Some(bounds)),
        NATIVE_TIMEOUT,
    )??;
    if !app.display.is_wayland() {
        clip_corners(window, app, p, bounds, tail)?;
    }
    Ok(())
}

fn show_popup(
    window: &Window,
    app: &App,
    p: &PanelPlacement,
    bounds: PixelRect,
    tail: Option<Tail>,
) -> Result<()> {
    prepare_popup(window, app, p, bounds, GdkWindowTypeHint::PopupMenu, tail)?;
    let widget = window.widget();
    let native = widget.get_window().ok_or("Start window unavailable")?;
    let ctx = app.runtime.context();
    // On Wayland, mapping a panel popup acquires exclusive keyboard interactivity
    // immediately inside widget.show(), and compositor popup_done emits
    // mapping_changed(false) (NOT Event::Unmap). Destroying the popup then
    // gives the keyboard back.
    let grabbed = Rc::new(Cell::new(true));
    {
        let display = app.display.clone();
        let runtime = app.runtime.clone();
        let main_loop = app.session_application.main_loop();
        let popup_weak = window.downgrade();
        let grabbed_flag = grabbed.clone();
        widget.connect_mapping_changed(move |change| {
            if !change.current && grabbed_flag.replace(false) {
                release_grabs(&runtime, &display);
                let popup_weak = popup_weak.clone();
                let _ = main_loop.idle_add(move || {
                    if let Some(win) = popup_weak.upgrade()
                        && !win.widget().is_destroyed()
                    {
                        win.widget().destroy();
                    }
                    false
                });
            }
        })?;
    }
    {
        let display = app.display.clone();
        let runtime = app.runtime.clone();
        let grabbed_flag = grabbed.clone();
        widget.connect_changed(move |change| {
            if matches!(change, crate::widget::WidgetChange::Destroyed)
                && grabbed_flag.replace(false)
            {
                release_grabs(&runtime, &display);
            }
        })?;
    }
    widget.show()?;
    if !widget.get_mapped() {
        grabbed.set(false);
        release_popup_grabs(app);
        return Ok(());
    }
    ctx.wait_future(native.raise(), NATIVE_TIMEOUT)??;
    // Override-redirect popups are outside the WM's activation list.
    // Like a native menu, hold keyboard focus only until unmap.
    let keyboard = ctx.wait_future(
        native.keyboard_grab(false, crate::x11::X11FocusTime::current_time()),
        NATIVE_TIMEOUT,
    )??;
    if keyboard.status != crate::x11::X11CoreGrabStatus::Success {
        grabbed.set(false);
        release_popup_grabs(app);
        return Err("Could not acquire Start popup keyboard".into());
    }
    // Use owner events within the menu and redirect outside clicks to
    // this popup. X11 releases the pointer when the popup is unmapped.
    const PRESS_RELEASE: u16 = (1 << 2) | (1 << 3);
    let grab = ctx.wait_future(
        native.pointer_grab(
            true,
            PRESS_RELEASE,
            None,
            None,
            crate::x11::X11FocusTime::current_time(),
        ),
        NATIVE_TIMEOUT,
    )??;
    if grab.status != crate::x11::X11CoreGrabStatus::Success {
        grabbed.set(false);
        release_popup_grabs(app);
        return Err("Could not acquire Start popup pointer".into());
    }
    Ok(())
}

/// Where a panel popup belongs: its panel placement, edge, and trigger button bounds.
#[derive(Clone, Debug)]
pub(in crate::session_host) struct PanelAnchor {
    pub placement: PanelPlacement,
    pub edge: PanelEdge,
    pub button: Option<PixelRect>,
}

impl PanelAnchor {
    pub(super) fn same_panel(&self, other: &Self) -> bool {
        self.placement == other.placement && self.edge == other.edge
    }
}

/// Another popup of the panel with the glass, opacity and rounded corners of Start.
pub(super) struct Sheet {
    pub(super) window: Window,
    glass: Rc<RefCell<Image>>,
    placement: PanelPlacement,
    /// The window and the glass in it. A Wayland popup cannot move, so its window keeps the
    /// largest size and is transparent where the glass ends.
    bounds: Cell<Option<[PixelRect; 2]>>,
    /// Where the glass begins in the window, and its size.
    area: Rc<Cell<GdkRectangle>>,
    tail: Cell<Option<Tail>>,
}

impl Sheet {
    pub(super) fn new(app: &App, title: &str, placement: &PanelPlacement) -> Result<Self> {
        let window = Window::with_environment(&app.runtime.window_environment())?;
        window.set_title(Some(title))?;
        window.request_decorated(false)?;
        glass::cut_corners(&window, app)?;
        let widget = window.widget();
        widget.set_app_paintable(true)?;
        widget.set_events(widget.get_events().union(Mask::BUTTON_PRESS))?;
        let sheet = Self {
            window,
            glass: Rc::new(RefCell::new(Image::new())),
            placement: placement.clone(),
            bounds: Cell::new(None),
            area: Default::default(),
            tail: Default::default(),
        };
        sheet.show_through(&sheet.window.widget())?;
        Ok(sheet)
    }

    /// Paint the glass in the window, or in a widget with a native window of its own.
    pub(super) fn show_through(&self, widget: &WidgetState) -> Result<()> {
        let (glass, area) = (self.glass.clone(), self.area.clone());
        let window = self.window.widget().downgrade();
        widget.connect_draw(move |draw| {
            let Some(window) = window.upgrade() else {
                return false;
            };
            if let Ok(Some((x, y))) = draw.widget.translate_coordinates(&window, 0, 0) {
                let mut area = area.get();
                area.x -= x;
                area.y -= y;
                let layer = glass.borrow().widget().clone();
                if layer.allocation() != area {
                    let _ = layer.size_allocate(area);
                }
                let _ = layer.draw(&draw.context);
            }
            false
        })?;
        Ok(())
    }

    /// The glass in the coordinates of the window.
    pub(super) fn area(&self) -> GdkRectangle {
        self.area.get()
    }

    /// Close on a pointer press outside the glass (`use_area`) or the window allocation.
    pub(super) fn watch_outside_press(
        &self,
        use_area: bool,
        close: impl Fn() + 'static,
    ) -> Result<()> {
        let area = self.area.clone();
        let window = self.window.widget().downgrade();
        self.window
            .widget()
            .connect_specific_event(Event::ButtonPress, move |press| {
                let Some(at) = press.event.get_coords() else {
                    return false;
                };
                let inside = if use_area {
                    let glass = area.get();
                    let (x, y) = (at.x - f64::from(glass.x), at.y - f64::from(glass.y));
                    (0. ..f64::from(glass.width)).contains(&x)
                        && (0. ..f64::from(glass.height)).contains(&y)
                } else {
                    let Some(window) = window.upgrade() else {
                        return false;
                    };
                    let size = window.allocation();
                    (0. ..f64::from(size.width)).contains(&at.x)
                        && (0. ..f64::from(size.height)).contains(&at.y)
                };
                if !inside {
                    close();
                }
                !inside
            })?;
        Ok(())
    }

    /// Close on Escape or a pointer press outside the sheet.
    pub(super) fn watch_dismiss(
        &self,
        use_area: bool,
        close: impl Fn() + 'static,
    ) -> Result<()> {
        let close = Rc::new(close);
        let on_press = close.clone();
        self.watch_outside_press(use_area, move || on_press())?;
        self.window
            .widget()
            .connect_specific_event(Event::KeyPress, move |key| {
                let escape = key.event.get_keyval() == Some(window_kit::KEY_ESCAPE);
                if escape {
                    close();
                }
                escape
            })?;
        Ok(())
    }

    /// Take the bounds from beside_panel, also while the popup is open.
    pub(super) fn place(&self, app: &App, place: (PixelRect, (i32, i32))) -> Result<()> {
        self.place_within(app, place, place)
    }

    /// Place a popup of this logical size beside its button, and point at the button with a tail
    /// in the gap to the panel. The popup may grow up to the other size while it is open. The
    /// result is the part of the window that the sheet takes without its tail.
    pub(super) fn point_at(
        &self,
        app: &App,
        edge: PanelEdge,
        button: PixelRect,
        [size, most]: [(i32, i32); 2],
    ) -> Result<GdkRectangle> {
        let panel = &self.placement;
        let beside = |size| -> Result<_> {
            let place = beside_panel(panel, edge, Some(button), size)?;
            Ok(place.ok_or("No room beside the panel")?)
        };
        let (sheet, sheet_size) = beside(size)?;
        let side = match edge {
            PanelEdge::Floating if sheet.y() > panel.bounds.y() => PanelEdge::Top,
            PanelEdge::Floating => PanelEdge::Bottom,
            edge => edge,
        };
        let depth = panel.scale.snap_edge(Tail::DEPTH.into())?;
        let room = |(bounds, (w, h)): (PixelRect, (i32, i32))| -> Result<_> {
            let (mut x, mut y) = (bounds.x(), bounds.y());
            let (mut width, mut height) = (bounds.width(), bounds.height());
            let mut size = (w, h);
            if matches!(side, PanelEdge::Left | PanelEdge::Right) {
                width += depth as u32;
                size.0 += Tail::DEPTH;
            } else {
                height += depth as u32;
                size.1 += Tail::DEPTH;
            }
            match side {
                PanelEdge::Left => x -= depth,
                PanelEdge::Top => y -= depth,
                _ => (),
            }
            Ok((PixelRect::new(x, y, width, height)?, size))
        };
        let (middle, length) = match side {
            PanelEdge::Left | PanelEdge::Right => (
                (button.y() + button.bottom()) / 2 - sheet.y(),
                sheet.height(),
            ),
            _ => ((button.x() + button.right()) / 2 - sheet.x(), sheet.width()),
        };
        let length = i64::from(length);
        let corner = panel
            .scale
            .snap_edge(Tail::FROM_CORNER.into())?
            .min(length / 2);
        self.tail.set(Some(Tail {
            side,
            at: middle.clamp(corner, length - corner),
            depth,
        }));
        self.place_within(app, room((sheet, sheet_size))?, room(beside(most)?)?)?;
        let mut area = self.area();
        (area.width, area.height) = sheet_size;
        match side {
            PanelEdge::Left => area.x += Tail::DEPTH,
            PanelEdge::Top => area.y += Tail::DEPTH,
            _ => (),
        }
        Ok(area)
    }

    /// Like place, for a popup that changes its size up to the second bounds while it is open.
    pub(super) fn place_within(
        &self,
        app: &App,
        (bounds, size): (PixelRect, (i32, i32)),
        most: (PixelRect, (i32, i32)),
    ) -> Result<()> {
        let wayland = app.display.is_wayland();
        let (frame, frame_size) = if wayland { most } else { (bounds, size) };
        let old = self.bounds.replace(Some([frame, bounds]));
        if old == Some([frame, bounds]) {
            return Ok(());
        }
        let prefs = Preferences::load(app);
        self.glass.replace(glass::surface(
            bounds,
            size,
            &self.placement,
            prefs.opacity as f32 / 100.,
            prefs.blur,
            self.tail
                .get()
                .map_or(glass::Detail::None, glass::Detail::Tail),
            wayland,
        )?);
        let scale = self.placement.scale;
        self.area.set(GdkRectangle {
            x: scale.unscale_edge(bounds.x() - frame.x())? as i32,
            y: scale.unscale_edge(bounds.y() - frame.y())? as i32,
            width: size.0,
            height: size.1,
        });
        let widget = self.window.widget();
        if !widget.get_mapped() {
            prefer_large_image_renderer(&self.window, frame.width(), frame.height());
            self.window.set_default_size(frame_size.0, frame_size.1);
            return Ok(());
        }
        if old.is_none_or(|[old, _]| old != frame) {
            app.runtime.context().wait_future(
                self.window
                    .native_adapter()
                    .ok_or("Missing popup adapter")?
                    .set_physical_bounds(Some(frame)),
                NATIVE_TIMEOUT,
            )??;
        }
        if !wayland {
            clip_corners(&self.window, app, &self.placement, bounds, self.tail.get())?;
        }
        widget.queue_resize()?;
        widget.queue_draw()?;
        Ok(())
    }

    pub(super) fn show(&self, app: &App) -> Result<()> {
        let [frame, _] = self.bounds.get().ok_or("Popup without a place")?;
        show_popup(&self.window, app, &self.placement, frame, self.tail.get())
    }

    /// Show it without taking the keyboard or the pointer from anything.
    pub(super) fn show_aside(&self, app: &App) -> Result<()> {
        let [frame, _] = self.bounds.get().ok_or("Popup without a place")?;
        self.window.set_accept_focus(false);
        let kind = GdkWindowTypeHint::Notification;
        prepare_popup(&self.window, app, &self.placement, frame, kind, None)?;
        let widget = self.window.widget();
        widget.show()?;
        let native = widget.get_window().ok_or("Popup window unavailable")?;
        let context = app.runtime.context();
        context.wait_future(native.raise(), NATIVE_TIMEOUT)??;
        Ok(())
    }

    pub(super) fn close_aside(&self) {
        if !self.window.widget().is_destroyed() {
            self.window.widget().destroy();
        }
    }

    pub(super) fn close(&self, app: &App) {
        if !self.window.widget().is_destroyed() {
            release_popup_grabs(app);
            self.window.widget().destroy();
        }
    }
}

fn request_lock(
    policy: crate::session_actions::ActionPolicy,
    observed: Option<crate::session_actions::ActionSnapshot>,
) {
    use crate::session_actions::*;
    std::thread::spawn(move || {
        let result = (|| -> std::io::Result<()> {
            let mut bus = crate::desktop_bus::DesktopBusConnection::connect_session()
                .map_err(std::io::Error::other)?;
            let observed = observed.unwrap_or_else(|| {
                let paths = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                    .collect::<Vec<_>>();
                discover(&mut bus, find_lock_helper(&paths))
            });
            dispatch(&mut bus, &observed, SessionAction::Lock, &policy, false)
        })();
        if let Err(e) = result {
            eprintln!("Lock screen: {e}")
        }
    });
}
