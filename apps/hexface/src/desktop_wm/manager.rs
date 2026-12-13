//! Module: hexface.desktop_wm.manager
//! Purpose: Own native WM policy with general panel reservations over installed SDK primitives.
//! Created: 2026-12-06
//! Architecture: Adapted from the installed HexTk 0.5.0-1 Rust WM, LGPL-2.0-or-later.
//! Hexface owns policy; X11, snapping, rendering and text use the installed SDK's public APIs.
//! reports/hexface-wm-policy-baseline.json pins the original sources and application boundary.

use crate::desktop_panel::layout::PanelEdge;
use crate::desktop_panel::reservation::{
    PanelReservation, RESERVATION_CAPABILITY, RESERVATION_PROPERTY, RESERVATION_VERSION,
};
use crate::desktop_snap::{
    DesktopSnapConstraints, DesktopSnapController, DesktopSnapDragAnchor,
    DesktopSnapInteractionKind, DesktopSnapLayout, DesktopSnapPoint, DesktopSnapPreviewGeometry,
    DesktopSnapRequest, DesktopSnapRestoreGeometry, DesktopSnapSize, DesktopSnapState,
    DesktopSnapTarget, SNAP_DRAG_ACTIVATION_LOGICAL, SNAP_LAYOUTS_PROPERTY, SNAP_PREVIEW_PROPERTY,
    SNAP_PROTOCOL_VERSION, SNAP_REQUEST_PROPERTY, SNAP_STATE_PROPERTY,
};
use crate::geometry::{PixelDimensions, PixelRect};
use crate::scaling::ScaleFactor;
use crate::surface::{CpuSurface, RgbaPixel};
use crate::window_decoration::DecorationTheme;
use crate::wm_preferences::{
    TitleAction, TitleAlignment, WmPreferences, activation_allowed, timestamp_at_least,
};
use crate::x11::drag_grab::X11DragGrabLease;
use crate::x11::outputs::X11OutputOptions;
use crate::x11::wm::{X11WmConfigure, X11WmRequest};
use crate::x11::*;
use crate::xfconf::XfconfChannel;
use std::collections::VecDeque;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

mod actions;
mod cycle;
mod focus_clicks;
mod hung;
mod keyboard;
mod picker;
mod preview;
mod protocol_wire;
mod protocols;
mod session;
mod task_view;
mod window_menu;

pub const OUTPUT_WORKAREAS_PROPERTY: &[u8] = b"_HEXTK_OUTPUT_WORKAREAS";
pub const PANEL_RESERVATION_PROPERTY: &[u8] = b"_HEXTK_PANEL_RESERVATION";
pub const WORKAREA_VERSION: u32 = 1;
pub const WORKAREA_RECORD_WORDS: usize = 8;
pub const FRAME_BORDER_LOGICAL: i64 = 4;
pub const FRAME_TITLE_LOGICAL: i64 = 32;
const MIDDLE_BUTTON: u8 = 2;
const THEME_REFRESH: Duration = Duration::from_secs(2);
const SERVER_TIME_PROPERTY: &[u8] = b"_HEXFACE_WM_SERVER_TIME";
const STATE_HINT: u32 = 1 << 1;
const TITLE_FONT_LOGICAL: f64 = 13.0;
const TITLE_MARGIN_LOGICAL: f64 = 10.0;
const POINTS_PER_INCH: f64 = 72.0;
const FONT_BASELINE_DPI: u32 = 96;
const MAX_TITLE_FONT_LOGICAL: f64 = 256.0;
const MAX_TITLE_CHARACTERS: usize = 128;
const MAX_CLIENTS: usize = 1024;
use crate::workspaces::ACTIVE_WORKSPACE_LIMIT;
pub(super) const DEFAULT_WORKSPACES: u32 = ACTIVE_WORKSPACE_LIMIT;
const ALL_WORKSPACES: u32 = u32::MAX;
const ICCCM_NORMAL: u32 = 1;
const ICCCM_ICONIC: u32 = 3;
const MOTIF_DECORATIONS: u32 = 1 << 1;
const HINT_MIN_SIZE: u32 = 1 << 4;
const HINT_MAX_SIZE: u32 = 1 << 5;
const HINT_RESIZE_INC: u32 = 1 << 6;
const HINT_ASPECT: u32 = 1 << 7;
const HINT_BASE_SIZE: u32 = 1 << 8;
const INPUT_HINT: u32 = 1;
const WINDOW_GROUP_HINT: u32 = 1 << 6;
const POSITION_HINTS: u32 = (1 << 0) | (1 << 2);
const WIN_GRAVITY_HINT: u32 = 1 << 9;
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const REFRESH_INTERVAL: Duration = Duration::from_millis(250);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_EVENT_BATCH: usize = 256;
const RECOVERY_CAPACITY_GROWTH: u32 = 2;
const PRIMARY_BUTTON: u8 = 1;
const KEYSYM_ESCAPE: u32 = 0xff1b;
const EDGE_LEFT: u8 = 1;
const EDGE_RIGHT: u8 = 2;
const EDGE_TOP: u8 = 4;
const EDGE_BOTTOM: u8 = 8;
const MOVERESIZE_MOVE: u32 = 8;
const MOVERESIZE_CANCEL: u32 = 11;
const MOVERESIZE_KEYBOARD_SIZE: u32 = 9;
const MOVERESIZE_KEYBOARD_MOVE: u32 = 10;
const KEYSYM_RETURN: u32 = 0xff0d;
const KEYSYM_SPACE: u32 = 0x20;
const KEYSYM_LEFT: u32 = 0xff51;
const KEYSYM_UP: u32 = 0xff52;
const KEYSYM_RIGHT: u32 = 0xff53;
const KEYSYM_DOWN: u32 = 0xff54;
const SHIFT_MASK: u16 = 1;
const CONTROL_MASK: u16 = 4;
const CORE_MODIFIER_MASK: u16 = 255;
const RESIZE_BUTTON: u8 = 3;
const KEY_MOVE_STEP: i64 = 16;
const KEY_FAST_STEP: i64 = 32;
const BAD_WINDOW: u8 = 3;
const NORMAL_CROSSING: u8 = 0;

pub type DesktopWmResult<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesktopWmOutput {
    pub name: String,
    pub bounds: PixelRect,
    pub scale: ScaleFactor,
    pub primary: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DesktopFrameExtents {
    pub left: u32,
    pub right: u32,
    pub top: u32,
    pub bottom: u32,
}

impl DesktopFrameExtents {
    pub fn for_scale(scale: ScaleFactor, decorated: bool, fullscreen: bool) -> Self {
        if !decorated || fullscreen {
            return Self::default();
        }
        let border = scale
            .snap_edge(FRAME_BORDER_LOGICAL)
            .expect("bounded frame border") as u32;
        let title = scale
            .snap_edge(FRAME_TITLE_LOGICAL)
            .expect("bounded frame title") as u32;
        Self {
            left: border,
            right: border,
            top: title,
            bottom: border,
        }
    }

    pub fn outer(self, client: PixelRect) -> PixelRect {
        rect(
            client.x() - i64::from(self.left),
            client.y() - i64::from(self.top),
            client.width().saturating_add(self.left + self.right),
            client.height().saturating_add(self.top + self.bottom),
        )
    }

    pub fn inner(self, frame: PixelRect) -> PixelRect {
        rect(
            frame.x() + i64::from(self.left),
            frame.y() + i64::from(self.top),
            frame.width().saturating_sub(self.left + self.right).max(1),
            frame.height().saturating_sub(self.top + self.bottom).max(1),
        )
    }

    fn words(self) -> Vec<u32> {
        vec![self.left, self.right, self.top, self.bottom]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DesktopReservationEdge {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DesktopReservation {
    pub bounds: PixelRect,
    pub edge: DesktopReservationEdge,
}

/// Reservations are physical root rectangles with inclusive strut ranges converted to half-open
/// bounds at the wire boundary. Internal-edge panels affect only their own output.
pub fn desktop_workarea(output: PixelRect, reservations: &[DesktopReservation]) -> PixelRect {
    if output.is_empty() {
        return output;
    }
    let (mut left, mut top, mut right, mut bottom) =
        (output.x(), output.y(), output.right(), output.bottom());
    for reservation in reservations {
        let Some(area) = output.intersection(reservation.bounds) else {
            continue;
        };
        match reservation.edge {
            DesktopReservationEdge::Left if area.x() == output.x() => left = left.max(area.right()),
            DesktopReservationEdge::Right if area.right() == output.right() => {
                right = right.min(area.x())
            }
            DesktopReservationEdge::Top if area.y() == output.y() => top = top.max(area.bottom()),
            DesktopReservationEdge::Bottom if area.bottom() == output.bottom() => {
                bottom = bottom.min(area.y())
            }
            _ => (),
        }
    }
    left = left.min(output.right() - 1);
    top = top.min(output.bottom() - 1);
    right = right.max(left + 1).min(output.right());
    bottom = bottom.max(top + 1).min(output.bottom());
    rect(left, top, (right - left) as u32, (bottom - top) as u32)
}

/// Resolve a published per-output rectangle only when its complete record and native bounds
/// agree. An invalid extension is ignored so another WM's standard workarea remains usable.
pub fn published_workarea(words: &[u32], bounds: PixelRect) -> Option<PixelRect> {
    if words.first() != Some(&WORKAREA_VERSION) || (words.len() - 1) % WORKAREA_RECORD_WORDS != 0 {
        return None;
    }
    if (words.len() - 1) / WORKAREA_RECORD_WORDS > crate::x11::outputs::MAX_X11_OUTPUTS {
        return None;
    }
    let mut found = None;
    for record in words[1..].chunks_exact(WORKAREA_RECORD_WORDS) {
        let output = wire_rect(&record[..4])?;
        let area = wire_rect(&record[4..])?;
        if output.intersection(area) != Some(area) || area.is_empty() {
            return None;
        }
        if output == bounds {
            if found.is_some() {
                return None;
            }
            found = Some(area);
        }
    }
    found
}

fn rect(x: i64, y: i64, width: u32, height: u32) -> PixelRect {
    PixelRect::new(x, y, width, height).expect("bounded X11 rectangle")
}

fn wire_rect(words: &[u32]) -> Option<PixelRect> {
    if words.len() != 4 {
        return None;
    }
    PixelRect::new(
        i64::from(words[0] as i32),
        i64::from(words[1] as i32),
        words[2],
        words[3],
    )
    .ok()
}

fn rectangle_words(area: PixelRect) -> [u32; 4] {
    [
        area.x() as i32 as u32,
        area.y() as i32 as u32,
        area.width(),
        area.height(),
    ]
}

fn geometry(area: PixelRect) -> X11WindowGeometry {
    X11WindowGeometry {
        x: area.x().clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16,
        y: area.y().clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16,
        width: area.width().clamp(1, u32::from(u16::MAX)) as u16,
        height: area.height().clamp(1, u32::from(u16::MAX)) as u16,
    }
}

fn normal_on_output(
    bounds: PixelRect,
    old: ScaleFactor,
    output: &DesktopWmOutput,
    area: PixelRect,
) -> PixelRect {
    let dimension = |size: u32| {
        old.rescale_edge(i64::from(size), output.scale)
            .unwrap_or(1)
            .max(1) as u32
    };
    clamp_frame(
        rect(
            bounds.x(),
            bounds.y(),
            dimension(bounds.width()),
            dimension(bounds.height()),
        ),
        area,
    )
}

fn output_rank(output: &DesktopWmOutput, bounds: PixelRect) -> (u64, std::cmp::Reverse<u64>, bool) {
    let overlap = output
        .bounds
        .intersection(bounds)
        .map_or(0, |r| u64::from(r.width()) * u64::from(r.height()));
    let distance = (output.bounds.x() - bounds.x())
        .unsigned_abs()
        .saturating_add((output.bounds.y() - bounds.y()).unsigned_abs());
    (overlap, std::cmp::Reverse(distance), output.primary)
}

fn position_frame(frame: PixelRect, area: PixelRect) -> PixelRect {
    crate::window_placement::keep_visible(frame, area)
}

fn clamp_frame(frame: PixelRect, area: PixelRect) -> PixelRect {
    let width = frame.width().min(area.width()).max(1);
    let height = frame.height().min(area.height()).max(1);
    rect(
        frame.x().clamp(area.x(), area.right() - i64::from(width)),
        frame.y().clamp(area.y(), area.bottom() - i64::from(height)),
        width,
        height,
    )
}

#[derive(Clone, Copy, Debug)]
struct SizeHints {
    min: Option<(u32, u32)>,
    max: Option<(u32, u32)>,
    base: (u32, u32),
    increment: (u32, u32),
    aspect: Option<[u32; 4]>,
    aspect_base: (u32, u32),
}

impl Default for SizeHints {
    fn default() -> Self {
        Self {
            min: None,
            max: None,
            base: (0, 0),
            increment: (1, 1),
            aspect: None,
            aspect_base: (0, 0),
        }
    }
}

impl SizeHints {
    fn from_words(words: &[u32]) -> Self {
        if words.len() < X11_NORMAL_SIZE_HINT_WORDS {
            return Self::default();
        }
        let flags = words[0];
        let positive = |value: u32| value > 0 && value <= i32::MAX as u32;
        let pair = |flag: u32, x: usize, y: usize| {
            (flags & flag != 0 && positive(words[x]) && positive(words[y]))
                .then_some((words[x], words[y]))
        };
        let explicit_base = (flags & HINT_BASE_SIZE != 0
            && words[15] <= i32::MAX as u32
            && words[16] <= i32::MAX as u32)
            .then_some((words[15], words[16]));
        let min = pair(HINT_MIN_SIZE, 5, 6).or(explicit_base);
        Self {
            min,
            max: pair(HINT_MAX_SIZE, 7, 8),
            base: explicit_base.or(min).unwrap_or_default(),
            increment: pair(HINT_RESIZE_INC, 9, 10).unwrap_or((1, 1)),
            aspect: (flags & HINT_ASPECT != 0
                && words[11..15].iter().all(|n| positive(*n))
                && u64::from(words[11]) * u64::from(words[14])
                    <= u64::from(words[13]) * u64::from(words[12]))
            .then_some([words[11], words[12], words[13], words[14]]),
            aspect_base: explicit_base.unwrap_or_default(),
        }
    }

    fn snap_constraints(self) -> DesktopSnapConstraints {
        let size = |(width, height)| DesktopSnapSize { width, height };
        DesktopSnapConstraints {
            minimum: size(self.min.unwrap_or((1, 1))),
            maximum: self.max.map(size),
            base: size(self.base),
            increment: size(self.increment),
            aspect: self.aspect,
            aspect_base: size(self.aspect_base),
        }
    }

    fn constrain(self, area: PixelRect) -> PixelRect {
        let axis = |value: u32, min: u32, max: u32, base: u32, increment: u32| {
            let cap = value.min(max).max(1);
            let minimum = min.min(cap).max(1);
            let size = cap.max(minimum);
            if size >= base {
                (base + (size - base) / increment.max(1) * increment.max(1)).clamp(minimum, cap)
            } else {
                size
            }
        };
        let min = self.min.unwrap_or((1, 1));
        let max = self.max.unwrap_or((u32::MAX, u32::MAX));
        let mut width = axis(area.width(), min.0, max.0, self.base.0, self.increment.0);
        let mut height = axis(area.height(), min.1, max.1, self.base.1, self.increment.1);
        if let Some([min_x, min_y, max_x, max_y]) = self.aspect {
            if u64::from(width) * u64::from(min_y) < u64::from(height) * u64::from(min_x) {
                height = axis(
                    (u64::from(width) * u64::from(min_y) / u64::from(min_x)).max(1) as u32,
                    1,
                    max.1,
                    self.base.1,
                    self.increment.1,
                );
            }
            if u64::from(width) * u64::from(max_y) > u64::from(height) * u64::from(max_x) {
                width = axis(
                    (u64::from(height) * u64::from(max_x) / u64::from(max_y)).max(1) as u32,
                    1,
                    max.0,
                    self.base.0,
                    self.increment.0,
                );
            }
        }
        rect(area.x(), area.y(), width, height)
    }

    fn constrain_normal(self, requested: PixelRect) -> PixelRect {
        let minimum = self.min.unwrap_or((1, 1));
        self.constrain(rect(
            requested.x(),
            requested.y(),
            requested.width().max(minimum.0),
            requested.height().max(minimum.1),
        ))
    }

    // Grow the requested capacity only when a legal size needs more room than the workarea.
    // Strict shared fitting preserves minimum, base, increment and aspect constraints. Invalid
    // or natively unrepresentable hints use bounded normal geometry so recovery stays reachable.
    fn constrain_recovery(self, requested: PixelRect, limit: DesktopSnapSize) -> PixelRect {
        let constraints = self.snap_constraints();
        let mut capacity = DesktopSnapSize {
            width: requested
                .width()
                .max(constraints.minimum.width)
                .max(constraints.base.width)
                .clamp(1, limit.width),
            height: requested
                .height()
                .max(constraints.minimum.height)
                .max(constraints.base.height)
                .clamp(1, limit.height),
        };
        loop {
            if let Ok(size) = constraints.fit(capacity) {
                return rect(requested.x(), requested.y(), size.width, size.height);
            }
            let next = DesktopSnapSize {
                width: capacity
                    .width
                    .saturating_mul(RECOVERY_CAPACITY_GROWTH)
                    .min(limit.width),
                height: capacity
                    .height
                    .saturating_mul(RECOVERY_CAPACITY_GROWTH)
                    .min(limit.height),
            };
            if next == capacity {
                let normal = self.constrain_normal(requested);
                return rect(
                    normal.x(),
                    normal.y(),
                    normal.width().min(limit.width),
                    normal.height().min(limit.height),
                );
            }
            capacity = next;
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum ClientLayer {
    Desktop,
    Below,
    Normal,
    Above,
    Dock,
    Fullscreen,
}

struct Client {
    window: X11PeerWindow,
    frame: X11Window,
    gc: X11GraphicsContext,
    bounds: PixelRect,
    normal: PixelRect,
    normal_scale: ScaleFactor,
    snap_restore: Option<DesktopSnapRestoreGeometry>,
    fullscreen_snap: Option<DesktopSnapTarget>,
    snap_output: String,
    output: String,
    scale: ScaleFactor,
    extents: DesktopFrameExtents,
    decorated: bool,
    dock: bool,
    desktop: bool,
    minimized: bool,
    show_hidden: bool,
    mapped: bool,
    horizontal: bool,
    vertical: bool,
    fullscreen: bool,
    fullscreen_monitors: Option<[u32; 4]>,
    workspace: u32,
    states: BTreeSet<u32>,
    hints: SizeHints,
    functions: crate::wm_actions::WindowCapabilities,
    urgent: bool,
    urgency_acknowledged: bool,
    attention_requested: bool,
    gravity: crate::window_geometry::WindowGravity,
    user_position: bool,
    relationship: crate::window_groups::WindowRelationship,
    accepts_focus: bool,
    title: String,
    original_border: u16,
    ignored_unmaps: u32,
    cursor: Option<X11CursorLease>,
}

#[derive(Clone, Copy)]
struct DragRestore {
    bounds: PixelRect,
    normal: PixelRect,
    normal_scale: ScaleFactor,
    horizontal: bool,
    vertical: bool,
    snap: Option<DesktopSnapTarget>,
    snap_restore: Option<DesktopSnapRestoreGeometry>,
}

#[derive(Clone, Copy)]
struct Drag {
    client: u32,
    root_x: i16,
    root_y: i16,
    bounds: PixelRect,
    edges: u8,
    lease: X11DragGrabLease,
    restore: DragRestore,
    activation_distance: i64,
    moved: bool,
    automatic_snap: bool,
    logical_restore: Option<DesktopSnapRestoreGeometry>,
    anchor: DesktopSnapDragAnchor,
    detached: bool,
    restored_scale: ScaleFactor,
    pointer: DesktopSnapPoint,
    keyboard: bool,
    key_hold: u16,
    release_button: u8,
}

/// The manager is deliberately independent of the component host's connection and widgets.
/// Closing it releases redirect ownership; core save sets preserve live application windows.
pub struct DesktopWindowManager {
    connection: X11Connection,
    root: X11PeerWindow,
    check: X11Window,
    atoms: BTreeMap<Vec<u8>, X11Atom>,
    clients: BTreeMap<u32, Client>,
    order: Vec<u32>,
    mapping_order: Vec<u32>,
    groups: crate::window_groups::WindowGroups,
    focus_history: Vec<u32>,
    cycle: Option<cycle::WindowCycle>,
    overview: Option<task_view::Overview>,
    overview_preferences: Option<std::path::PathBuf>,
    cycle_preferences: crate::window_cycle::CyclePreferences,
    session: session::SessionState,
    protocols: protocols::ProtocolState,
    selection: Option<X11Atom>,
    stopped: bool,
    pending_events: VecDeque<X11ServerMessage>,
    server_timestamp: u32,
    ownership_timestamp: u32,
    last_user_time: u32,
    focus_timestamp: u32,
    preferences: WmPreferences,
    magnetic_preferences: crate::window_magnetism::MagneticPreferences,
    preference_channel: Option<XfconfChannel>,
    preference_retry: Instant,
    decoration_theme: DecorationTheme,
    theme_refresh: Instant,
    focus_clicks: Option<focus_clicks::FocusClicks>,
    display_name: Option<String>,
    click_retry: Instant,
    pending_focus: Option<(u32, u32, Instant)>,
    pending_raise: Option<(u32, Instant)>,
    last_title_click: Option<(u32, u32, i16, i16)>,
    pending_title_action: Option<(u32, TitleAction)>,
    pressed_button: Option<(u32, u8)>,
    hover_button: Option<(u32, u8)>,
    window_menu: Option<window_menu::WindowMenu>,
    outputs: Vec<DesktopWmOutput>,
    monitors: Vec<PixelRect>,
    reservations: Vec<(u32, DesktopReservation)>,
    published: BTreeMap<Vec<u8>, Vec<u32>>,
    active: Option<u32>,
    workspace: u32,
    workspace_count: u32,
    showing_desktop: bool,
    desktop_previous_active: Option<u32>,
    drag: Option<Drag>,
    snapping: DesktopSnapController,
    keyboard: keyboard::SnapKeyboard,
    preview: Option<preview::SnapPreview>,
    picker: Option<picker::LayoutPicker>,
    picker_hover: Option<picker::PickerHover>,
    font_map: crate::font_chooser::FontMap,
    color: Option<crate::color_policy::ColorFeed>,
    color_token: Option<crate::color_policy::PolicyToken>,
    renderer: crate::Renderer,
    appearance_path: Option<std::path::PathBuf>,
    appearance: crate::desktop_scale_bridge::DesktopScaleBridgeProfile,
    cursor_search: crate::gdk_desktop::GdkCursorThemeSearch,
}

impl DesktopWindowManager {
    pub fn connect(name: &str) -> DesktopWmResult<Self> {
        Self::connect_seeded(name, DEFAULT_WORKSPACES)
    }

    pub(super) fn connect_seeded(name: &str, count: u32) -> DesktopWmResult<Self> {
        let display = X11Display::parse(name)?;
        let cookie = crate::toolkit_init::xauthority_cookie(name);
        let mut manager = Self::new_seeded(
            X11Connection::connect(display, cookie.as_ref(), IO_TIMEOUT)?,
            count,
            protocol_wire::SyncCounters::connect(name).unwrap_or_else(|error| {
                eprintln!("Hexface XSync unavailable: {error}");
                None
            }),
        )?;
        manager.display_name = Some(name.into());
        manager.color = Some(crate::color_policy::ColorFeed::start(
            name,
            "window-manager",
        ));
        match focus_clicks::FocusClicks::connect(name) {
            Ok(mut clicks) => {
                for id in manager.clients.keys().copied() {
                    clicks.add(id)?;
                }
                manager.focus_clicks = Some(clicks);
            }
            Err(e) => return Err(e.into()),
        }
        Ok(manager)
    }

    pub fn new(connection: X11Connection) -> DesktopWmResult<Self> {
        Self::new_seeded(connection, DEFAULT_WORKSPACES, None)
    }

    fn new_seeded(
        mut connection: X11Connection,
        count: u32,
        counters: Option<protocol_wire::SyncCounters>,
    ) -> DesktopWmResult<Self> {
        if !(1..=ACTIVE_WORKSPACE_LIMIT).contains(&count) {
            return Err("Invalid initial workspace count".into());
        }
        connection.claim_window_manager()?;
        let root = connection.peer_window(connection.screen().root)?;
        let (check, _, _) = connection.create_output_window(
            root,
            X11WindowGeometry {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            X11EventMask::PROPERTY_CHANGED,
            true,
        )?;
        let mut manager = Self {
            connection,
            root,
            check,
            atoms: BTreeMap::new(),
            clients: BTreeMap::new(),
            order: Vec::new(),
            mapping_order: Vec::new(),
            groups: Default::default(),
            focus_history: Vec::new(),
            cycle: None,
            overview: None,
            overview_preferences: None,
            cycle_preferences: Default::default(),
            session: Default::default(),
            protocols: protocols::ProtocolState::with_counters(counters),
            selection: None,
            stopped: false,
            pending_events: VecDeque::new(),
            server_timestamp: 0,
            ownership_timestamp: 0,
            last_user_time: 0,
            focus_timestamp: 0,
            preferences: WmPreferences::default(),
            magnetic_preferences: crate::window_magnetism::MagneticPreferences::from_values(
                &BTreeMap::new(),
            )?,
            preference_channel: None,
            preference_retry: Instant::now() - THEME_REFRESH,
            decoration_theme: DecorationTheme::default(),
            theme_refresh: Instant::now() - THEME_REFRESH,
            focus_clicks: None,
            display_name: None,
            click_retry: Instant::now(),
            pending_focus: None,
            pending_raise: None,
            last_title_click: None,
            pending_title_action: None,
            pressed_button: None,
            hover_button: None,
            window_menu: None,
            outputs: Vec::new(),
            monitors: Vec::new(),
            reservations: Vec::new(),
            published: BTreeMap::new(),
            active: None,
            workspace: 0,
            workspace_count: count,
            showing_desktop: false,
            desktop_previous_active: None,
            drag: None,
            snapping: DesktopSnapController::default(),
            keyboard: keyboard::SnapKeyboard::default(),
            preview: None,
            picker: None,
            picker_hover: None,
            font_map: crate::system_fonts::default_font_map(),
            color: None,
            color_token: None,
            renderer: crate::Renderer::software(),
            appearance_path: None,
            appearance: crate::desktop_scale_bridge::DesktopScaleBridgeProfile::default(),
            cursor_search: crate::gdk_desktop::GdkCursorThemeSearch::from_environment()?,
        };
        manager.initialize()?;
        manager.install_snap_keyboard()?;
        Ok(manager)
    }

    pub fn set_appearance_path(&mut self, path: std::path::PathBuf) {
        self.appearance_path = Some(path);
    }

    fn atom(&mut self, name: &[u8]) -> DesktopWmResult<X11Atom> {
        if let Some(atom) = self.atoms.get(name) {
            return Ok(*atom);
        }
        let atom = self
            .connection
            .intern_atom(&X11AtomName::new(name.to_vec())?, false)?
            .ok_or("WM atom unavailable")?;
        self.atoms.insert(name.to_vec(), atom);
        Ok(atom)
    }

    fn words(
        &mut self,
        window: X11PeerWindow,
        name: &[u8],
        kind: &[u8],
    ) -> DesktopWmResult<Vec<u32>> {
        let atom = self.atom(name)?;
        let kind = self.atom(kind)?;
        let p = self.connection.get_property(
            window,
            atom,
            Some(kind),
            0,
            (MAX_X11_PROPERTY_BYTES / size_of::<u32>()) as u32,
            false,
        )?;
        if p.property_type.is_none() {
            return Ok(Vec::new());
        }
        if p.format != 32 || p.bytes_after != 0 || p.property_type != Some(kind) {
            return Ok(Vec::new());
        }
        Ok(p.data
            .map(|data| {
                data.encoded()
                    .chunks_exact(size_of::<u32>())
                    .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
                    .collect()
            })
            .unwrap_or_default())
    }

    fn set_words(
        &mut self,
        window: X11PeerWindow,
        name: &[u8],
        kind: &[u8],
        words: &[u32],
    ) -> DesktopWmResult<()> {
        let atom = self.atom(name)?;
        let kind = self.atom(kind)?;
        self.connection.change_peer_property(
            window,
            atom,
            kind,
            &X11PropertyData::from_words(words.to_vec())?,
        )?;
        Ok(())
    }

    fn root_words(&mut self, name: &[u8], kind: &[u8], words: Vec<u32>) -> DesktopWmResult<()> {
        if self.published.get(name) == Some(&words) {
            return Ok(());
        }
        self.set_words(self.root, name, kind, &words)?;
        self.published.insert(name.to_vec(), words);
        Ok(())
    }

    fn delete_root_property(&mut self, name: &[u8]) -> DesktopWmResult<()> {
        let property = self.atom(name)?;
        self.connection
            .desktop_operation(X11DesktopOperation::Native(
                X11NativeDesktopOperation::PropertyDelete {
                    window: self.root,
                    property,
                },
            ))?;
        self.published.remove(name);
        Ok(())
    }

    fn core(
        &mut self,
        window: X11PeerWindow,
        operation: X11PeerCoreOperation,
    ) -> DesktopWmResult<()> {
        self.connection
            .desktop_operation(X11DesktopOperation::Native(
                X11NativeDesktopOperation::PeerCore { window, operation },
            ))?;
        Ok(())
    }

    fn initialize(&mut self) -> DesktopWmResult<()> {
        let screen = self
            .connection
            .setup()
            .screens
            .iter()
            .position(|s| s.root == self.root.id())
            .ok_or("WM screen unavailable")?;
        let selection = self.atom(format!("WM_S{screen}").as_bytes())?;
        if self
            .connection
            .get_selection_owner(selection)?
            .window
            .is_some()
        {
            return Err("WM selection already has an owner".into());
        }
        self.selection = Some(selection);
        let timestamp = self.server_time()?;
        self.ownership_timestamp = timestamp;
        self.connection
            .set_selection_owner(selection, Some(self.check), timestamp)?;
        let check_peer = self.connection.peer_window(self.check.id())?;
        if self.connection.get_selection_owner(selection)?.window != Some(check_peer) {
            return Err("WM selection acquisition refused".into());
        }
        let manager = self.atom(b"MANAGER")?;
        self.connection
            .desktop_operation(X11DesktopOperation::SelectedClientMessage {
                destination: self.root,
                window: self.root,
                message_type: manager,
                payload: [timestamp, selection.id(), self.check.id(), 0, 0],
                event_mask: X11EventMask::STRUCTURE,
            })?;
        let check = self.connection.peer_window(self.check.id())?;
        self.set_words(
            self.root,
            b"_NET_SUPPORTING_WM_CHECK",
            b"WINDOW",
            &[check.id()],
        )?;
        self.set_words(check, b"_NET_SUPPORTING_WM_CHECK", b"WINDOW", &[check.id()])?;
        let name = self.atom(b"_NET_WM_NAME")?;
        let utf8 = self.atom(b"UTF8_STRING")?;
        self.connection.change_peer_property(
            check,
            name,
            utf8,
            &X11PropertyData::from_bytes(b"HexTk Window Manager".to_vec())?,
        )?;
        let supported: &[&[u8]] = &[
            crate::wm_protocols::PROTOCOL_STATUS,
            crate::wm_protocols::HUNG_DIALOG,
            b"_NET_WM_PING",
            b"_NET_WM_SYNC_REQUEST",
            b"_NET_WM_SYNC_REQUEST_COUNTER",
            crate::wm_session::SESSION_REQUEST,
            crate::wm_session::SESSION_RECEIPT,
            crate::wm_session::SESSION_BRIDGE,
            crate::compositor::STATUS,
            crate::compositor::CONTEXT,
            b"_NET_WM_WINDOW_OPACITY",
            b"_NET_WM_WINDOW_OPACITY_LOCKED",
            b"_NET_WM_BYPASS_COMPOSITOR",
            cycle::SWITCHER_PROPERTY,
            window_menu::WINDOW_MENU_PROPERTY,
            keyboard::SHORTCUT_PROPERTY,
            crate::workspaces::WORKSPACE_EDIT_PROPERTY,
            b"_NET_SUPPORTED",
            b"_NET_WM_NAME",
            b"_NET_SUPPORTING_WM_CHECK",
            b"_NET_CLIENT_LIST",
            b"_NET_CLIENT_LIST_STACKING",
            b"_NET_ACTIVE_WINDOW",
            b"_NET_NUMBER_OF_DESKTOPS",
            b"_NET_CURRENT_DESKTOP",
            b"_NET_DESKTOP_NAMES",
            b"_NET_WM_DESKTOP",
            b"_NET_SHOWING_DESKTOP",
            b"_NET_WORKAREA",
            b"_NET_DESKTOP_GEOMETRY",
            b"_NET_DESKTOP_VIEWPORT",
            b"_NET_WM_STRUT",
            b"_NET_WM_STRUT_PARTIAL",
            RESERVATION_CAPABILITY,
            OUTPUT_WORKAREAS_PROPERTY,
            SNAP_REQUEST_PROPERTY,
            SNAP_STATE_PROPERTY,
            SNAP_LAYOUTS_PROPERTY,
            keyboard::KEYBOARD_PROPERTY,
            SNAP_PREVIEW_PROPERTY,
            crate::desktop_snap::SNAP_PICKER_PROPERTY,
            b"_NET_FRAME_EXTENTS",
            b"_NET_REQUEST_FRAME_EXTENTS",
            b"_NET_CLOSE_WINDOW",
            b"_NET_MOVERESIZE_WINDOW",
            b"_NET_WM_MOVERESIZE",
            b"_NET_WM_WINDOW_TYPE",
            b"_NET_WM_WINDOW_TYPE_NORMAL",
            b"_NET_WM_WINDOW_TYPE_DIALOG",
            b"_NET_WM_WINDOW_TYPE_DOCK",
            b"_NET_WM_WINDOW_TYPE_DESKTOP",
            b"_NET_WM_STATE",
            b"_NET_WM_STATE_MAXIMIZED_HORZ",
            b"_NET_WM_STATE_MAXIMIZED_VERT",
            b"_NET_WM_STATE_FULLSCREEN",
            b"_NET_WM_FULLSCREEN_MONITORS",
            b"_NET_WM_STATE_HIDDEN",
            b"_NET_WM_STATE_SHADED",
            b"_NET_WM_STATE_FOCUSED",
            b"_NET_WM_STATE_SKIP_TASKBAR",
            b"_NET_WM_STATE_ABOVE",
            b"_NET_WM_STATE_BELOW",
            b"_NET_WM_STATE_STICKY",
            b"_NET_WM_STATE_MODAL",
            b"_NET_WM_STATE_SKIP_PAGER",
            b"_NET_WM_STATE_DEMANDS_ATTENTION",
            b"_NET_WM_USER_TIME",
            b"_NET_WM_USER_TIME_WINDOW",
            b"_NET_WM_ALLOWED_ACTIONS",
            b"_NET_WM_ACTION_MOVE",
            b"_NET_WM_ACTION_RESIZE",
            b"_NET_WM_ACTION_MINIMIZE",
            b"_NET_WM_ACTION_MAXIMIZE_HORZ",
            b"_NET_WM_ACTION_MAXIMIZE_VERT",
            b"_NET_WM_ACTION_FULLSCREEN",
            b"_NET_WM_ACTION_CLOSE",
            b"_NET_WM_ACTION_CHANGE_DESKTOP",
            b"_NET_WM_ACTION_SHADE",
            b"_NET_WM_ACTION_STICK",
            b"_NET_WM_ACTION_ABOVE",
            b"_NET_WM_ACTION_BELOW",
            b"_NET_RESTACK_WINDOW",
        ];
        let mut ids = Vec::new();
        for name in supported {
            if self.protocols.counters.is_none()
                && [
                    b"_NET_WM_SYNC_REQUEST".as_slice(),
                    b"_NET_WM_SYNC_REQUEST_COUNTER",
                ]
                .contains(name)
            {
                continue;
            }
            ids.push(self.atom(name)?.id());
        }
        self.root_words(b"_NET_SUPPORTED", b"ATOM", ids)?;
        self.root_words(
            RESERVATION_CAPABILITY,
            b"CARDINAL",
            vec![RESERVATION_VERSION],
        )?;
        self.delete_root_property(SNAP_PREVIEW_PROPERTY)?;
        self.delete_root_property(crate::desktop_snap::SNAP_PICKER_PROPERTY)?;
        self.root_words(
            SNAP_REQUEST_PROPERTY,
            b"CARDINAL",
            vec![SNAP_PROTOCOL_VERSION],
        )?;
        let mut layouts = vec![SNAP_PROTOCOL_VERSION];
        layouts.extend(DesktopSnapLayout::ALL.map(|layout| layout as u32));
        self.root_words(SNAP_LAYOUTS_PROPERTY, b"CARDINAL", layouts)?;
        self.root_words(
            b"_NET_NUMBER_OF_DESKTOPS",
            b"CARDINAL",
            vec![self.workspace_count],
        )?;
        self.root_words(b"_NET_CURRENT_DESKTOP", b"CARDINAL", vec![self.workspace])?;
        self.root_words(b"_NET_SHOWING_DESKTOP", b"CARDINAL", vec![0])?;
        let mut names = Vec::new();
        for i in 1..=self.workspace_count {
            names.extend(format!("Workspace {i}\0").bytes());
        }
        let property = self.atom(b"_NET_DESKTOP_NAMES")?;
        self.connection.change_peer_property(
            self.root,
            property,
            utf8,
            &X11PropertyData::from_bytes(names)?,
        )?;
        if let Err(error) = self.connection.watch_outputs() {
            if !matches!(error, X11Error::Unsupported(_)) {
                return Err(error.into());
            }
        }
        self.refresh()?;
        let tree = self.connection.query_window_tree(self.root)?;
        for window in tree.children {
            if window.id() == self.check.id() {
                continue;
            }
            if self
                .connection
                .query_window_attributes(window)
                .is_ok_and(|a| a.map_state != X11WindowMapState::Unmapped && !a.override_redirect)
            {
                self.manage(window.id())?;
            }
        }
        self.publish_clients()?;
        Ok(())
    }

    /// Process native requests until the caller's optional bound. No shell command or subprocess
    /// owns WM policy. A second manager is refused rather than replacing the user's desktop.
    pub fn run(&mut self, duration: Option<Duration>) -> DesktopWmResult<()> {
        let start = Instant::now();
        let mut refresh = Instant::now();
        while duration.is_none_or(|duration| start.elapsed() < duration) {
            for index in 0..MAX_EVENT_BATCH {
                let timeout = if index == 0 {
                    POLL_INTERVAL
                } else {
                    Duration::ZERO
                };
                let message = match self.pending_events.pop_front() {
                    Some(m) => Some(m),
                    None => self.connection.poll_message(timeout)?,
                };
                let Some(message) = message else {
                    break;
                };
                match message {
                    X11ServerMessage::Event(event) => {
                        if !event.synthetic
                            && matches!(event.kind, X11EventKind::SelectionCleared { owner_window, .. } if owner_window == self.check.id())
                        {
                            return self.shutdown();
                        }
                        if let Err(error) = self.event(event) {
                            if self.connection.is_closed() {
                                return Err(error);
                            }
                            eprintln!("HexTk WM client event: {error}");
                        }
                    }
                    X11ServerMessage::Error(error) => {
                        eprintln!("HexTk WM server request: {error:?}")
                    }
                    _ => (),
                }
            }
            let interaction = self
                .drag
                .map_or([0, 0], |drag| [drag.client, u32::from(drag.edges != 0)]);
            self.root_words(
                crate::compositor::CONTEXT,
                b"CARDINAL",
                interaction.to_vec(),
            )?;
            self.poll_protocols()?;
            self.poll_cycle()?;
            if let Err(e) = self.refresh_overview() {
                self.dismiss_overview();
                eprintln!("Task View: {e}");
            }
            self.poll_window_menu()?;
            self.poll_focus_policy()?;
            if let Err(error) = self.poll_layout_picker() {
                self.close_layout_picker()?;
                eprintln!("HexTk WM layout picker: {error}");
            }
            if refresh.elapsed() >= REFRESH_INTERVAL {
                self.refresh()?;
                refresh = Instant::now();
            }
        }
        self.shutdown()
    }

    fn output_for(&self, bounds: PixelRect) -> DesktopWmOutput {
        self.outputs
            .iter()
            .max_by_key(|output| {
                (
                    output_rank(output, bounds),
                    std::cmp::Reverse(output.name.as_str()),
                )
            })
            .expect("WM always has an output")
            .clone()
    }

    fn area_for(&self, output: &DesktopWmOutput) -> PixelRect {
        let reservations: Vec<_> = self.reservations.iter().map(|(_, r)| *r).collect();
        desktop_workarea(output.bounds, &reservations)
    }

    fn output_at(&self, point: DesktopSnapPoint) -> Option<&DesktopWmOutput> {
        self.outputs
            .iter()
            .filter(|output| point.is_inside(output.bounds))
            .max_by_key(|output| output.primary)
    }

    fn layout_target(
        &self,
        id: u32,
        layout: DesktopSnapLayout,
        point: DesktopSnapPoint,
    ) -> DesktopWmResult<DesktopSnapTarget> {
        let output = self
            .output_at(point)
            .ok_or("layout point is outside every output")?;
        if self
            .clients
            .get(&id)
            .is_some_and(|client| client.fullscreen)
        {
            return Err("this window cannot accept snap placement".into());
        }
        self.layout_target_on(id, layout, output)
    }

    fn layout_target_on(
        &self,
        id: u32,
        layout: DesktopSnapLayout,
        output: &DesktopWmOutput,
    ) -> DesktopWmResult<DesktopSnapTarget> {
        let region = layout.region(self.area_for(output))?;
        let constrained = self.snap_frame_on(id, region, output)?;
        let frame = layout.align(
            region,
            DesktopSnapSize {
                width: constrained.width(),
                height: constrained.height(),
            },
        )?;
        Ok(DesktopSnapTarget {
            frame,
            layout: Some(layout),
        })
    }

    fn offer_snap(&mut self, id: u32, target: DesktopSnapTarget) -> DesktopWmResult<()> {
        if let Some(target) = self.snapping.offer(id, target)? {
            self.apply_snap(id, target)
        } else {
            if let Some(drag) = self.drag.as_mut().filter(|drag| drag.client == id) {
                // Explicit tools retain their target until another actual drag motion.
                drag.automatic_snap = false;
            }
            self.publish_snap_state(id)
        }
    }

    fn snap_target(&self, id: u32, frame: PixelRect) -> DesktopWmResult<PixelRect> {
        if self
            .clients
            .get(&id)
            .is_some_and(|client| client.fullscreen)
        {
            return Err("this window cannot accept snap placement".into());
        }
        self.snap_frame_on(id, frame, &self.output_for(frame))
    }

    fn snap_frame_on(
        &self,
        id: u32,
        frame: PixelRect,
        output: &DesktopWmOutput,
    ) -> DesktopWmResult<PixelRect> {
        DesktopSnapRequest::Place(frame).words()?;
        let client = self.clients.get(&id).ok_or("snap client is not managed")?;
        if client.dock || client.desktop {
            return Err("this window cannot accept snap placement".into());
        }
        let area = self.area_for(&output);
        if area.intersection(frame).is_none() {
            return Err("snap target misses usable output space".into());
        }
        let frame = clamp_frame(frame, area);
        let extents = self.frame_extents(&output, client.decorated, false);
        if frame.width() <= extents.left + extents.right
            || frame.height() <= extents.top + extents.bottom
        {
            return Err("snap region has no room for a client".into());
        }
        let capacity = extents.inner(frame);
        let size = client.hints.snap_constraints().fit(DesktopSnapSize {
            width: capacity.width(),
            height: capacity.height(),
        })?;
        let inner = rect(capacity.x(), capacity.y(), size.width, size.height);
        let constrained = extents.outer(inner);
        if constrained.width() > frame.width() || constrained.height() > frame.height() {
            return Err("snap target cannot contain the client and its decorations".into());
        }
        Ok(constrained)
    }

    /// All explicit snap sources use physical outer frames. Pointer moves defer placement
    /// until release; decorations and future layout/keyboard callers share this same entry.
    pub fn request_snap(&mut self, id: u32, request: DesktopSnapRequest) -> DesktopWmResult<()> {
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.client == id)
        {
            self.close_layout_picker()?;
        }
        if !self.clients.contains_key(&id) {
            return Err("snap client is not managed".into());
        }
        if !matches!(request, DesktopSnapRequest::Restore)
            && !self.action_allowed(
                id,
                crate::wm_actions::WmAction::Title(TitleAction::Maximize),
            )
        {
            return Ok(());
        }
        match request {
            DesktopSnapRequest::Place(frame) => {
                let target = DesktopSnapTarget {
                    frame: self.snap_target(id, frame)?,
                    layout: None,
                };
                self.offer_snap(id, target)?;
            }
            DesktopSnapRequest::Layout {
                layout,
                root_x,
                root_y,
            } => {
                let target = self.layout_target(
                    id,
                    layout,
                    DesktopSnapPoint {
                        x: i64::from(root_x),
                        y: i64::from(root_y),
                    },
                )?;
                self.offer_snap(id, target)?;
            }
            DesktopSnapRequest::Clear => {
                if let Some(drag) = self.drag.as_mut().filter(|drag| drag.client == id) {
                    drag.automatic_snap = false;
                }
                let placed = matches!(self.snapping.state(id), DesktopSnapState::Placed(_));
                self.snapping.clear(id);
                self.clients.get_mut(&id).unwrap().snap_restore = None;
                if placed {
                    let client = self.clients.get_mut(&id).unwrap();
                    client.normal = client.bounds;
                    client.normal_scale = client.scale;
                }
                self.publish_snap_state(id)?;
            }
            DesktopSnapRequest::Restore => {
                if self.drag.is_some() {
                    self.end_drag(false)?;
                }
                self.restore_snap(id)?;
            }
            DesktopSnapRequest::ToggleMaximize => {
                let client = &self.clients[&id];
                if client.dock || client.desktop || client.fullscreen {
                    return Err("this window cannot accept snap maximization".into());
                }
                if self.drag.is_some() {
                    self.end_drag(false)?;
                }
                if self.clients[&id].horizontal && self.clients[&id].vertical {
                    return self.restore_snap(id);
                }
                let atoms = [
                    self.atom(b"_NET_WM_STATE_MAXIMIZED_HORZ")?.id(),
                    self.atom(b"_NET_WM_STATE_MAXIMIZED_VERT")?.id(),
                ];
                self.change_state(id, 2, &atoms)?;
            }
        }
        Ok(())
    }

    fn apply_snap(&mut self, id: u32, target: DesktopSnapTarget) -> DesktopWmResult<()> {
        let frame = self.snap_target(id, target.frame)?;
        let output = self.output_for(frame);
        self.set_snap_placement(id, DesktopSnapTarget { frame, ..target }, &output);
        self.arrange(id)
    }

    fn set_snap_placement(&mut self, id: u32, target: DesktopSnapTarget, output: &DesktopWmOutput) {
        let frame = target.frame;
        let extents = self.frame_extents(&output, self.clients[&id].decorated, false);
        let original = &self.clients[&id];
        let snapshot = if original.horizontal || original.vertical || original.fullscreen {
            DesktopSnapRestoreGeometry {
                client: original.normal,
                scale: original.normal_scale,
                output: self.output_for(original.normal).bounds,
            }
        } else {
            DesktopSnapRestoreGeometry {
                client: original.bounds,
                scale: original.scale,
                output: self.output_for(original.bounds).bounds,
            }
        };
        let client = self.clients.get_mut(&id).unwrap();
        client.snap_restore.get_or_insert(snapshot);
        client.snap_output = output.name.clone();
        let maximized = target.layout == Some(DesktopSnapLayout::Maximize);
        if maximized && !(client.horizontal || client.vertical) {
            client.normal = client.snap_restore.unwrap().client;
            client.normal_scale = client.snap_restore.unwrap().scale;
        }
        client.horizontal = maximized;
        client.vertical = maximized;
        client.bounds = extents.inner(frame);
        self.snapping
            .applied(id, DesktopSnapTarget { frame, ..target });
    }

    fn restored_client(
        &self,
        id: u32,
        snapshot: DesktopSnapRestoreGeometry,
        output: &DesktopWmOutput,
    ) -> DesktopWmResult<PixelRect> {
        let client = self
            .clients
            .get(&id)
            .ok_or("restore client is not managed")?;
        let wanted = snapshot.on_output(output.bounds, output.scale)?;
        let extents = self.frame_extents(output, client.decorated, false);
        let area = self.area_for(output);
        if area.width() <= extents.left + extents.right
            || area.height() <= extents.top + extents.bottom
        {
            return Err("workarea has no room for restored client".into());
        }
        let usable = extents.inner(area);
        let hints = client.hints.snap_constraints();
        let capacity = DesktopSnapSize {
            width: wanted.width().max(hints.minimum.width).min(usable.width()),
            height: wanted
                .height()
                .max(hints.minimum.height)
                .min(usable.height()),
        };
        let size = hints.fit(capacity).or_else(|_| {
            hints.fit(DesktopSnapSize {
                width: usable.width(),
                height: usable.height(),
            })
        })?;
        Ok(extents.inner(clamp_frame(
            extents.outer(rect(wanted.x(), wanted.y(), size.width, size.height)),
            area,
        )))
    }

    fn restore_snap(&mut self, id: u32) -> DesktopWmResult<()> {
        let client = self
            .clients
            .get(&id)
            .ok_or("restore client is not managed")?;
        if client.dock || client.desktop || client.fullscreen {
            return Err("window cannot be unsnapped in its current state".into());
        }
        let snapshot = client.snap_restore.or_else(|| {
            (client.horizontal || client.vertical).then_some(DesktopSnapRestoreGeometry {
                client: client.normal,
                scale: client.normal_scale,
                output: self.output_for(client.normal).bounds,
            })
        });
        let Some(snapshot) = snapshot else {
            return Ok(());
        };
        let output = self.output_for(client.bounds);
        let bounds = self.restored_client(id, snapshot, &output)?;
        self.snapping.clear(id);
        let client = self.clients.get_mut(&id).unwrap();
        client.bounds = bounds;
        client.normal = bounds;
        client.normal_scale = output.scale;
        client.horizontal = false;
        client.vertical = false;
        client.snap_restore = None;
        client.fullscreen_snap = None;
        self.arrange(id)
    }

    fn publish_snap_state(&mut self, id: u32) -> DesktopWmResult<()> {
        if let Some(client) = self.clients.get(&id) {
            self.set_words(
                client.window,
                SNAP_STATE_PROPERTY,
                b"CARDINAL",
                &self.snapping.state(id).words(),
            )?;
        }
        if let Err(error) = self.sync_snap_preview() {
            // A visual allocation failure withdraws the target without trapping the user's
            // input or allowing a placement whose outline could not be displayed.
            self.clear_snap_preview()?;
            if let Some(drag) = self.drag {
                self.snapping.clear(drag.client);
                if let Some(client) = self.clients.get(&drag.client) {
                    self.set_words(
                        client.window,
                        SNAP_STATE_PROPERTY,
                        b"CARDINAL",
                        &DesktopSnapState::Free.words(),
                    )?;
                }
            }
            eprintln!("HexTk WM snap preview: {error}");
        }
        Ok(())
    }

    fn clear_snap_preview(&mut self) -> DesktopWmResult<()> {
        if let Some(preview) = self.preview.take() {
            let retired = preview.destroy(&mut self.connection);
            let deleted = self.delete_root_property(SNAP_PREVIEW_PROPERTY);
            retired?;
            deleted?;
        }
        Ok(())
    }

    fn sync_snap_preview(&mut self) -> DesktopWmResult<()> {
        let desired = self.drag.filter(|drag| drag.edges == 0).and_then(|drag| {
            match self.snapping.state(drag.client) {
                DesktopSnapState::Pending(frame) => Some((
                    drag.client,
                    DesktopSnapPreviewGeometry {
                        frame,
                        scale: self.output_for(frame).scale,
                    },
                )),
                _ => None,
            }
        });
        if let Some((client, shape)) = desired {
            if self
                .preview
                .as_ref()
                .is_some_and(|preview| preview.client == client && preview.geometry == shape)
            {
                return Ok(());
            }
            self.clear_snap_preview()?;
            let preview =
                preview::SnapPreview::create(&mut self.connection, self.root, client, shape)?;
            let mut words = vec![SNAP_PROTOCOL_VERSION, client];
            words.extend(rectangle_words(shape.frame));
            words.extend([shape.scale.numerator(), shape.scale.denominator()]);
            words.extend(preview.windows());
            self.preview = Some(preview);
            self.root_words(SNAP_PREVIEW_PROPERTY, b"CARDINAL", words)?;
        } else {
            self.clear_snap_preview()?;
        }
        Ok(())
    }

    fn title(&mut self, window: X11PeerWindow) -> DesktopWmResult<String> {
        for name in [b"_NET_WM_NAME".as_slice(), b"WM_NAME"] {
            let property = self.atom(name)?;
            let value = self.connection.get_property(
                window,
                property,
                None,
                0,
                MAX_TITLE_CHARACTERS as u32,
                false,
            )?;
            let expected = if name == b"_NET_WM_NAME" {
                self.atom(b"UTF8_STRING")?
            } else {
                self.atom(b"STRING")?
            };
            if value.format == 8 && value.property_type == Some(expected) {
                if let Some(data) = value.data {
                    let title: String = String::from_utf8_lossy(data.encoded())
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(MAX_TITLE_CHARACTERS)
                        .collect();
                    if !title.is_empty() {
                        return Ok(title);
                    }
                }
            }
        }
        Ok("Application".into())
    }

    fn title_font(&self) -> (crate::text_attributes::TextFontDescription, f64) {
        let description = self
            .preferences
            .title_font
            .as_deref()
            .or(self.appearance.font_name.as_deref())
            .and_then(|name| {
                crate::text_attributes::TextFontDescriptionValue::from_string(name).ok()
            })
            .map(|value| value.description)
            .unwrap_or_else(|| crate::text_attributes::TextFontDescription {
                family: Some("Sans".into()),
                ..Default::default()
            });
        let size = if description.size > 0 {
            let size =
                f64::from(description.size) / f64::from(crate::text_attributes::TEXT_FONT_SCALE);
            if description.absolute_size {
                size
            } else {
                size * f64::from(self.appearance.font_dpi) / POINTS_PER_INCH
            }
        } else {
            TITLE_FONT_LOGICAL * f64::from(self.appearance.font_dpi) / f64::from(FONT_BASELINE_DPI)
        };
        (description, size.clamp(1.0, MAX_TITLE_FONT_LOGICAL))
    }

    fn frame_extents(
        &self,
        output: &DesktopWmOutput,
        decorated: bool,
        fullscreen: bool,
    ) -> DesktopFrameExtents {
        let mut extents = DesktopFrameExtents::for_scale(output.scale, decorated, fullscreen);
        if !decorated || fullscreen {
            return extents;
        }
        let (description, size) = self.title_font();
        if let Ok(face) = self.font_map.resolve(&description) {
            let font = face.font();
            let metrics = font.metrics();
            let height = f64::from(i32::from(metrics.ascent) - i32::from(metrics.descent)) * size
                / f64::from(font.units_per_em());
            let logical = (height + FRAME_BORDER_LOGICAL as f64 * 2.0).ceil() as i64;
            extents.top = extents.top.max(
                output
                    .scale
                    .snap_edge(logical)
                    .unwrap_or(i64::from(u16::MAX)) as u32,
            );
        }
        let area = self.area_for(output);
        extents.left = extents.left.min(area.width().saturating_sub(1) / 2);
        extents.right = extents.left;
        extents.bottom = extents.bottom.min(area.height().saturating_sub(1) / 2);
        extents.top = extents
            .top
            .min(area.height().saturating_sub(extents.bottom + 1));
        extents
    }

    fn frame_cursor(&mut self, client: &mut Client) -> DesktopWmResult<()> {
        if client.dock || client.desktop {
            return Ok(());
        }
        let size = client
            .scale
            .snap_edge(i64::from(self.appearance.cursor_size))?
            .clamp(1, i64::from(MAX_X11_CURSOR_EDGE)) as u32;
        let lookup = self
            .cursor_search
            .lookup_physical("left_ptr", size, client.scale)?;
        let cursor = match lookup.source {
            crate::gdk_desktop::GdkCursorThemeSource::File { file, .. } => {
                let file = file.resized_physical(size)?;
                let frame = file.frames.first().ok_or("empty frame cursor")?;
                let [width, height] = frame.surface.dimensions();
                let image = X11CursorImage::new(
                    u16::try_from(width)?,
                    u16::try_from(height)?,
                    [
                        u16::try_from(frame.pixel_hotspot[0])?,
                        u16::try_from(frame.pixel_hotspot[1])?,
                    ],
                    frame.surface.pixels(),
                )?;
                Some(self.connection.create_native_cursor(image)?)
            }
            crate::gdk_desktop::GdkCursorThemeSource::FontGlyph(glyph) => {
                Some(self.connection.create_native_glyph_cursor(glyph)?)
            }
            crate::gdk_desktop::GdkCursorThemeSource::Missing => None,
        };
        self.connection
            .install_owned_window_cursor(client.frame, cursor)?;
        if let Some(old) = std::mem::replace(&mut client.cursor, cursor) {
            self.connection.retire_native_cursor(old)?;
        }
        Ok(())
    }

    fn decorated(&mut self, window: X11PeerWindow) -> DesktopWmResult<bool> {
        let motif = self.words(window, b"_MOTIF_WM_HINTS", b"_MOTIF_WM_HINTS")?;
        Ok(motif.len() < 3 || motif[0] & MOTIF_DECORATIONS == 0 || motif[2] != 0)
    }

    fn manage(&mut self, id: u32) -> DesktopWmResult<()> {
        if let Some(client) = self.clients.get_mut(&id) {
            client.minimized = false;
            return self.arrange(id);
        }
        if self.clients.len() >= MAX_CLIENTS {
            return Err("WM client limit reached".into());
        }
        let window = self.connection.peer_window(id)?;
        let attributes = self.connection.query_window_attributes(window)?;
        if attributes.override_redirect {
            return Ok(());
        }
        let native = self.connection.query_window_geometry(window)?;
        if native.depth == 0 {
            self.core(window, X11PeerCoreOperation::Map)?;
            return Ok(());
        }
        let origin = self
            .connection
            .translate_window_coordinates(window, self.root, 0, 0)?;
        let bounds = rect(
            i64::from(origin.x),
            i64::from(origin.y),
            u32::from(native.geometry.width),
            u32::from(native.geometry.height),
        );
        let mut output = self.output_for(bounds);
        let kinds = self.words(window, b"_NET_WM_WINDOW_TYPE", b"ATOM")?;
        let dock_atom = self.atom(b"_NET_WM_WINDOW_TYPE_DOCK")?.id();
        let desktop_atom = self.atom(b"_NET_WM_WINDOW_TYPE_DESKTOP")?.id();
        let dock = kinds.contains(&dock_atom);
        let desktop = kinds.contains(&desktop_atom);
        let decorated = !dock && !desktop && self.decorated(window)?;
        let state_words = self.words(window, b"_NET_WM_STATE", b"ATOM")?;
        let allowed = self.supported_states()?;
        let mut states: BTreeSet<_> = state_words
            .into_iter()
            .filter(|id| allowed.contains(id))
            .collect();
        let above = self.atom(b"_NET_WM_STATE_ABOVE")?.id();
        let below = self.atom(b"_NET_WM_STATE_BELOW")?.id();
        if states.contains(&above) {
            states.remove(&below);
        }
        let horizontal = states.contains(&self.atom(b"_NET_WM_STATE_MAXIMIZED_HORZ")?.id());
        let vertical = states.contains(&self.atom(b"_NET_WM_STATE_MAXIMIZED_VERT")?.id());
        let fullscreen = states.contains(&self.atom(b"_NET_WM_STATE_FULLSCREEN")?.id());
        let wm_hints = self.words(window, b"WM_HINTS", b"WM_HINTS")?;
        let minimized =
            wm_hints.len() >= 3 && wm_hints[0] & STATE_HINT != 0 && wm_hints[2] == ICCCM_ICONIC;
        let workspace = self
            .words(window, b"_NET_WM_DESKTOP", b"CARDINAL")?
            .first()
            .copied()
            .unwrap_or(if dock || desktop {
                ALL_WORKSPACES
            } else {
                self.workspace
            });
        let workspace = if states.contains(&self.atom(b"_NET_WM_STATE_STICKY")?.id()) {
            ALL_WORKSPACES
        } else {
            workspace
        };
        let workspace = if workspace == ALL_WORKSPACES {
            workspace
        } else {
            workspace.min(self.workspace_count - 1)
        };
        let hint_words = self.words(window, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS")?;
        let hints = SizeHints::from_words(&hint_words);
        let gravity = if hint_words.len() >= 18 && hint_words[0] & WIN_GRAVITY_HINT != 0 {
            crate::window_geometry::WindowGravity::new(hint_words[17]).unwrap_or_default()
        } else {
            Default::default()
        };
        let user_position = hint_words
            .first()
            .is_some_and(|flags| flags & POSITION_HINTS != 0);
        let relation_hint = self.words(window, b"WM_TRANSIENT_FOR", b"WINDOW")?;
        let dialog_atom = self.atom(b"_NET_WM_WINDOW_TYPE_DIALOG")?.id();
        let automatic_place = self.preferences.placement.is_some()
            && !user_position
            && !dock
            && !desktop
            && !kinds.contains(&dialog_atom)
            && relation_hint.is_empty()
            && attributes.map_state == X11WindowMapState::Unmapped;
        let pointer = self.connection.query_window_pointer(self.root)?;
        let pointer = DesktopSnapPoint {
            x: i64::from(pointer.root_x),
            y: i64::from(pointer.root_y),
        };
        if automatic_place {
            if let Some(chosen) = self.output_at(pointer) {
                output = chosen.clone();
            }
        }
        let title = self.title(window)?;
        let extents = self.frame_extents(&output, decorated, fullscreen);
        let bounds = if !dock && !desktop {
            crate::window_geometry::legal_size(
                hints.snap_constraints(),
                DesktopSnapSize {
                    width: bounds.width(),
                    height: bounds.height(),
                },
                DesktopSnapSize {
                    width: u32::from(u16::MAX).saturating_sub(extents.left + extents.right),
                    height: u32::from(u16::MAX).saturating_sub(extents.top + extents.bottom),
                },
            )
            .map(|size| rect(bounds.x(), bounds.y(), size.width, size.height))
            .unwrap_or(bounds)
        } else {
            bounds
        };
        let bounds = if hint_words.len() >= 18 && hint_words[0] & WIN_GRAVITY_HINT != 0 {
            gravity
                .position(
                    bounds,
                    DesktopSnapSize {
                        width: bounds.width(),
                        height: bounds.height(),
                    },
                    Some(bounds.x()),
                    Some(bounds.y()),
                    extents,
                )
                .unwrap_or(bounds)
        } else {
            bounds
        };
        let bounds = if automatic_place {
            let (mode, ratio) = self.preferences.placement.expect("Configured placement");
            let obstacles = self
                .clients
                .values()
                .filter(|c| {
                    c.mapped
                        && !c.dock
                        && !c.desktop
                        && (c.workspace == workspace || c.workspace == ALL_WORKSPACES)
                })
                .map(|c| c.extents.outer(c.bounds))
                .collect::<Vec<_>>();
            let frame = extents.outer(bounds);
            extents.inner(crate::window_placement::place(
                self.area_for(&output),
                DesktopSnapSize {
                    width: frame.width(),
                    height: frame.height(),
                },
                pointer,
                mode,
                ratio,
                &obstacles,
            ))
        } else if dock || desktop {
            bounds
        } else {
            extents.inner(position_frame(
                extents.outer(bounds),
                self.area_for(&output),
            ))
        };
        let events = X11EventMask::from_bits(
            X11EventMask::DEFAULT.bits()
                | X11EventMask::SUBSTRUCTURE.bits()
                | X11EventMask::SUBSTRUCTURE_REDIRECT.bits(),
        )?;
        let (frame, _, _) = self.connection.create_output_window(
            self.root,
            geometry(extents.outer(bounds)),
            events,
            true,
        )?;
        let (gc, _) = self.connection.create_graphics_context(frame)?;
        let operation = (|| -> DesktopWmResult<()> {
            self.connection.wm_save_set(window, true)?;
            self.connection.set_peer_event_mask(
                window,
                X11EventMask::from_bits(
                    X11EventMask::STRUCTURE.bits()
                        | X11EventMask::PROPERTY_CHANGED.bits()
                        | X11EventMask::ENTER_WINDOW.bits(),
                )?,
            )?;
            self.connection.wm_configure(
                window,
                X11WmConfigure {
                    border: Some(0),
                    ..Default::default()
                },
            )?;
            self.core(
                window,
                X11PeerCoreOperation::Reparent {
                    parent: self.connection.peer_window(frame.id())?,
                    x: extents.left as i16,
                    y: extents.top as i16,
                },
            )?;
            self.core(window, X11PeerCoreOperation::Map)?;
            Ok(())
        })();
        if let Err(error) = operation {
            let _ = self.core(
                window,
                X11PeerCoreOperation::Reparent {
                    parent: self.root,
                    x: bounds.x() as i16,
                    y: bounds.y() as i16,
                },
            );
            let _ = self.connection.wm_save_set(window, false);
            let _ = self.connection.free_graphics_context(gc);
            let _ = self.connection.destroy_window(frame);
            return Err(error);
        }
        let initial_monitors = self.words(window, b"_NET_WM_FULLSCREEN_MONITORS", b"CARDINAL")?;
        let fullscreen_monitors = <[u32; 4]>::try_from(initial_monitors)
            .ok()
            .filter(|indices| {
                crate::window_geometry::fullscreen_span(&self.monitors, *indices).is_some()
            });
        let functions = crate::wm_actions::WindowCapabilities::from_motif(&self.words(
            window,
            b"_MOTIF_WM_HINTS",
            b"_MOTIF_WM_HINTS",
        )?);
        let attention_requested =
            states.contains(&self.atom(b"_NET_WM_STATE_DEMANDS_ATTENTION")?.id());
        self.clients.insert(
            id,
            Client {
                window,
                frame,
                gc,
                bounds,
                normal: bounds,
                normal_scale: output.scale,
                snap_restore: None,
                fullscreen_snap: None,
                snap_output: output.name.clone(),
                output: output.name,
                scale: output.scale,
                extents,
                decorated,
                dock,
                desktop,
                minimized,
                show_hidden: false,
                mapped: false,
                horizontal,
                vertical,
                fullscreen,
                fullscreen_monitors,
                workspace,
                states,
                hints,
                functions,
                urgent: wm_hints
                    .first()
                    .is_some_and(|v| v & crate::wm_actions::URGENCY_HINT != 0),
                urgency_acknowledged: false,
                attention_requested,
                gravity,
                user_position,
                relationship: Default::default(),
                accepts_focus: false,
                title,
                original_border: native.border_width,
                ignored_unmaps: u32::from(attributes.map_state != X11WindowMapState::Unmapped),
                cursor: None,
            },
        );
        self.register_protocol_client(id)?;
        self.order.push(id);
        self.mapping_order.push(id);
        let relation = self.read_relationship(id)?;
        self.clients.get_mut(&id).unwrap().relationship = relation;
        self.restore_session_client(id, attributes.map_state == X11WindowMapState::Unmapped)?;
        self.rebuild_relationships(true)?;
        if let Some(clicks) = &mut self.focus_clicks {
            clicks.add(id)?;
        }
        self.set_words(
            window,
            b"_NET_WM_DESKTOP",
            b"CARDINAL",
            &[self.clients[&id].workspace],
        )?;
        self.arrange(id)?;
        if !dock
            && !desktop
            && !minimized
            && self.preferences.focus_new
            && self.client_visible(&self.clients[&id])
        {
            let user = self.user_time(id)?;
            let transient = self
                .words(window, b"WM_TRANSIENT_FOR", b"WINDOW")?
                .first()
                .copied();
            let now = self.server_time()?;
            if self.active.is_none()
                || transient == self.active
                || activation_allowed(
                    self.preferences.prevent_focus_stealing,
                    1,
                    user,
                    self.last_user_time,
                    now,
                )
            {
                self.activate(id, now)?;
            } else {
                self.demand_attention(id)?;
            }
        }
        self.refresh()?;
        self.publish_clients()
    }

    fn client_hidden(&self, client: &Client) -> bool {
        client.minimized
            || client.show_hidden
            || self.groups.ancestors(client.window.id()).iter().any(|p| {
                self.clients
                    .get(p)
                    .is_some_and(|p| p.minimized || p.show_hidden)
            })
    }

    fn client_visible(&self, client: &Client) -> bool {
        !self.client_hidden(client)
            && (client.workspace == ALL_WORKSPACES || client.workspace == self.workspace)
    }

    fn arrange(&mut self, id: u32) -> DesktopWmResult<()> {
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.client == id)
            && self
                .clients
                .get(&id)
                .is_some_and(|client| !self.client_visible(client))
        {
            self.close_layout_picker()?;
        }
        // Cancel before removing the client: snapshot restoration needs its live record.
        if self.drag.is_some_and(|drag| drag.client == id)
            && self
                .clients
                .get(&id)
                .is_some_and(|client| !self.client_visible(client))
        {
            return self.end_drag(false);
        }
        let shade_atom = self.atom(b"_NET_WM_STATE_SHADED")?.id();
        let Some(mut client) = self.clients.remove(&id) else {
            return Ok(());
        };
        let previous_mapped = client.mapped;
        let result = (|| -> DesktopWmResult<()> {
            let output = self
                .drag
                .filter(|drag| {
                    drag.client == id
                        && drag.edges == 0
                        && drag.detached
                        && drag.logical_restore.is_some()
                })
                .and_then(|drag| self.output_at(drag.pointer).cloned())
                .or_else(|| {
                    (self.snapping.placement(id).is_some() || client.fullscreen_snap.is_some())
                        .then(|| {
                            self.outputs
                                .iter()
                                .find(|output| output.name == client.snap_output)
                                .cloned()
                        })
                        .flatten()
                })
                .unwrap_or_else(|| self.output_for(client.bounds));
            let area = self.area_for(&output);
            let changed = output.name != client.output || output.scale != client.scale;
            let old_extents = client.extents;
            client.extents = self.frame_extents(&output, client.decorated, client.fullscreen);
            if !client.horizontal
                && !client.vertical
                && !client.fullscreen
                && self.snapping.placement(id).is_none()
            {
                let old = client.gravity.offset(old_extents);
                let new = client.gravity.offset(client.extents);
                client.bounds = rect(
                    client.bounds.x() + new.0 - old.0,
                    client.bounds.y() + new.1 - old.1,
                    client.bounds.width(),
                    client.bounds.height(),
                );
            }
            if client.horizontal && client.vertical && !client.fullscreen {
                if self.preferences.borderless_maximize {
                    client.extents.left = 0;
                    client.extents.right = 0;
                    client.extents.bottom = 0;
                }
                if self.preferences.titleless_maximize {
                    client.extents.top = 0;
                }
            }
            if client.fullscreen {
                client.bounds = client
                    .fullscreen_monitors
                    .and_then(|indices| {
                        crate::window_geometry::fullscreen_span(&self.monitors, indices)
                    })
                    .unwrap_or(output.bounds);
            } else if let Some(target) = self.snapping.placement(id) {
                client.bounds = client.extents.inner(target.frame);
            } else if client.horizontal || client.vertical {
                let target = client.extents.inner(area);
                let normal = normal_on_output(client.normal, client.normal_scale, &output, target);
                client.bounds = rect(
                    if client.horizontal {
                        target.x()
                    } else {
                        normal.x()
                    },
                    if client.vertical {
                        target.y()
                    } else {
                        normal.y()
                    },
                    if client.horizontal {
                        target.width()
                    } else {
                        normal.width()
                    },
                    if client.vertical {
                        target.height()
                    } else {
                        normal.height()
                    },
                );
                if let Some(size) = crate::window_geometry::legal_size(
                    client.hints.snap_constraints(),
                    DesktopSnapSize {
                        width: client.bounds.width(),
                        height: client.bounds.height(),
                    },
                    DesktopSnapSize {
                        width: u32::from(u16::MAX)
                            .saturating_sub(client.extents.left + client.extents.right),
                        height: u32::from(u16::MAX)
                            .saturating_sub(client.extents.top + client.extents.bottom),
                    },
                ) {
                    client.bounds = rect(
                        client.bounds.x(),
                        client.bounds.y(),
                        size.width,
                        size.height,
                    );
                }
            } else if !client.dock
                && !client.desktop
                && self.drag.is_none_or(|drag| drag.client != id)
            {
                // A monitor change recomputes physical borders; clients retain physical sizes.
                // Client toolkits follow scale independently, without a second WM size writer.
                client.bounds = client
                    .extents
                    .inner(position_frame(client.extents.outer(client.bounds), area));
            }
            client.output = output.name;
            client.scale = output.scale;
            if changed || client.cursor.is_none() {
                self.frame_cursor(&mut client)?;
            }
            let mut frame_bounds = client.extents.outer(client.bounds);
            if client.decorated && !client.fullscreen && client.states.contains(&shade_atom) {
                frame_bounds = rect(
                    frame_bounds.x(),
                    frame_bounds.y(),
                    frame_bounds.width(),
                    (client.extents.top + client.extents.bottom).max(1),
                );
            }
            if !self.resize_permit(
                id,
                &client,
                (client.bounds.width() as u16, client.bounds.height() as u16),
            )? {
                return Ok(());
            }
            self.connection
                .configure_window(client.frame, geometry(frame_bounds))?;
            let inner = rect(
                i64::from(client.extents.left),
                i64::from(client.extents.top),
                client.bounds.width(),
                client.bounds.height(),
            );
            self.core(
                client.window,
                X11PeerCoreOperation::Configure(geometry(inner)),
            )?;
            self.set_words(
                client.window,
                b"_NET_FRAME_EXTENTS",
                b"CARDINAL",
                &client.extents.words(),
            )?;
            let visible = self.client_visible(&client);
            if !visible && self.active == Some(id) {
                self.active = None;
                self.pending_raise = None;
                self.root_words(b"_NET_ACTIVE_WINDOW", b"WINDOW", vec![0])?;
            }
            if visible != client.mapped {
                if visible {
                    self.connection.map_window(client.frame)?;
                } else {
                    self.connection
                        .window_core_operation(client.frame, X11CoreWindowOperation::Unmap)?;
                }
                client.mapped = visible;
            }
            self.set_words(
                client.window,
                b"WM_STATE",
                b"WM_STATE",
                &[
                    if self.client_hidden(&client) {
                        ICCCM_ICONIC
                    } else {
                        ICCCM_NORMAL
                    },
                    0,
                ],
            )?;
            self.update_client_states(&mut client)?;
            self.core(
                client.window,
                X11PeerCoreOperation::SendConfigure {
                    width: inner.width() as u16,
                    height: inner.height() as u16,
                },
            )?;
            if changed || client.extents.top > 0 {
                self.paint(&client)?;
            }
            Ok(())
        })();
        self.clients.insert(id, client);
        result?;
        if previous_mapped != self.clients[&id].mapped {
            for child in self.groups.descendants(id) {
                self.arrange(child)?;
            }
        }
        if let Some(target) = self.snapping.placement(id) {
            let client = &self.clients[&id];
            self.snapping.applied(
                id,
                DesktopSnapTarget {
                    frame: client.extents.outer(client.bounds),
                    ..target
                },
            );
        }
        self.publish_snap_state(id)
    }

    fn update_client_states(&mut self, client: &mut Client) -> DesktopWmResult<()> {
        for (name, enabled) in [
            (
                b"_NET_WM_STATE_MAXIMIZED_HORZ".as_slice(),
                client.horizontal,
            ),
            (b"_NET_WM_STATE_MAXIMIZED_VERT", client.vertical),
            (b"_NET_WM_STATE_FULLSCREEN", client.fullscreen),
            (b"_NET_WM_STATE_STICKY", client.workspace == ALL_WORKSPACES),
            (b"_NET_WM_STATE_HIDDEN", self.client_hidden(client)),
            (
                b"_NET_WM_STATE_DEMANDS_ATTENTION",
                self.effective_attention(client),
            ),
            (
                b"_NET_WM_STATE_FOCUSED",
                self.active == Some(client.window.id()),
            ),
        ] {
            let atom = self.atom(name)?.id();
            if enabled {
                client.states.insert(atom);
            } else {
                client.states.remove(&atom);
            }
        }
        self.set_words(
            client.window,
            b"_NET_WM_DESKTOP",
            b"CARDINAL",
            &[client.workspace],
        )?;
        self.publish_allowed_actions(client)?;
        self.set_words(
            client.window,
            b"_NET_WM_STATE",
            b"ATOM",
            &client.states.iter().copied().collect::<Vec<_>>(),
        )
    }

    fn paint(&mut self, client: &Client) -> DesktopWmResult<()> {
        if client.extents.top == 0 {
            return Ok(());
        }
        let frame = client.extents.outer(client.bounds);
        let active = self.active == Some(client.window.id());
        let color = if self.effective_attention(client) {
            RgbaPixel::new(180, 106, 32, u8::MAX)
        } else if active {
            RgbaPixel::new(45, 76, 115, u8::MAX)
        } else {
            RgbaPixel::new(86, 90, 98, u8::MAX)
        };
        let mut title = CpuSurface::new(
            PixelDimensions::new(frame.width(), client.extents.top)?,
            color,
        )?;
        let all = title.dimensions().bounds();
        self.decoration_theme
            .overlay(&mut title, "title-3", active, false, all);
        let scale = f64::from(client.scale.numerator()) / f64::from(client.scale.denominator());
        let cap = (client.scale.snap_edge(FRAME_BORDER_LOGICAL)? as u32).min(frame.width() / 2);
        for (part, x) in [
            ("title-1", 0),
            ("top-left", 0),
            ("title-5", frame.width().saturating_sub(cap)),
            ("top-right", frame.width().saturating_sub(cap)),
        ] {
            if cap > 0 {
                self.decoration_theme.overlay(
                    &mut title,
                    part,
                    active,
                    false,
                    rect(i64::from(x), 0, cap, client.extents.top),
                );
            }
        }
        let controls = self.preferences.buttons(frame.width(), client.scale);
        let (left, right) = self
            .preferences
            .button_layout
            .split_once('|')
            .expect("validated layout");
        let start = controls
            .iter()
            .filter(|(b, _, _)| left.as_bytes().contains(b))
            .map(|(_, x, w)| x + w)
            .max()
            .unwrap_or(0);
        let end = controls
            .iter()
            .filter(|(b, _, _)| right.as_bytes().contains(b))
            .map(|(_, x, _)| *x)
            .min()
            .unwrap_or(i64::from(frame.width()));
        let margin = (TITLE_MARGIN_LOGICAL * scale) as i64;
        let text_start = start + margin;
        let available = (end - text_start - margin).max(0) as u32;
        if available > 0 && !client.title.is_empty() {
            let (description, size) = self.title_font();
            let mut options = crate::text_layout::ItemizedTextLineOptions::new(
                crate::vector_path::PathPoint::new(0.0, 0.0)?,
                size * scale,
            );
            options.missing_glyphs = crate::text_run::MissingGlyphPolicy::Notdef;
            options.width = Some(f64::from(available));
            options.alignment = match self.preferences.alignment {
                TitleAlignment::Left | TitleAlignment::Center => {
                    crate::text_layout::TextLineAlignment::Start
                }
                TitleAlignment::Right => crate::text_layout::TextLineAlignment::End,
            };
            let shaping = crate::text_run::TextShapingConfig::new(*b"Latn");
            let line = crate::text_layout::ItemizedTextLine::from_text(
                &self.font_map,
                &description,
                &client.title,
                options,
                &shaping,
            )?;
            // Center on the window itself, shifting only to clear asymmetric controls.
            let offset = if self.preferences.alignment == TitleAlignment::Center {
                let ideal = (f64::from(frame.width()) - line.width()) / 2.0 - text_start as f64;
                let room = (f64::from(available) - line.width()).floor().max(0.0);
                ideal.round().clamp(0.0, room) as u32
            } else {
                0
            };
            // HexTk adds the line ascent to the origin. Center the complete line box.
            let text_y = ((f64::from(client.extents.top) - line.height()) / 2.0).round() as i64;
            let foreground = if active {
                self.decoration_theme.active_text
            } else {
                self.decoration_theme.inactive_text
            }
            .unwrap_or(RgbaPixel::WHITE);
            let fills = line.vector_fills(
                Default::default(),
                crate::ProfiledColor::from_pixel(foreground, crate::RgbProfile::Srgb),
            )?;
            let scene = crate::vector_render::VectorScene::prepare(
                PixelDimensions::new((available - offset).max(1), client.extents.top)?,
                RgbaPixel::TRANSPARENT,
                crate::RgbProfile::Srgb,
                crate::vector_render::VectorCoverage::FourSamples,
                &fills,
            )?;
            let raster = self.renderer.render_vector(&scene)?;
            title.blit(
                &raster.surface,
                raster.surface.dimensions().bounds(),
                text_start + i64::from(offset),
                text_y,
            )?;
        }
        let stroke = client.scale.snap_edge(1)?.max(1) as u32;
        for (kind, x, width) in controls {
            let part = match kind {
                b'O' => "menu",
                b'T' => "stick",
                b'S' => "shade",
                b'H' => "hide",
                b'M' => "maximize",
                b'C' => "close",
                _ => continue,
            };
            let state = match kind {
                b'M' => client.horizontal && client.vertical,
                b'T' => client.workspace == ALL_WORKSPACES,
                b'S' => self
                    .atoms
                    .get(b"_NET_WM_STATE_SHADED".as_slice())
                    .is_some_and(|a| client.states.contains(&a.id())),
                _ => false,
            };
            let pressed = self.pressed_button == Some((client.window.id(), kind));
            let hovered = self.hover_button == Some((client.window.id(), kind));
            let destination = rect(x, 0, width as u32, client.extents.top);
            if self.decoration_theme.overlay_button(
                &mut title,
                part,
                active,
                state,
                pressed,
                hovered,
                destination,
            ) {
                continue;
            }
            if pressed || hovered {
                title.composite_rect(
                    destination,
                    RgbaPixel::new(255, 255, 255, if pressed { 60 } else { 30 }),
                );
            }
            let mx = (x + width / 2) as u32;
            let my = client.extents.top / 2;
            let radius = (width as u32 / 6).max(1);
            for offset in 0..radius * 2 {
                let px = mx.saturating_sub(radius) + offset;
                let mut mark = |x, y| {
                    title.fill_rect(
                        rect(i64::from(x), i64::from(y), stroke, stroke),
                        RgbaPixel::WHITE,
                    );
                };
                match kind {
                    b'C' => {
                        mark(px, my.saturating_sub(radius) + offset);
                        mark(px, my + radius - offset);
                    }
                    b'M' | b'T' => {
                        mark(px, my.saturating_sub(radius));
                        mark(px, my + radius);
                        mark(
                            mx.saturating_sub(radius),
                            my.saturating_sub(radius) + offset,
                        );
                        mark(mx + radius, my.saturating_sub(radius) + offset);
                    }
                    b'O' => {
                        mark(px, my.saturating_sub(radius));
                        mark(px, my);
                        mark(px, my + radius);
                    }
                    b'S' => {
                        mark(px, my.saturating_sub(stroke));
                        mark(px, my + stroke);
                    }
                    _ => mark(px, my),
                }
            }
        }
        if self.effective_attention(client) {
            let height =
                (client.scale.snap_edge(2)?.max(1) as u32).min(title.dimensions().height());
            title.fill_rect(
                rect(
                    0,
                    i64::from(title.dimensions().height() - height),
                    title.dimensions().width(),
                    height,
                ),
                RgbaPixel::new(245, 162, 44, 255),
            );
        }
        self.connection.upload_surface(
            client.frame,
            client.gc,
            &title,
            X11ImagePosition { x: 0, y: 0 },
        )?;
        for (part, edge) in [
            (
                "left",
                rect(
                    0,
                    i64::from(client.extents.top),
                    client.extents.left,
                    frame.height().saturating_sub(client.extents.top),
                ),
            ),
            (
                "right",
                rect(
                    i64::from(frame.width().saturating_sub(client.extents.right)),
                    i64::from(client.extents.top),
                    client.extents.right,
                    frame.height().saturating_sub(client.extents.top),
                ),
            ),
            (
                "bottom",
                rect(
                    0,
                    i64::from(frame.height().saturating_sub(client.extents.bottom)),
                    frame.width(),
                    client.extents.bottom,
                ),
            ),
        ] {
            if edge.is_empty() {
                continue;
            }
            let mut strip =
                CpuSurface::new(PixelDimensions::new(edge.width(), edge.height())?, color)?;
            let region = strip.dimensions().bounds();
            self.decoration_theme
                .overlay(&mut strip, part, active, false, region);
            self.connection.upload_surface(
                client.frame,
                client.gc,
                &strip,
                X11ImagePosition {
                    x: edge.x() as i16,
                    y: edge.y() as i16,
                },
            )?;
        }
        Ok(())
    }

    /// Re-fit placement intent after output, reservation or appearance changes. Recovery
    /// replaces the connector binding so reconnecting an old display never steals windows back.
    fn reflow_snap(&mut self, id: u32, geometry_changed: bool) -> DesktopWmResult<()> {
        let client = &self.clients[&id];
        let target = self.snapping.placement(id).or(client.fullscreen_snap);
        let Some(target) = target else {
            return Ok(());
        };
        let suspended = client.fullscreen;
        let mut outputs = self.outputs.clone();
        outputs.sort_by_key(|output| {
            std::cmp::Reverse((
                output.name == client.snap_output,
                output_rank(output, target.frame),
                std::cmp::Reverse(output.name.clone()),
            ))
        });
        for output in &outputs {
            let fitted = match target.layout {
                Some(layout) => self.layout_target_on(id, layout, output),
                None if !geometry_changed && output.name == client.snap_output => self
                    .snap_frame_on(id, target.frame, output)
                    .map(|frame| DesktopSnapTarget {
                        frame,
                        layout: None,
                    }),
                None => continue,
            };
            let Ok(fitted) = fitted else {
                continue;
            };
            if suspended {
                let client = self.clients.get_mut(&id).unwrap();
                client.fullscreen_snap = Some(fitted);
                client.snap_output = output.name.clone();
            } else {
                self.set_snap_placement(id, fitted, output);
            }
            return Ok(());
        }
        // A custom physical rectangle has no layout to preserve. Impossible layouts also
        // recover as floating windows without discarding their first logical restore snapshot.
        let output = outputs.first().expect("WM always has an output");
        let client = &self.clients[&id];
        let snapshot = client.snap_restore.unwrap_or(DesktopSnapRestoreGeometry {
            client: client.normal,
            scale: client.normal_scale,
            output: output.bounds,
        });
        let extents = self.frame_extents(output, client.decorated, false);
        let bounds = match self.restored_client(id, snapshot, output) {
            Ok(bounds) => bounds,
            Err(_) => {
                let wanted = snapshot.on_output(output.bounds, output.scale)?;
                let legal = client.hints.constrain_recovery(
                    wanted,
                    DesktopSnapSize {
                        width: u32::from(u16::MAX)
                            .saturating_sub(extents.left + extents.right)
                            .max(1),
                        height: u32::from(u16::MAX)
                            .saturating_sub(extents.top + extents.bottom)
                            .max(1),
                    },
                );
                extents.inner(position_frame(extents.outer(legal), self.area_for(output)))
            }
        };
        self.snapping.clear(id);
        let client = self.clients.get_mut(&id).unwrap();
        client.fullscreen_snap = None;
        client.horizontal = false;
        client.vertical = false;
        client.normal = bounds;
        client.normal_scale = output.scale;
        client.snap_output = output.name.clone();
        client.output = output.name.clone();
        client.bounds = if suspended { output.bounds } else { bounds };
        Ok(())
    }

    fn refresh(&mut self) -> DesktopWmResult<()> {
        if !self.stopped {
            self.install_snap_keyboard()?;
        }
        let policy_changed = self.refresh_preferences();
        if let Some(path) = self.connection.published_scale_policy_path()? {
            self.appearance_path =
                Some(crate::desktop_scale_bridge::DesktopScaleBridgeProfile::path_for(&path));
        }
        let color_token = self.color.as_ref().and_then(|c| c.snapshot().token());
        let color_changed = color_token != self.color_token;
        self.color_token = color_token;
        let mut appearance_changed = policy_changed;
        if let Some(path) = &self.appearance_path {
            if let Ok(profile) = crate::desktop_scale_bridge::DesktopScaleBridgeProfile::load(path)
            {
                if profile != self.appearance {
                    let search = crate::gdk_desktop::GdkCursorThemeSearch::from_environment()?;
                    self.cursor_search = if let Some(theme) = &profile.cursor_theme {
                        search.with_theme(theme)?
                    } else {
                        search
                    };
                    self.appearance = profile;
                    appearance_changed = true;
                }
            }
        }
        let root_geometry = self.connection.query_window_geometry(self.root)?.geometry;
        let root_bounds = rect(
            0,
            0,
            u32::from(root_geometry.width),
            u32::from(root_geometry.height),
        );
        let mut outputs = match self
            .connection
            .discover_outputs(&X11OutputOptions::default())
        {
            Ok(snapshot) if !snapshot.stable_topology => return Ok(()),
            Ok(snapshot) => snapshot
                .outputs
                .into_iter()
                .map(|output| DesktopWmOutput {
                    name: output.name,
                    bounds: output.bounds,
                    scale: output.scale,
                    primary: output.primary,
                })
                .collect::<Vec<_>>(),
            Err(X11Error::Unsupported(_)) => Vec::new(),
            Err(error) => return Err(error.into()),
        };
        outputs.retain(|output| !output.bounds.is_empty());
        if outputs.is_empty() {
            outputs.push(DesktopWmOutput {
                name: "screen".into(),
                bounds: root_bounds,
                scale: ScaleFactor::default(),
                primary: true,
            });
        }
        let mut reservations = Vec::new();
        let docks: Vec<_> = self
            .clients
            .iter()
            .filter(|(_, c)| c.dock && c.mapped)
            .map(|(id, c)| (*id, c.window))
            .collect();
        for (id, window) in docks {
            let property = self.atom(RESERVATION_PROPERTY)?;
            let cardinal = self.atom(b"CARDINAL")?;
            if let Ok(value) = self.connection.get_property(
                window,
                property,
                None,
                0,
                crate::desktop_panel::reservation::RESERVATION_WORDS as u32,
                false,
            ) {
                if value.property_type.is_some() {
                    if value.property_type == Some(cardinal)
                        && value.format == 32
                        && value.bytes_after == 0
                    {
                        let values: Vec<_> = value
                            .data
                            .map(|d| {
                                d.encoded()
                                    .chunks_exact(size_of::<u32>())
                                    .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
                                    .collect()
                            })
                            .unwrap_or_default();
                        if let Ok(Some(record)) = PanelReservation::decode(&values) {
                            let edge = match record.edge {
                                PanelEdge::Top => DesktopReservationEdge::Top,
                                PanelEdge::Bottom => DesktopReservationEdge::Bottom,
                                PanelEdge::Left => DesktopReservationEdge::Left,
                                PanelEdge::Right => DesktopReservationEdge::Right,
                                PanelEdge::Floating => continue,
                            };
                            reservations.push((
                                id,
                                DesktopReservation {
                                    bounds: record.bounds,
                                    edge,
                                },
                            ));
                        }
                    }
                    continue;
                }
            }
            if let Ok(values) = self.words(window, PANEL_RESERVATION_PROPERTY, b"CARDINAL") {
                if let Some(bounds) = wire_rect(&values).filter(|r| !r.is_empty()) {
                    reservations.push((
                        id,
                        DesktopReservation {
                            bounds,
                            edge: DesktopReservationEdge::Top,
                        },
                    ));
                    continue;
                }
            }
            let partial = self
                .words(window, b"_NET_WM_STRUT_PARTIAL", b"CARDINAL")
                .unwrap_or_default();
            let words = if partial.len() == 12 {
                partial
            } else {
                self.words(window, b"_NET_WM_STRUT", b"CARDINAL")
                    .unwrap_or_default()
            };
            reservations.extend(
                strut_reservations(root_bounds, &words)
                    .into_iter()
                    .map(|r| (id, r)),
            );
        }
        let monitors = match self
            .connection
            .desktop_operation(X11DesktopOperation::Native(
                X11NativeDesktopOperation::XineramaScreens { window: self.check },
            )) {
            Ok(X11DesktopResult::Native(X11NativeDesktopResult::XineramaScreens(monitors)))
                if !monitors.is_empty() =>
            {
                monitors
            }
            Ok(_) | Err(X11Error::Unsupported(_)) => vec![root_bounds],
            Err(error) => return Err(error.into()),
        };
        let identities_changed = self.outputs.iter().map(|o| &o.name).collect::<Vec<_>>()
            != outputs.iter().map(|o| &o.name).collect::<Vec<_>>();
        let geometry_changed = outputs != self.outputs
            || reservations != self.reservations
            || monitors != self.monitors;
        if identities_changed || monitors.len() != self.monitors.len() {
            let affected = self
                .clients
                .iter()
                .filter(|(_, c)| c.fullscreen_monitors.is_some())
                .map(|(id, _)| *id)
                .collect::<Vec<_>>();
            for id in affected {
                self.clients.get_mut(&id).unwrap().fullscreen_monitors = None;
                let p = self.atom(b"_NET_WM_FULLSCREEN_MONITORS")?;
                self.connection
                    .delete_property(self.clients[&id].window, p)?;
            }
        }
        self.monitors = monitors;
        let changed = geometry_changed || appearance_changed;
        if changed {
            self.reflow_hung_dialog()?;
            self.end_cycle(false)?;
            self.dismiss_window_menu()?;
            self.close_layout_picker()?;
        }
        if changed && self.drag.is_some() {
            self.end_drag(false)?;
        }
        self.outputs = outputs;
        self.reservations = reservations;
        let mut words = vec![WORKAREA_VERSION];
        for output in &self.outputs {
            words.extend(rectangle_words(output.bounds));
            words.extend(rectangle_words(self.area_for(output)));
        }
        self.root_words(OUTPUT_WORKAREAS_PROPERTY, b"CARDINAL", words)?;
        let global_reservations: Vec<_> = self.reservations.iter().map(|(_, r)| *r).collect();
        let global = desktop_workarea(root_bounds, &global_reservations);
        let mut words = Vec::new();
        for _ in 0..self.workspace_count {
            words.extend(rectangle_words(global));
        }
        self.root_words(b"_NET_WORKAREA", b"CARDINAL", words)?;
        self.root_words(
            b"_NET_DESKTOP_GEOMETRY",
            b"CARDINAL",
            vec![root_bounds.width(), root_bounds.height()],
        )?;
        self.root_words(
            b"_NET_DESKTOP_VIEWPORT",
            b"CARDINAL",
            vec![0; self.workspace_count as usize * 2],
        )?;
        if changed {
            let ids: Vec<_> = self.clients.keys().copied().collect();
            for id in ids {
                if appearance_changed {
                    if let Some(client) = self.clients.get_mut(&id) {
                        if let Some(cursor) = client.cursor.take() {
                            self.connection.retire_native_cursor(cursor)?;
                        }
                    }
                }
                if let Err(error) = self
                    .reflow_snap(id, geometry_changed)
                    .and_then(|()| self.arrange(id))
                {
                    eprintln!("HexTk WM output change: {error}");
                }
            }
        }
        if color_changed {
            for id in self.clients.keys().copied().collect::<Vec<_>>() {
                if let Some(client) = self.clients.remove(&id) {
                    let result = self.paint(&client);
                    self.clients.insert(id, client);
                    result?;
                }
            }
        }
        self.restack()?;
        Ok(())
    }

    fn publish_clients(&mut self) -> DesktopWmResult<()> {
        self.root_words(b"_NET_CLIENT_LIST", b"WINDOW", self.mapping_order.clone())?;
        self.root_words(
            b"_NET_ACTIVE_WINDOW",
            b"WINDOW",
            vec![self.active.unwrap_or(0)],
        )?;
        self.restack()
    }

    fn client_layer(&self, c: &Client) -> ClientLayer {
        if c.desktop {
            ClientLayer::Desktop
        } else if c.fullscreen
            && self.active.is_some_and(|a| {
                a == c.window.id() || self.groups.ancestors(a).contains(&c.window.id())
            })
        {
            ClientLayer::Fullscreen
        } else if self
            .atoms
            .get(b"_NET_WM_STATE_BELOW".as_slice())
            .is_some_and(|a| c.states.contains(&a.id()))
        {
            ClientLayer::Below
        } else if c.dock {
            ClientLayer::Dock
        } else if self
            .atoms
            .get(b"_NET_WM_STATE_ABOVE".as_slice())
            .is_some_and(|a| c.states.contains(&a.id()))
        {
            ClientLayer::Above
        } else {
            ClientLayer::Normal
        }
    }

    fn effective_layer(&self, id: u32) -> u8 {
        let mut members = self.groups.ancestors(id);
        members.insert(id);
        members
            .iter()
            .filter_map(|id| self.clients.get(id))
            .map(|c| self.client_layer(c) as u8)
            .max()
            .unwrap_or(0)
    }

    fn restack(&mut self) -> DesktopWmResult<()> {
        let layers = self
            .clients
            .iter()
            .map(|(id, c)| (*id, self.client_layer(c) as u8))
            .collect();
        let order = self.groups.stack(&self.order, &layers);
        if self.published.get(b"_NET_CLIENT_LIST_STACKING".as_slice()) == Some(&order) {
            return Ok(());
        }
        for id in &order {
            let client = &self.clients[id];
            self.connection
                .stack_window(client.frame, None, X11StackMode::Above)?;
        }
        if let Some(preview) = &self.preview {
            preview.raise(&mut self.connection)?;
        }
        self.raise_layout_picker()?;
        self.raise_cycle()?;
        if let Some(view) = &self.overview {
            self.connection
                .stack_window(view.window, None, X11StackMode::Above)?;
        }
        if let Some(menu) = &self.window_menu {
            self.connection
                .stack_window(menu.window, None, X11StackMode::Above)?;
        }
        self.root_words(b"_NET_CLIENT_LIST_STACKING", b"WINDOW", order)
    }

    // Xfwm's show-desktop remembers only non-iconified regular clients. Explicit activation
    // or a new client cancels that restoration set, leaving other hidden clients minimized.
    fn cancel_show_desktop(&mut self) -> DesktopWmResult<()> {
        if self.showing_desktop {
            self.showing_desktop = false;
            self.desktop_previous_active = None;
            for client in self.clients.values_mut() {
                if client.show_hidden {
                    client.minimized = true;
                    client.show_hidden = false;
                }
            }
            self.root_words(b"_NET_SHOWING_DESKTOP", b"CARDINAL", vec![0])?;
        }
        Ok(())
    }

    fn desktop_focus_target(&self) -> X11PeerWindow {
        self.clients
            .values()
            .find(|c| c.desktop && c.mapped && c.title.starts_with("Hexface Desktop — "))
            .map_or(self.root, |c| c.window)
    }

    fn set_show_desktop(&mut self, showing: bool) -> DesktopWmResult<()> {
        if self.showing_desktop == showing {
            return Ok(());
        }
        let skip = self.atom(b"_NET_WM_STATE_SKIP_TASKBAR")?.id();
        self.showing_desktop = showing;
        if showing {
            self.desktop_previous_active = self.active.take();
            self.connection.set_input_focus(
                X11FocusDestination::Peer(self.desktop_focus_target()),
                X11FocusRevert::PointerRoot,
                X11FocusTime::current_time(),
            )?;
        }
        for client in self.clients.values_mut() {
            client.show_hidden = showing
                && !client.dock
                && !client.desktop
                && !client.minimized
                && !client.states.contains(&skip);
        }
        self.root_words(
            b"_NET_SHOWING_DESKTOP",
            b"CARDINAL",
            vec![u32::from(showing)],
        )?;
        let ids: Vec<_> = self.clients.keys().copied().collect();
        for id in ids {
            self.arrange(id)?;
        }
        if !showing {
            let previous = self.desktop_previous_active.take();
            let eligible = |id: &u32| {
                self.clients
                    .get(id)
                    .is_some_and(|c| !c.dock && !c.desktop && self.client_visible(c))
            };
            let target = previous
                .filter(eligible)
                .or_else(|| self.order.iter().rev().find(|id| eligible(id)).copied());
            if let Some(id) = target {
                self.activate(id, 0)?;
            }
        }
        self.publish_clients()
    }

    fn activate(&mut self, id: u32, time: u32) -> DesktopWmResult<()> {
        self.activate_with_raise(id, time, true)
    }

    fn activate_with_raise(&mut self, id: u32, time: u32, raise: bool) -> DesktopWmResult<()> {
        self.end_cycle(false)?;
        let id = self.modal_target(id)?;
        if self.window_menu.as_ref().is_some_and(|m| m.client != id) {
            self.close_window_menu()?;
        }
        let time = if time == 0 { self.server_time()? } else { time };
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.client != id)
        {
            self.close_layout_picker()?;
        }
        let Some(client) = self.clients.get(&id) else {
            return Ok(());
        };
        if client.dock || client.desktop {
            return Ok(());
        }
        let workspace = client.workspace;
        let window = client.window;
        let hints = self.words(window, b"WM_HINTS", b"WM_HINTS")?;
        let passive = hints.len() < 2 || hints[0] & INPUT_HINT == 0 || hints[1] != 0;
        let take_focus = self.atom(b"WM_TAKE_FOCUS")?.id();
        let offered_focus = self
            .words(window, b"WM_PROTOCOLS", b"ATOM")?
            .contains(&take_focus);
        if !passive && !offered_focus {
            return Ok(());
        }
        if workspace != ALL_WORKSPACES && workspace != self.workspace {
            self.workspace = workspace;
            self.root_words(b"_NET_CURRENT_DESKTOP", b"CARDINAL", vec![workspace])?;
        }
        self.cancel_show_desktop()?;
        let old = self.active.replace(id);
        self.focus_history.retain(|other| *other != id);
        self.focus_history.insert(0, id);
        {
            let c = self.clients.get_mut(&id).unwrap();
            c.attention_requested = false;
            c.urgency_acknowledged = true;
        }
        let mut family = self.groups.ancestors(id);
        family.insert(id);
        for member in family {
            if let Some(client) = self.clients.get_mut(&member) {
                client.minimized = false;
                client.show_hidden = false;
            }
        }
        if raise {
            self.raise_client(id);
        }
        let attention = self.atom(b"_NET_WM_STATE_DEMANDS_ATTENTION")?.id();
        self.clients.get_mut(&id).unwrap().states.remove(&attention);
        let ids: Vec<_> = self.clients.keys().copied().collect();
        for other in ids {
            self.arrange(other)?;
        }
        if passive {
            let time = if time == 0 {
                X11FocusTime::current_time()
            } else {
                X11FocusTime::timestamp(time)?
            };
            self.connection.set_input_focus(
                X11FocusDestination::Peer(window),
                X11FocusRevert::PointerRoot,
                time,
            )?;
        }
        if !passive {
            self.connection.set_input_focus(
                X11FocusDestination::PointerRoot,
                X11FocusRevert::PointerRoot,
                X11FocusTime::timestamp(time)?,
            )?;
        }
        if offered_focus {
            self.send(window, b"WM_PROTOCOLS", [take_focus, time, 0, 0, 0])?;
        }
        self.focus_timestamp = time;
        if old != self.active {
            self.publish_clients()?;
        } else {
            self.restack()?;
        }
        Ok(())
    }

    fn send(
        &mut self,
        window: X11PeerWindow,
        name: &[u8],
        payload: [u32; 5],
    ) -> DesktopWmResult<()> {
        let message_type = self.atom(name)?;
        self.connection
            .desktop_operation(X11DesktopOperation::ClientMessage {
                destination: window,
                window,
                message_type,
                payload,
            })?;
        Ok(())
    }

    fn close(&mut self, id: u32, time: u32) -> DesktopWmResult<()> {
        if !self.action_allowed(id, crate::wm_actions::WmAction::Title(TitleAction::Close)) {
            return Ok(());
        }
        let Some(client) = self.clients.get(&id) else {
            return Ok(());
        };
        let window = client.window;
        let delete = self.atom(b"WM_DELETE_WINDOW")?.id();
        self.begin_client_ping(id)?;
        if self
            .words(window, b"WM_PROTOCOLS", b"ATOM")?
            .contains(&delete)
        {
            self.send(window, b"WM_PROTOCOLS", [delete, time, 0, 0, 0])?;
        } else {
            self.connection.wm_kill_client(window)?;
        }
        Ok(())
    }

    fn unmanage(&mut self, id: u32, destroyed: bool) -> DesktopWmResult<()> {
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.client == id)
        {
            self.close_layout_picker()?;
        }
        if self.pressed_button.is_some_and(|(owner, _)| owner == id) {
            self.pressed_button = None;
        }
        if self.hover_button.is_some_and(|(owner, _)| owner == id) {
            self.hover_button = None;
        }
        if self
            .pending_title_action
            .is_some_and(|(owner, _)| owner == id)
        {
            self.pending_title_action = None;
        }
        if self.window_menu.as_ref().is_some_and(|m| m.client == id) {
            self.close_window_menu()?;
        }
        self.session.candidates.remove(&id);
        self.retire_protocol_client(id)?;
        self.snapping.clear(id);
        let Some(client) = self.clients.remove(&id) else {
            return Ok(());
        };
        self.order.retain(|other| *other != id);
        self.mapping_order.retain(|other| *other != id);
        self.focus_history.retain(|other| *other != id);
        let was_active = self.active == Some(id);
        if was_active {
            self.active = None;
        }
        if self.drag.is_some_and(|d| d.client == id) {
            self.end_drag(false)?;
        }
        let destroyed = if destroyed {
            true
        } else {
            match self.connection.query_window_attributes(client.window) {
                Ok(_) => false,
                Err(X11Error::ServerRequest(error)) if error.code == BAD_WINDOW => true,
                Err(error) => return Err(error.into()),
            }
        };
        if let Some(clicks) = &mut self.focus_clicks {
            if let Err(e) = clicks.remove(id, destroyed) {
                eprintln!("Hexface click retirement: {e}");
            }
        }
        if !destroyed {
            let still_framed = self
                .connection
                .query_window_tree(client.window)?
                .parent
                .is_some_and(|p| p.id() == client.frame.id());
            if still_framed {
                self.core(
                    client.window,
                    X11PeerCoreOperation::Reparent {
                        parent: self.root,
                        x: client.bounds.x() as i16,
                        y: client.bounds.y() as i16,
                    },
                )?;
            }
            self.connection.wm_configure(
                client.window,
                X11WmConfigure {
                    border: Some(client.original_border),
                    ..Default::default()
                },
            )?;
            self.connection.wm_save_set(client.window, false)?;
            for name in [
                b"_NET_FRAME_EXTENTS".as_slice(),
                b"WM_STATE",
                b"_NET_WM_ALLOWED_ACTIONS",
                SNAP_STATE_PROPERTY,
            ] {
                let property = self.atom(name)?;
                self.connection
                    .desktop_operation(X11DesktopOperation::Native(
                        X11NativeDesktopOperation::PropertyDelete {
                            window: client.window,
                            property,
                        },
                    ))?;
            }
        }
        if !destroyed && !self.stopped {
            let property = self.atom(b"_NET_WM_DESKTOP")?;
            self.connection
                .desktop_operation(X11DesktopOperation::Native(
                    X11NativeDesktopOperation::PropertyDelete {
                        window: client.window,
                        property,
                    },
                ))?;
        }
        self.connection.free_graphics_context(client.gc)?;
        if let Some(cursor) = client.cursor {
            self.connection.retire_native_cursor(cursor)?;
        }
        if self.connection.validate_owned_window(client.frame).is_ok() {
            self.connection.destroy_window(client.frame)?;
        }
        self.retire_relationship_target(id)?;
        self.rebuild_relationships(false)?;
        if was_active && !self.stopped {
            if let Some(next) = self
                .order
                .iter()
                .rev()
                .find(|id| {
                    self.clients
                        .get(id)
                        .is_some_and(|c| !c.dock && !c.desktop && c.mapped)
                })
                .copied()
            {
                self.activate(next, 0)?;
            }
        }
        self.refresh()?;
        self.publish_clients()
    }

    fn shutdown(&mut self) -> DesktopWmResult<()> {
        self.dismiss_overview();
        if self.stopped {
            return Ok(());
        }
        if self.session.path.is_some() {
            if let Err(error) = self.save_session(false) {
                eprintln!("Hexface WM session checkpoint: {error}");
            }
        }
        self.stopped = true;
        self.close_hung_dialog()?;
        self.end_cycle(false)?;
        self.close_window_menu()?;
        self.close_layout_picker()?;
        self.end_drag(false)?;
        self.release_snap_keyboard()?;
        if let Some(clicks) = &mut self.focus_clicks {
            let _ = clicks.thaw();
        }
        self.focus_clicks = None;
        let clients: Vec<_> = self.clients.keys().copied().collect();
        for id in clients {
            if let Some(c) = self.clients.get(&id) {
                let _ = self.core(c.window, X11PeerCoreOperation::Map);
            }
            let _ = self.unmanage(id, false);
        }
        if self.words(self.root, b"_NET_SUPPORTING_WM_CHECK", b"WINDOW")? == [self.check.id()] {
            let mut properties: Vec<_> = self.published.keys().cloned().collect();
            properties.push(b"_NET_SUPPORTING_WM_CHECK".to_vec());
            properties.push(b"_NET_DESKTOP_NAMES".to_vec());
            for name in properties {
                let _ = self.delete_root_property(&name);
            }
        }
        if let Some(selection) = self.selection {
            if self
                .connection
                .get_selection_owner(selection)?
                .window
                .is_some_and(|w| w.id() == self.check.id())
            {
                self.connection.set_selection_owner(selection, None, 0)?;
            }
        }
        let _ = self.connection.destroy_window(self.check);
        self.connection
            .set_peer_event_mask(self.root, X11EventMask::from_bits(0)?)?;
        self.connection.synchronize()?;
        Ok(())
    }

    fn change_state(&mut self, id: u32, operation: u32, atoms: &[u32]) -> DesktopWmResult<()> {
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.client == id)
        {
            self.close_layout_picker()?;
        }
        if operation > 2 {
            return Ok(());
        }
        let horizontal = self.atom(b"_NET_WM_STATE_MAXIMIZED_HORZ")?.id();
        let vertical = self.atom(b"_NET_WM_STATE_MAXIMIZED_VERT")?.id();
        let fullscreen = self.atom(b"_NET_WM_STATE_FULLSCREEN")?.id();
        if operation == 0
            && atoms.contains(&horizontal)
            && atoms.contains(&vertical)
            && self
                .clients
                .get(&id)
                .is_some_and(|client| client.snap_restore.is_some() && !client.fullscreen)
        {
            self.restore_snap(id)?;
            return self.restack();
        }
        let allowed_states = self.supported_states()?;
        let previous_snap = self.snapping.placement(id);
        if atoms
            .iter()
            .any(|atom| [horizontal, vertical, fullscreen].contains(atom))
        {
            self.snapping.clear(id);
        }
        let shade = self.atom(b"_NET_WM_STATE_SHADED")?.id();
        let hidden = self.atom(b"_NET_WM_STATE_HIDDEN")?.id();
        let focused = self.atom(b"_NET_WM_STATE_FOCUSED")?.id();
        let sticky = self.atom(b"_NET_WM_STATE_STICKY")?.id();
        let above = self.atom(b"_NET_WM_STATE_ABOVE")?.id();
        let below = self.atom(b"_NET_WM_STATE_BELOW")?.id();
        let Some(client) = self.clients.get(&id) else {
            return Ok(());
        };
        let output = self.output_for(if client.fullscreen {
            client.normal
        } else {
            client.bounds
        });
        let area = self.area_for(&output);
        let actions = atoms
            .iter()
            .copied()
            .filter(|atom| *atom != 0)
            .map(|atom| {
                use crate::wm_actions::WmAction as A;
                let action = if atom == horizontal {
                    Some(A::Title(TitleAction::MaximizeHorizontal))
                } else if atom == vertical {
                    Some(A::Title(TitleAction::MaximizeVertical))
                } else if atom == fullscreen {
                    Some(A::Fullscreen)
                } else if atom == shade {
                    Some(A::Title(TitleAction::Shade))
                } else if atom == sticky {
                    Some(A::Title(TitleAction::Stick))
                } else if atom == above {
                    Some(A::Above)
                } else if atom == below {
                    Some(A::Below)
                } else {
                    None
                };
                (atom, action.is_none_or(|a| self.action_allowed(id, a)))
            })
            .collect::<BTreeMap<_, _>>();
        let attention = self.atom(b"_NET_WM_STATE_DEMANDS_ATTENTION")?.id();
        let client = self.clients.get_mut(&id).unwrap();
        let was_constrained = client.horizontal || client.vertical || client.fullscreen;
        let was_fullscreen = client.fullscreen;
        let mut seen = BTreeSet::new();
        for atom in atoms
            .iter()
            .copied()
            .filter(|atom| allowed_states.contains(atom) && *atom != hidden && *atom != focused)
        {
            if !seen.insert(atom) {
                continue;
            }
            if atom == shade && (!client.decorated || client.fullscreen) {
                continue;
            }
            let enabled = match operation {
                0 => false,
                1 => true,
                _ => !client.states.contains(&atom),
            };
            if enabled && !actions.get(&atom).copied().unwrap_or(true) {
                continue;
            }
            if atom == attention {
                client.attention_requested = enabled && self.active != Some(id);
            }
            if enabled {
                if atom == above {
                    client.states.remove(&below);
                } else if atom == below {
                    client.states.remove(&above);
                }
                client.states.insert(atom);
            } else {
                client.states.remove(&atom);
            }
            if atom == horizontal {
                client.horizontal = enabled;
            }
            if atom == vertical {
                client.vertical = enabled;
            }
            if atom == fullscreen {
                client.fullscreen = enabled;
                if enabled {
                    client.states.remove(&shade);
                }
            }
            if atom == sticky {
                client.workspace = if enabled {
                    ALL_WORKSPACES
                } else {
                    self.workspace
                };
            }
        }
        let sticky_workspace = client.workspace;
        let sticky_change = atoms.contains(&sticky);
        let constrained = client.horizontal || client.vertical || client.fullscreen;
        if !was_fullscreen && client.fullscreen {
            client.fullscreen_snap = previous_snap;
        }
        let return_snap = if was_fullscreen && !client.fullscreen {
            client.fullscreen_snap.take()
        } else {
            None
        };
        if !was_constrained && constrained {
            client.normal = client
                .snap_restore
                .map_or(client.bounds, |snapshot| snapshot.client);
            client.normal_scale = client
                .snap_restore
                .map_or(client.scale, |snapshot| snapshot.scale);
        }
        if (was_constrained && !constrained) || (was_fullscreen && !client.fullscreen) {
            client.bounds = normal_on_output(client.normal, client.normal_scale, &output, area);
        }
        if let Some(target) = return_snap {
            self.apply_snap(id, target)?;
            return self.restack();
        }
        if sticky_change {
            for member in self.groups.family(id) {
                if let Some(c) = self.clients.get_mut(&member) {
                    c.workspace = sticky_workspace;
                }
            }
        }
        let relation = self.read_relationship(id)?;
        self.clients.get_mut(&id).unwrap().relationship = relation;
        self.rebuild_relationships(true)?;
        self.restack()
    }

    fn configure(&mut self, id: u32, changes: X11WmConfigure) -> DesktopWmResult<()> {
        if self.drag.is_some_and(|d| d.client == id)
            && (changes.x.is_some()
                || changes.y.is_some()
                || changes.width.is_some()
                || changes.height.is_some())
        {
            self.end_drag(false)?;
        }
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.client == id)
        {
            self.close_layout_picker()?;
        }
        if changes.x.is_some()
            || changes.y.is_some()
            || changes.width.is_some()
            || changes.height.is_some()
        {
            self.snapping.clear(id);
        }
        let Some(client) = self.clients.get(&id) else {
            let window = self.connection.peer_window(id)?;
            self.connection.wm_configure(window, changes)?;
            return Ok(());
        };
        if !client.horizontal && !client.vertical && !client.fullscreen {
            let requested = rect(
                client.bounds.x(),
                client.bounds.y(),
                changes
                    .width
                    .map_or(client.bounds.width(), u32::from)
                    .max(1),
                changes
                    .height
                    .map_or(client.bounds.height(), u32::from)
                    .max(1),
            );
            let legal = if client.dock || client.desktop {
                Some(requested)
            } else {
                self.legal_client_geometry(id, requested, 0)
            };
            if let Some(legal) = legal {
                let size = DesktopSnapSize {
                    width: legal.width(),
                    height: legal.height(),
                };
                if let Some(bounds) = client.gravity.position(
                    client.bounds,
                    size,
                    changes.x.map(i64::from),
                    changes.y.map(i64::from),
                    client.extents,
                ) {
                    let c = self.clients.get_mut(&id).unwrap();
                    c.bounds = bounds;
                    c.normal = bounds;
                    c.normal_scale = c.scale;
                    if changes.x.is_some()
                        || changes.y.is_some()
                        || changes.width.is_some()
                        || changes.height.is_some()
                    {
                        c.snap_restore = None;
                    }
                }
            }
        }
        if let Some(stack) = changes.stack {
            self.protocol_restack(
                id,
                [1, changes.sibling.unwrap_or(0), u32::from(stack), 0, 0],
            )?;
        }
        self.arrange(id)?;
        self.refresh()?;
        self.restack()
    }

    fn event(&mut self, event: X11Event) -> DesktopWmResult<()> {
        if let Some(request) = X11WmRequest::decode(&event)? {
            return match request {
                X11WmRequest::Map { window, .. } => self.manage(window),
                X11WmRequest::Configure {
                    window, changes, ..
                } => self.configure(window, changes),
            };
        }
        match event.kind {
            X11EventKind::Destroy { window, .. } if !event.synthetic => {
                self.retire_relationship_target(window)?;
                self.unmanage(window, true)?;
            }
            X11EventKind::Unmap {
                event_window,
                window,
                ..
            } if event_window == window || event.synthetic => {
                if let Some(client) = self.clients.get_mut(&window) {
                    if client.ignored_unmaps > 0 {
                        client.ignored_unmaps -= 1;
                    } else {
                        self.unmanage(window, false)?;
                    }
                }
            }
            X11EventKind::Expose {
                window,
                remaining: 0,
                ..
            } => {
                if self.hung_expose(window)? {
                    return Ok(());
                }
                if self.overview_expose(window)? {
                    return Ok(());
                }
                if self.cycle_expose(window)? {
                    return Ok(());
                }
                if self.window_menu_expose(window)? {
                    return Ok(());
                }
                if self.picker_expose(window)? {
                    return Ok(());
                }
                if let Some(preview) = &self.preview {
                    if preview.contains(window) {
                        return preview.repaint(&mut self.connection, window);
                    }
                }
                if let Some(id) = self
                    .clients
                    .iter()
                    .find(|(_, c)| c.frame.id() == window)
                    .map(|(id, _)| *id)
                {
                    if let Some(client) = self.clients.remove(&id) {
                        let result = self.paint(&client);
                        self.clients.insert(id, client);
                        result?;
                    }
                }
            }
            X11EventKind::Reparent { window, parent, .. } if !event.synthetic => {
                if self
                    .clients
                    .get(&window)
                    .is_some_and(|c| c.frame.id() != parent)
                {
                    self.unmanage(window, false)?;
                }
            }
            X11EventKind::PropertyChanged { window, atom, .. }
                if self.clients.contains_key(&window) =>
            {
                self.property_changed(window, atom)?
            }
            X11EventKind::ClientMessage {
                window,
                message_type,
                format: 32,
                data,
            } => {
                let mut words = [0; 5];
                for (slot, bytes) in words.iter_mut().zip(data.chunks_exact(size_of::<u32>())) {
                    *slot = u32::from_le_bytes(bytes.try_into().unwrap());
                }
                self.client_message(window, message_type, words)?;
            }
            X11EventKind::Crossing(crossing)
                if !crossing.entered && crossing.mode == NORMAL_CROSSING && !event.synthetic =>
            {
                self.leave_picker_hover(crossing.window);
                if self
                    .pending_focus
                    .is_some_and(|(id, _, _)| self.frame_client(crossing.window) == Some(id))
                {
                    self.pending_focus = None;
                }
                if self
                    .pending_raise
                    .is_some_and(|(id, _)| self.frame_client(crossing.window) == Some(id))
                {
                    self.pending_raise = None;
                }
            }
            X11EventKind::Crossing(crossing)
                if crossing.entered
                    && crossing.mode == NORMAL_CROSSING
                    && !event.synthetic
                    && self.drag.is_none()
                    && !self.showing_desktop =>
            {
                if !self.preferences.click_to_focus
                    && self.cycle.is_none()
                    && self.window_menu.is_none()
                {
                    if let Some(id) = self
                        .frame_client(crossing.window)
                        .filter(|id| self.clients.get(id).is_some_and(|c| c.mapped))
                    {
                        if self.active != Some(id) {
                            self.pending_focus = Some((
                                id,
                                crossing.time_ms,
                                Instant::now() + self.preferences.focus_delay,
                            ));
                        }
                    }
                }
            }
            X11EventKind::MappingChanged(change)
                if !event.synthetic
                    && matches!(
                        change.kind,
                        X11MappingKind::Keyboard | X11MappingKind::Modifier
                    ) =>
            {
                self.reflow_hung_dialog()?;
                self.end_cycle(false)?;
                self.dismiss_window_menu()?;
                self.close_layout_picker()?;
                self.install_snap_keyboard()?;
            }
            X11EventKind::Input(input) if !event.synthetic => self.input(input)?,
            X11EventKind::SelectionRequested(request) if !event.synthetic => {
                self.selection_request(request)?
            }
            X11EventKind::SelectionCleared { selection, .. } if !event.synthetic => {
                let name = self
                    .connection
                    .get_atom_name(self.connection.observed_atom(selection)?)?;
                if name.as_bytes().starts_with(b"WM_S") {
                    return Err("WM selection ownership was lost".into());
                }
            }
            _ => (),
        }
        Ok(())
    }

    fn reconcile_client_constraints(&mut self, id: u32) -> DesktopWmResult<()> {
        if self.drag.is_some_and(|drag| drag.client == id) {
            self.snapping.clear(id);
        } else {
            self.reflow_snap(id, false)?;
        }
        self.arrange(id)
    }

    fn property_changed(&mut self, id: u32, atom: u32) -> DesktopWmResult<()> {
        self.protocol_properties_changed(id, atom)?;
        if self.retry_session_identity(id, atom)? {
            return Ok(());
        }
        let window = self.clients[&id].window;
        if atom == self.atom(b"WM_HINTS")?.id() {
            self.refresh_urgency(id)?;
        }
        if [
            self.atom(b"WM_TRANSIENT_FOR")?.id(),
            self.atom(b"WM_CLIENT_LEADER")?.id(),
            self.atom(b"WM_HINTS")?.id(),
            self.atom(b"WM_PROTOCOLS")?.id(),
        ]
        .contains(&atom)
        {
            let relation = self.read_relationship(id)?;
            self.clients.get_mut(&id).unwrap().relationship = relation;
            return self.rebuild_relationships(true);
        } else if atom == self.atom(b"_MOTIF_WM_HINTS")?.id() {
            if self
                .picker
                .as_ref()
                .is_some_and(|picker| picker.client == id)
            {
                self.close_layout_picker()?;
            }
            let decorated = self.decorated(window)?;
            let shade = self.atom(b"_NET_WM_STATE_SHADED")?.id();
            let functions = crate::wm_actions::WindowCapabilities::from_motif(&self.words(
                window,
                b"_MOTIF_WM_HINTS",
                b"_MOTIF_WM_HINTS",
            )?);
            if let Some(client) = self.clients.get_mut(&id) {
                client.decorated = decorated && !client.dock && !client.desktop;
                client.functions = functions;
                if !client.decorated {
                    client.states.remove(&shade);
                }
            }
            self.reconcile_client_constraints(id)?;
        } else if atom == self.atom(b"WM_NORMAL_HINTS")?.id() {
            if self
                .picker
                .as_ref()
                .is_some_and(|picker| picker.client == id)
            {
                self.close_layout_picker()?;
            }
            if self.drag.is_some_and(|d| d.client == id) {
                self.end_drag(false)?;
            }
            let values = self.words(window, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS")?;
            let hints = SizeHints::from_words(&values);
            let c = self.clients.get_mut(&id).unwrap();
            c.hints = hints;
            c.user_position = values.first().is_some_and(|f| f & POSITION_HINTS != 0);
            c.gravity = if values.len() >= 18 && values[0] & WIN_GRAVITY_HINT != 0 {
                crate::window_geometry::WindowGravity::new(values[17]).unwrap_or_default()
            } else {
                Default::default()
            };
            let bounds = self.clients[&id].bounds;
            if let Some(legal) = self.legal_client_geometry(id, bounds, 0) {
                let c = self.clients.get_mut(&id).unwrap();
                c.bounds = legal;
                if !c.horizontal && !c.vertical && !c.fullscreen {
                    c.normal = legal;
                }
            }
            self.reconcile_client_constraints(id)?;
        } else if atom == self.atom(b"_NET_WM_NAME")?.id() || atom == self.atom(b"WM_NAME")?.id() {
            let title = self.title(window)?;
            self.clients.get_mut(&id).unwrap().title = title;
            self.arrange(id)?;
        } else if [
            self.atom(PANEL_RESERVATION_PROPERTY)?.id(),
            self.atom(b"_NET_WM_STRUT_PARTIAL")?.id(),
            self.atom(b"_NET_WM_STRUT")?.id(),
        ]
        .contains(&atom)
        {
            self.refresh()?;
        }
        Ok(())
    }

    fn client_message(&mut self, id: u32, atom: u32, words: [u32; 5]) -> DesktopWmResult<()> {
        if id == self.root.id()
            && atom == self.atom(crate::panel_navigation::TASK_VIEW_MESSAGE)?.id()
            && words == [1, 0, 0, 0, 0]
        {
            return self.toggle_overview();
        }
        if atom == self.atom(b"WM_PROTOCOLS")?.id() && self.pong(id, words)? {
            return Ok(());
        }
        if atom == self.atom(crate::wm_session::SESSION_REQUEST)?.id() {
            if id == self.root.id()
                && words[0] == crate::wm_session::VERSION
                && [crate::wm_session::SNAPSHOT, crate::wm_session::RESTORE].contains(&words[1])
            {
                return self.session_bridge(words);
            }
            if id != self.root.id()
                || words[0] != crate::wm_session::VERSION
                || ![crate::wm_session::SAVE, crate::wm_session::QUERY].contains(&words[1])
                || words[2] == 0
            {
                return Ok(());
            }
            let result = if words[1] == crate::wm_session::SAVE {
                self.save_session(true)
            } else {
                Ok(self.session.book_count())
            };
            let (status, count) = match result {
                Ok(count) => (0, count as u32),
                Err(error) => {
                    eprintln!("Hexface WM save request: {error}");
                    (1, 0)
                }
            };
            let receipt = [
                crate::wm_session::VERSION,
                words[2],
                status,
                count,
                self.check.id(),
            ];
            self.root_words(
                crate::wm_session::SESSION_RECEIPT,
                b"CARDINAL",
                receipt.to_vec(),
            )?;
            if words[3] != 0 {
                if let Ok(requestor) = self.connection.peer_window(words[3]) {
                    let _ = self.set_words(
                        requestor,
                        crate::wm_session::SESSION_RECEIPT,
                        b"CARDINAL",
                        &receipt,
                    );
                }
            }
            return Ok(());
        }
        if atom == self.atom(b"_NET_REQUEST_FRAME_EXTENTS")?.id() {
            let window = self.connection.peer_window(id)?;
            let native = self.connection.query_window_geometry(window)?.geometry;
            let output = self.output_for(rect(
                i64::from(native.x),
                i64::from(native.y),
                u32::from(native.width),
                u32::from(native.height),
            ));
            let decorated = self.decorated(window)?;
            let extents = self.frame_extents(&output, decorated, false);
            return self.set_words(window, b"_NET_FRAME_EXTENTS", b"CARDINAL", &extents.words());
        }
        if atom == self.atom(crate::workspaces::WORKSPACE_EDIT_PROPERTY)?.id() {
            if id != self.root.id()
                || words[0] != crate::workspaces::WORKSPACE_EDIT_VERSION
                || words[2] > 1
                || words[4] == 0
                || words[1] != self.workspace_count
            {
                return Ok(());
            }
            let edit = crate::workspaces::WorkspaceEdit {
                previous_count: words[1],
                index: words[3],
                insert: words[2] == 1,
            };
            let Ok(count @ 1..=ACTIVE_WORKSPACE_LIMIT) = edit.count() else {
                return Ok(());
            };
            self.end_drag(false)?;
            self.close_layout_picker()?;
            self.workspace = edit.relocate(self.workspace)?;
            for c in self.clients.values_mut() {
                c.workspace = edit.relocate(c.workspace)?;
            }
            self.workspace_count = count;
            self.root_words(b"_NET_CURRENT_DESKTOP", b"CARDINAL", vec![self.workspace])?;
            self.rebuild_relationships(false)?;
            self.refresh()?;
            // Keep the durable edit receipt across WM restarts until a later edit replaces it.
            self.set_words(
                self.root,
                crate::workspaces::WORKSPACE_EDIT_PROPERTY,
                b"CARDINAL",
                &words,
            )?;
            // Count acknowledges the fully relocated client, workarea and selected-desktop state.
            self.root_words(b"_NET_NUMBER_OF_DESKTOPS", b"CARDINAL", vec![count])?;
            return Ok(());
        }
        if atom == self.atom(b"_NET_CURRENT_DESKTOP")?.id() {
            if words[0] < self.workspace_count {
                self.workspace = words[0];
                self.root_words(b"_NET_CURRENT_DESKTOP", b"CARDINAL", vec![self.workspace])?;
                self.active = None;
                let ids: Vec<_> = self.clients.keys().copied().collect();
                for id in ids {
                    self.arrange(id)?;
                }
                self.publish_clients()?;
                self.refresh()?;
            }
        } else if atom == self.atom(b"_NET_SHOWING_DESKTOP")?.id() {
            self.set_show_desktop(words[0] != 0)?;
        } else if atom == self.atom(b"_NET_NUMBER_OF_DESKTOPS")?.id() {
            if (1..=ACTIVE_WORKSPACE_LIMIT).contains(&words[0]) {
                self.workspace_count = words[0];
                self.workspace = self.workspace.min(words[0] - 1);
                self.root_words(
                    b"_NET_NUMBER_OF_DESKTOPS",
                    b"CARDINAL",
                    vec![self.workspace_count],
                )?;
                self.root_words(b"_NET_CURRENT_DESKTOP", b"CARDINAL", vec![self.workspace])?;
                let ids: Vec<_> = self.clients.keys().copied().collect();
                for id in ids {
                    let client = self.clients.get_mut(&id).unwrap();
                    if client.workspace != ALL_WORKSPACES {
                        client.workspace = client.workspace.min(self.workspace_count - 1);
                    }
                    self.arrange(id)?;
                }
                self.refresh()?;
            }
        } else if !self.clients.contains_key(&id) {
            return Ok(());
        } else if atom == self.atom(SNAP_REQUEST_PROPERTY)?.id() {
            self.request_snap(id, DesktopSnapRequest::from_words(words)?)?;
        } else if atom == self.atom(b"_NET_ACTIVE_WINDOW")?.id() {
            let now = self.server_time()?;
            let requested = if words[1] == 0 {
                self.user_time(id)?
            } else {
                words[1]
            };
            if activation_allowed(
                self.preferences.prevent_focus_stealing,
                words[0],
                requested,
                self.last_user_time,
                now,
            ) {
                // User time decides permission; a fresh server time must actually acquire focus.
                self.activate(id, now)?;
            } else {
                self.demand_attention(id)?;
            }
        } else if atom == self.atom(b"_NET_RESTACK_WINDOW")?.id() {
            self.protocol_restack(id, words)?;
        } else if atom == self.atom(b"_NET_CLOSE_WINDOW")?.id() {
            if words[1] <= 2 {
                self.close(id, words[0])?;
            }
        } else if atom == self.atom(b"_NET_WM_FULLSCREEN_MONITORS")?.id() {
            if words[4] > 2 {
                return Ok(());
            }
            let indices = [words[0], words[1], words[2], words[3]];
            let valid = crate::window_geometry::fullscreen_span(&self.monitors, indices).is_some();
            self.clients.get_mut(&id).unwrap().fullscreen_monitors = valid.then_some(indices);
            let window = self.clients[&id].window;
            if valid {
                self.set_words(
                    window,
                    b"_NET_WM_FULLSCREEN_MONITORS",
                    b"CARDINAL",
                    &indices,
                )?;
            } else {
                let property = self.atom(b"_NET_WM_FULLSCREEN_MONITORS")?;
                self.connection.delete_property(window, property)?;
            }
            self.arrange(id)?;
            self.restack()?;
        } else if atom == self.atom(b"_NET_WM_STATE")?.id() {
            if words[3] <= 2 {
                self.change_state(id, words[0], &words[1..3])?;
            }
        } else if atom == self.atom(b"WM_CHANGE_STATE")?.id() && words[0] == ICCCM_ICONIC {
            if !self.action_allowed(
                id,
                crate::wm_actions::WmAction::Title(TitleAction::Minimize),
            ) {
                return Ok(());
            }
            self.clients.get_mut(&id).unwrap().minimized = true;
            let ids = self.clients.keys().copied().collect::<Vec<_>>();
            for id in ids {
                self.arrange(id)?;
            }
        } else if atom == self.atom(b"_NET_WM_DESKTOP")?.id() {
            if !self.action_allowed(id, crate::wm_actions::WmAction::Desktop(words[0], true)) {
                return Ok(());
            }
            if words[1] <= 2 && (words[0] == ALL_WORKSPACES || words[0] < self.workspace_count) {
                let client = self.clients.get_mut(&id).unwrap();
                client.workspace = words[0];
                let window = client.window;
                for member in self.groups.family(id) {
                    if let Some(c) = self.clients.get_mut(&member) {
                        c.workspace = words[0];
                    }
                }
                self.set_words(window, b"_NET_WM_DESKTOP", b"CARDINAL", &[words[0]])?;
                self.rebuild_relationships(false)?;
                self.refresh()?;
            }
        } else if atom == self.atom(b"_NET_MOVERESIZE_WINDOW")?.id() {
            if words[0] >> 16 != 0 || (words[0] >> 12) & 15 > 2 {
                return Ok(());
            }
            let code = words[0] & 255;
            let gravity = if code == 0 {
                self.clients[&id].gravity
            } else {
                match crate::window_geometry::WindowGravity::new(code) {
                    Ok(g) => g,
                    Err(_) => return Ok(()),
                }
            };
            let has = |bit: u32| words[0] & (1 << bit) != 0;
            let current = &self.clients[&id];
            let requested = rect(
                current.bounds.x(),
                current.bounds.y(),
                if has(10) {
                    words[3].min(u32::from(u16::MAX)).max(1)
                } else {
                    current.bounds.width()
                },
                if has(11) {
                    words[4].min(u32::from(u16::MAX)).max(1)
                } else {
                    current.bounds.height()
                },
            );
            if let Some(legal) = self.legal_client_geometry(id, requested, 0) {
                if let Some(bounds) = gravity.position(
                    current.bounds,
                    DesktopSnapSize {
                        width: legal.width(),
                        height: legal.height(),
                    },
                    has(8).then_some(i64::from(words[1] as i32)),
                    has(9).then_some(i64::from(words[2] as i32)),
                    current.extents,
                ) {
                    if bounds.x() < i64::from(i16::MIN)
                        || bounds.x() > i64::from(i16::MAX)
                        || bounds.y() < i64::from(i16::MIN)
                        || bounds.y() > i64::from(i16::MAX)
                    {
                        return Ok(());
                    }
                    let original = self.clients[&id].gravity;
                    self.clients.get_mut(&id).unwrap().gravity =
                        crate::window_geometry::WindowGravity::default();
                    let result = self.configure(
                        id,
                        X11WmConfigure {
                            x: Some(bounds.x() as i16),
                            y: Some(bounds.y() as i16),
                            width: Some(bounds.width() as u16),
                            height: Some(bounds.height() as u16),
                            ..Default::default()
                        },
                    );
                    self.clients.get_mut(&id).unwrap().gravity = original;
                    result?;
                }
            }
        } else if atom == self.atom(b"_NET_WM_MOVERESIZE")?.id() {
            if words[4] > 2 || words[3] > 3 {
                return Ok(());
            }
            if words[2] == MOVERESIZE_CANCEL {
                if self.drag.is_some_and(|d| d.client == id) {
                    self.end_drag(false)?;
                }
            } else if [MOVERESIZE_KEYBOARD_SIZE, MOVERESIZE_KEYBOARD_MOVE].contains(&words[2]) {
                self.begin_keyboard_geometry(id, words[2] == MOVERESIZE_KEYBOARD_SIZE)?;
            } else if words[2] <= MOVERESIZE_MOVE {
                let edges = match words[2] {
                    0 => EDGE_TOP | EDGE_LEFT,
                    1 => EDGE_TOP,
                    2 => EDGE_TOP | EDGE_RIGHT,
                    3 => EDGE_RIGHT,
                    4 => EDGE_BOTTOM | EDGE_RIGHT,
                    5 => EDGE_BOTTOM,
                    6 => EDGE_BOTTOM | EDGE_LEFT,
                    7 => EDGE_LEFT,
                    _ => 0,
                };
                if i16::try_from(words[0] as i32).is_err()
                    || i16::try_from(words[1] as i32).is_err()
                {
                    return Ok(());
                }
                self.begin_drag(id, words[0] as i16, words[1] as i16, edges)?;
                if let Some(drag) = self.drag.as_mut().filter(|d| d.client == id) {
                    drag.release_button = if words[3] == 0 {
                        PRIMARY_BUTTON
                    } else {
                        words[3] as u8
                    };
                }
            }
        }
        Ok(())
    }

    fn begin_drag(&mut self, id: u32, x: i16, y: i16, edges: u8) -> DesktopWmResult<()> {
        self.session.candidates.remove(&id);
        if !self.action_allowed(
            id,
            crate::wm_actions::WmAction::Title(if edges == 0 {
                TitleAction::Move
            } else {
                TitleAction::Resize
            }),
        ) {
            return Ok(());
        }
        self.close_layout_picker()?;
        if self.drag.is_some() {
            self.end_drag(false)?;
        }
        let Some(client) = self.clients.get(&id) else {
            return Ok(());
        };
        if client.dock
            || client.desktop
            || client.fullscreen
            || !client.mapped
            || !self.client_visible(client)
        {
            return Ok(());
        }
        let frame = client.frame;
        let logical_restore = client.snap_restore.or_else(|| {
            (client.horizontal || client.vertical).then_some(DesktopSnapRestoreGeometry {
                client: client.normal,
                scale: client.normal_scale,
                output: self.output_for(client.normal).bounds,
            })
        });
        let anchor = DesktopSnapDragAnchor {
            frame: client.extents.outer(client.bounds),
            press: DesktopSnapPoint {
                x: i64::from(x),
                y: i64::from(y),
            },
            scale: client.scale,
            title_height: client.extents.top,
        };
        let restore = DragRestore {
            bounds: client.bounds,
            normal: client.normal,
            normal_scale: client.normal_scale,
            horizontal: client.horizontal,
            vertical: client.vertical,
            snap: self.snapping.placement(id),
            snap_restore: client.snap_restore,
        };
        let activation_distance = client.scale.snap_edge(SNAP_DRAG_ACTIVATION_LOGICAL)?.max(1);
        let report = self
            .connection
            .acquire_drag_grab(frame, self.root, Vec::new(), None)?;
        let Some(lease) = report.lease else {
            return Ok(());
        };
        let client = &self.clients[&id];
        let bounds = client.bounds;
        self.drag = Some(Drag {
            client: id,
            root_x: x,
            root_y: y,
            bounds,
            edges,
            lease,
            restore,
            activation_distance,
            moved: false,
            automatic_snap: true,
            logical_restore,
            anchor,
            detached: false,
            restored_scale: client.scale,
            pointer: anchor.press,
            keyboard: false,
            key_hold: 0,
            release_button: PRIMARY_BUTTON,
        });
        self.snapping.begin(
            id,
            if edges == 0 {
                DesktopSnapInteractionKind::Move
            } else {
                DesktopSnapInteractionKind::Resize
            },
        );
        if let Err(error) = self.publish_snap_state(id) {
            self.end_drag(false)?;
            return Err(error);
        }
        Ok(())
    }

    fn end_drag(&mut self, commit: bool) -> DesktopWmResult<()> {
        let preview_result = self.clear_snap_preview();
        let candidate = self.snapping.finish(commit);
        if let Some(drag) = self.drag.take() {
            if !commit {
                self.cancel_resize_sync(drag.client);
            }
            self.connection.retire_drag_grab(drag.lease)?;
            if !commit || !drag.moved || (!drag.detached && drag.logical_restore.is_some()) {
                self.snapping.clear(drag.client);
                if let Some(client) = self.clients.get_mut(&drag.client) {
                    client.bounds = drag.restore.bounds;
                    client.normal = drag.restore.normal;
                    client.normal_scale = drag.restore.normal_scale;
                    client.horizontal = drag.restore.horizontal;
                    client.vertical = drag.restore.vertical;
                    client.snap_restore = drag.restore.snap_restore;
                    if let Some(target) = drag.restore.snap {
                        self.snapping.applied(drag.client, target);
                    }
                }
            } else if candidate.is_none() {
                let output = if drag.edges == 0 && drag.logical_restore.is_some() {
                    self.output_at(drag.pointer).cloned()
                } else {
                    None
                }
                .unwrap_or_else(|| self.output_for(self.clients[&drag.client].bounds));
                let bounds = if drag.edges == 0 {
                    if let Some(snapshot) = drag.logical_restore {
                        let restored = self.restored_client(drag.client, snapshot, &output)?;
                        let extents = self.frame_extents(
                            &output,
                            self.clients[&drag.client].decorated,
                            false,
                        );
                        let size = extents.outer(restored);
                        let frame = drag.anchor.place(
                            drag.pointer,
                            DesktopSnapSize {
                                width: size.width(),
                                height: size.height(),
                            },
                            output.scale,
                            extents.top,
                        )?;
                        let previous = self.clients[&drag.client]
                            .extents
                            .outer(self.clients[&drag.client].bounds);
                        let frame =
                            self.magnetize_frame(drag.client, previous, frame, &output, 0)?;
                        extents.inner(clamp_frame(frame, self.area_for(&output)))
                    } else {
                        self.clients[&drag.client].bounds
                    }
                } else {
                    self.clients[&drag.client].bounds
                };
                let client = self.clients.get_mut(&drag.client).unwrap();
                client.bounds = bounds;
                client.normal = bounds;
                client.normal_scale = output.scale;
                client.snap_restore = None;
            }
            self.arrange(drag.client)?;
        }
        preview_result?;
        if let Some((id, frame)) = candidate {
            self.apply_snap(id, frame)?;
        }
        Ok(())
    }

    fn track_drag_snap(&mut self, point: DesktopSnapPoint) -> DesktopWmResult<()> {
        let Some(drag) = self.drag.filter(|drag| drag.edges == 0 && drag.moved) else {
            return Ok(());
        };
        let target = self
            .output_at(point)
            .and_then(|output| DesktopSnapLayout::at_pointer(output.bounds, output.scale, point))
            .and_then(|layout| self.layout_target(drag.client, layout, point).ok());
        // No hit and an impossible fit both withdraw the preceding candidate.
        self.snapping.track_pointer(drag.client, target)?;
        self.publish_snap_state(drag.client)
    }

    fn move_drag(&mut self, point: DesktopSnapPoint) -> DesktopWmResult<()> {
        let Some(drag) = self.drag else {
            return Ok(());
        };
        let dx = point.x - i64::from(drag.root_x);
        let dy = point.y - i64::from(drag.root_y);
        let active = self.drag.as_mut().unwrap();
        active.pointer = point;
        active.moved |= dx.abs().max(dy.abs()) >= drag.activation_distance;
        if !active.moved {
            return Ok(());
        }
        self.last_title_click = None;
        self.pending_title_action = None;
        if drag.edges == 0 {
            if let Some(snapshot) = drag.logical_restore {
                let Some(output) = self.output_at(point).cloned() else {
                    return Ok(());
                };
                if !drag.detached || output.scale != drag.restored_scale {
                    // An impossible restored fit leaves the original placement and history intact.
                    let Ok(restored) = self.restored_client(drag.client, snapshot, &output) else {
                        return Ok(());
                    };
                    let extents =
                        self.frame_extents(&output, self.clients[&drag.client].decorated, false);
                    let outer = extents.outer(restored);
                    let frame = drag.anchor.place(
                        point,
                        DesktopSnapSize {
                            width: outer.width(),
                            height: outer.height(),
                        },
                        output.scale,
                        extents.top,
                    )?;
                    let bounds = extents.inner(frame);
                    self.snapping.clear(drag.client);
                    let client = self.clients.get_mut(&drag.client).unwrap();
                    client.horizontal = false;
                    client.vertical = false;
                    client.snap_restore = Some(snapshot);
                    client.bounds = bounds;
                    client.normal = bounds;
                    client.normal_scale = output.scale;
                    let active = self.drag.as_mut().unwrap();
                    active.detached = true;
                    active.restored_scale = output.scale;
                    active.root_x = i16::try_from(point.x)?;
                    active.root_y = i16::try_from(point.y)?;
                    active.bounds = bounds;
                    return self.arrange(drag.client);
                }
            }
        }
        if !drag.detached {
            self.snapping.clear(drag.client);
            let client = self.clients.get_mut(&drag.client).unwrap();
            client.horizontal = false;
            client.vertical = false;
            if drag.edges != 0 {
                client.snap_restore = None;
            }
            self.drag.as_mut().unwrap().detached = true;
        }
        let (mut x, mut y, mut right, mut bottom) = (
            drag.bounds.x(),
            drag.bounds.y(),
            drag.bounds.right(),
            drag.bounds.bottom(),
        );
        if drag.edges == 0 {
            x += dx;
            right += dx;
            y += dy;
            bottom += dy;
        } else {
            if drag.edges & EDGE_LEFT != 0 {
                x = (x + dx).min(right - 1);
            }
            if drag.edges & EDGE_RIGHT != 0 {
                right = (right + dx).max(x + 1);
            }
            if drag.edges & EDGE_TOP != 0 {
                y = (y + dy).min(bottom - 1);
            }
            if drag.edges & EDGE_BOTTOM != 0 {
                bottom = (bottom + dy).max(y + 1);
            }
        }
        let current = &self.clients[&drag.client];
        let extents = current.extents;
        let previous = extents.outer(current.bounds);
        let requested = extents.outer(rect(x, y, (right - x) as u32, (bottom - y) as u32));
        let output = self
            .output_at(point)
            .cloned()
            .unwrap_or_else(|| self.output_for(requested));
        let magnetic =
            self.magnetize_frame(drag.client, previous, requested, &output, drag.edges)?;
        let Some(constrained) =
            self.legal_client_geometry(drag.client, extents.inner(magnetic), drag.edges)
        else {
            return Ok(());
        };
        if let Some(client) = self.clients.get_mut(&drag.client) {
            client.bounds = constrained;
            client.normal = constrained;
            client.normal_scale = client.scale;
        }
        self.arrange(drag.client)
    }

    fn magnetize_frame(
        &mut self,
        id: u32,
        previous: PixelRect,
        requested: PixelRect,
        output: &DesktopWmOutput,
        edges: u8,
    ) -> DesktopWmResult<PixelRect> {
        let current = &self.clients[&id];
        let moving_layer = self.effective_layer(current.window.id());
        let peers = self
            .clients
            .iter()
            .filter(|(other, c)| {
                **other != id
                    && c.mapped
                    && self.client_visible(c)
                    && (c.dock || self.effective_layer(c.window.id()) == moving_layer)
                    && !c.desktop
                    && (!c.dock
                        || self
                            .reservations
                            .iter()
                            .any(|(reserved, _)| reserved == *other))
            })
            .map(|(other, c)| {
                (
                    c.window,
                    c.frame,
                    c.dock
                        && self
                            .reservations
                            .iter()
                            .any(|(reserved, _)| reserved == other),
                )
            })
            .collect::<Vec<_>>();
        let mut obstacles = Vec::new();
        for (window, frame, dock) in peers {
            if self.connection.query_window_attributes(window).is_err() {
                continue;
            }
            let peer = self.connection.peer_window(frame.id())?;
            if let Ok(g) = self.connection.query_window_geometry(peer) {
                obstacles.push(crate::window_magnetism::MagneticObstacle {
                    frame: rect(
                        i64::from(g.geometry.x),
                        i64::from(g.geometry.y),
                        u32::from(g.geometry.width),
                        u32::from(g.geometry.height),
                    ),
                    reserved_border: dock,
                });
            }
        }
        let interaction = if edges == 0 {
            crate::window_magnetism::MagneticInteraction::Move
        } else {
            crate::window_magnetism::MagneticInteraction::Resize(
                crate::window_magnetism::MagneticResizeEdges {
                    left: edges & EDGE_LEFT != 0,
                    right: edges & EDGE_RIGHT != 0,
                    top: edges & EDGE_TOP != 0,
                    bottom: edges & EDGE_BOTTOM != 0,
                },
            )
        };
        Ok(self.magnetic_preferences.apply(
            previous,
            requested,
            output.bounds,
            &obstacles,
            output.scale,
            interaction,
        )?)
    }

    fn selection_request(&mut self, request: X11SelectionRequestEvent) -> DesktopWmResult<()> {
        if request.owner_window != self.check.id()
            || self.selection.is_none_or(|s| s.id() != request.selection)
        {
            return Ok(());
        }
        let version = self.atom(b"VERSION")?;
        let targets = self.atom(b"TARGETS")?;
        let timestamp = self.atom(b"TIMESTAMP")?;
        let accepted =
            request.time_ms == 0 || timestamp_at_least(request.time_ms, self.ownership_timestamp);
        let data = if !accepted {
            None
        } else if request.target == version.id() {
            Some((b"INTEGER".as_slice(), vec![2, 0]))
        } else if request.target == targets.id() {
            Some((
                b"ATOM".as_slice(),
                vec![version.id(), targets.id(), timestamp.id()],
            ))
        } else if request.target == timestamp.id() {
            Some((b"INTEGER".as_slice(), vec![self.ownership_timestamp]))
        } else {
            None
        };
        let window = self.connection.peer_window(request.requestor_window)?;
        let mut property = None;
        if let Some((kind, words)) = data {
            let atom = self
                .connection
                .observed_atom(request.property.unwrap_or(request.target))?;
            let kind = self.atom(kind)?;
            self.connection.change_peer_property(
                window,
                atom,
                kind,
                &X11PropertyData::from_words(words)?,
            )?;
            property = Some(atom.id());
        }
        self.connection.send_selection_notify(
            window,
            X11SelectionNotifyEvent {
                time_ms: request.time_ms,
                requestor_window: request.requestor_window,
                selection: request.selection,
                target: request.target,
                property,
            },
        )?;
        Ok(())
    }

    fn server_time(&mut self) -> DesktopWmResult<u32> {
        let property = self.atom(SERVER_TIME_PROPERTY)?;
        let cardinal = self.atom(b"CARDINAL")?;
        let window = self.connection.peer_window(self.check.id())?;
        self.connection.change_peer_property(
            window,
            property,
            cardinal,
            &X11PropertyData::from_words(vec![self.server_timestamp.wrapping_add(1)])?,
        )?;
        self.connection.synchronize()?;
        let deadline = Instant::now() + IO_TIMEOUT;
        while Instant::now() < deadline {
            let Some(message) = self.connection.poll_message(POLL_INTERVAL)? else {
                continue;
            };
            if let X11ServerMessage::Event(X11Event {
                synthetic: false,
                kind:
                    X11EventKind::PropertyChanged {
                        window,
                        atom,
                        time_ms,
                        ..
                    },
                ..
            }) = &message
            {
                if *window == self.check.id() && *atom == property.id() && *time_ms != 0 {
                    self.server_timestamp = *time_ms;
                    return Ok(*time_ms);
                }
            }
            if self.pending_events.len() >= MAX_EVENT_BATCH * 4 {
                return Err("WM server time event bound".into());
            }
            self.pending_events.push_back(message);
        }
        Err("WM server timestamp unavailable".into())
    }

    fn refresh_preferences(&mut self) -> bool {
        if self.preference_channel.is_none()
            && self.preference_retry.elapsed() >= THEME_REFRESH
            && std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
        {
            self.preference_retry = Instant::now();
            match XfconfChannel::connect_session("xfwm4") {
                Ok(c) => self.preference_channel = Some(c),
                Err(e) => eprintln!("Hexface WM preferences unavailable: {e}"),
            }
        }
        let mut changed = false;
        if let Some(channel) = &mut self.preference_channel {
            if let Err(e) = channel.refresh() {
                eprintln!("Hexface WM preference reconnect: {e}");
                self.preference_channel = None;
                self.preference_retry = Instant::now();
            } else {
                let values = channel.cached_properties();
                match WmPreferences::from_values(values) {
                    Ok(p) if p != self.preferences => {
                        self.preferences = p;
                        self.pending_focus = None;
                        self.pending_raise = None;
                        self.pressed_button = None;
                        self.hover_button = None;
                        self.pending_title_action = None;
                        changed = true;
                    }
                    Ok(_) => (),
                    Err(e) => eprintln!("Hexface WM preferences retained: {e}"),
                }
                match crate::wm_protocols::ProtocolPreferences::from_values(values) {
                    Ok(settings) => self.protocols.apply_settings(settings),
                    Err(error) => eprintln!("Hexface protocol preferences retained: {error}"),
                }
                match crate::window_cycle::CyclePreferences::from_values(values) {
                    Ok(p) if p != self.cycle_preferences => {
                        self.cycle_preferences = p;
                        changed = true;
                    }
                    Ok(_) => (),
                    Err(e) => eprintln!("Hexface cycle preferences retained: {e}"),
                }
                match crate::window_magnetism::MagneticPreferences::from_values(values) {
                    Ok(p) => self.magnetic_preferences = p,
                    Err(e) => eprintln!("Hexface WM magnetic preferences retained: {e}"),
                }
            }
        }
        if changed || self.theme_refresh.elapsed() >= THEME_REFRESH {
            self.theme_refresh = Instant::now();
            match DecorationTheme::load(&self.preferences.theme, &DecorationTheme::roots()) {
                Ok(theme) => {
                    if theme.revision != self.decoration_theme.revision
                        || theme.path != self.decoration_theme.path
                    {
                        self.decoration_theme = theme;
                        changed = true;
                    }
                }
                Err(e) => eprintln!("Hexface WM theme retained: {e}"),
            }
        }
        changed
    }

    fn supported_states(&mut self) -> DesktopWmResult<BTreeSet<u32>> {
        let mut states = BTreeSet::new();
        for name in [
            b"_NET_WM_STATE_MAXIMIZED_HORZ".as_slice(),
            b"_NET_WM_STATE_MAXIMIZED_VERT",
            b"_NET_WM_STATE_FULLSCREEN",
            b"_NET_WM_STATE_HIDDEN",
            b"_NET_WM_STATE_SHADED",
            b"_NET_WM_STATE_FOCUSED",
            b"_NET_WM_STATE_SKIP_TASKBAR",
            b"_NET_WM_STATE_SKIP_PAGER",
            b"_NET_WM_STATE_ABOVE",
            b"_NET_WM_STATE_BELOW",
            b"_NET_WM_STATE_STICKY",
            b"_NET_WM_STATE_MODAL",
            b"_NET_WM_STATE_DEMANDS_ATTENTION",
        ] {
            states.insert(self.atom(name)?.id());
        }
        Ok(states)
    }

    fn publish_allowed_actions(&mut self, client: &Client) -> DesktopWmResult<()> {
        use crate::wm_actions::{WindowActionContext, WmAction as A};
        use TitleAction as T;
        let context = WindowActionContext {
            regular: !client.dock && !client.desktop,
            decorated: client.decorated,
            fullscreen: client.fullscreen,
            fixed: client.hints.min.is_some() && client.hints.min == client.hints.max,
            transient: !self.groups.parents(client.window.id()).is_empty(),
            maximized: client.horizontal && client.vertical,
            horizontal: client.horizontal,
            vertical: client.vertical,
            functions: client.functions,
        };
        let mut ids = Vec::new();
        for (name, action) in [
            (b"_NET_WM_ACTION_MOVE".as_slice(), A::Title(T::Move)),
            (b"_NET_WM_ACTION_RESIZE", A::Title(T::Resize)),
            (b"_NET_WM_ACTION_MINIMIZE", A::Title(T::Minimize)),
            (b"_NET_WM_ACTION_CLOSE", A::Title(T::Close)),
            (
                b"_NET_WM_ACTION_MAXIMIZE_HORZ",
                A::Title(T::MaximizeHorizontal),
            ),
            (
                b"_NET_WM_ACTION_MAXIMIZE_VERT",
                A::Title(T::MaximizeVertical),
            ),
            (b"_NET_WM_ACTION_SHADE", A::Title(T::Shade)),
            (b"_NET_WM_ACTION_STICK", A::Title(T::Stick)),
            (b"_NET_WM_ACTION_FULLSCREEN", A::Fullscreen),
            (b"_NET_WM_ACTION_ABOVE", A::Above),
            (b"_NET_WM_ACTION_BELOW", A::Below),
            (
                b"_NET_WM_ACTION_CHANGE_DESKTOP",
                A::Desktop(self.workspace, true),
            ),
        ] {
            if context.allows(action) {
                ids.push(self.atom(name)?.id());
            }
        }
        self.set_words(client.window, b"_NET_WM_ALLOWED_ACTIONS", b"ATOM", &ids)
    }

    fn frame_client(&self, window: u32) -> Option<u32> {
        self.clients
            .iter()
            .find(|(id, c)| **id == window || c.frame.id() == window)
            .map(|(id, _)| *id)
    }

    fn user_time(&mut self, id: u32) -> DesktopWmResult<u32> {
        let window = self.connection.peer_window(id)?;
        let owner = self.words(window, b"_NET_WM_USER_TIME_WINDOW", b"WINDOW")?;
        let target = if owner.len() == 1 {
            self.connection.peer_window(owner[0])?
        } else {
            window
        };
        let values = match self.words(target, b"_NET_WM_USER_TIME", b"CARDINAL") {
            Ok(v) => v,
            Err(e) => {
                eprintln!("Hexface WM user time: {e}");
                return Ok(0);
            }
        };
        Ok(if values.len() == 1 { values[0] } else { 0 })
    }

    fn read_relationship(
        &mut self,
        id: u32,
    ) -> DesktopWmResult<crate::window_groups::WindowRelationship> {
        let Some(client) = self.clients.get(&id) else {
            return Ok(Default::default());
        };
        if client.dock || client.desktop {
            return Ok(Default::default());
        }
        let window = client.window;
        let modal = self.atom(b"_NET_WM_STATE_MODAL")?.id();
        let transient = self.words(window, b"WM_TRANSIENT_FOR", b"WINDOW")?;
        let hints = self.words(window, b"WM_HINTS", b"WM_HINTS")?;
        let leader = self.words(window, b"WM_CLIENT_LEADER", b"WINDOW")?;
        let group = if hints.len() >= 9 && hints[0] & WINDOW_GROUP_HINT != 0 {
            Some(hints[8])
        } else if leader.len() == 1 {
            Some(leader[0])
        } else {
            None
        };
        let valid = |this: &mut Self, target: u32| -> bool {
            target != 0
                && target != this.root.id()
                && this
                    .connection
                    .peer_window(target)
                    .ok()
                    .is_some_and(|p| this.connection.query_window_attributes(p).is_ok())
        };
        let transient_for = if transient.len() == 1 && transient[0] == self.root.id() {
            Some(self.root.id())
        } else if transient.len() == 1 && transient[0] != id && valid(self, transient[0]) {
            Some(transient[0])
        } else {
            None
        };
        let group = group.filter(|g| valid(self, *g));
        let accepts = hints.len() < 2 || hints[0] & INPUT_HINT == 0 || hints[1] != 0;
        let focusable = if accepts {
            true
        } else {
            let take = self.atom(b"WM_TAKE_FOCUS")?.id();
            self.words(window, b"WM_PROTOCOLS", b"ATOM")?
                .contains(&take)
        };
        self.clients.get_mut(&id).unwrap().accepts_focus = focusable;
        Ok(crate::window_groups::WindowRelationship {
            transient_for,
            group,
            modal: self.clients[&id].states.contains(&modal),
        })
    }

    fn rebuild_relationships(&mut self, reposition: bool) -> DesktopWmResult<()> {
        let mut inventory = BTreeMap::new();
        for (&id, c) in &self.clients {
            let mut r = c.relationship;
            if r.transient_for
                .is_some_and(|p| self.clients.get(&p).is_some_and(|p| p.dock || p.desktop))
            {
                r.transient_for = None;
            }
            if r.group
                .is_some_and(|p| self.clients.get(&p).is_some_and(|p| p.dock || p.desktop))
            {
                r.group = None;
            }
            inventory.insert(id, r);
        }
        let next = crate::window_groups::WindowGroups::resolve(self.root.id(), inventory)?;
        let ids = self.mapping_order.clone();
        let mut placements = Vec::new();
        for id in &ids {
            if let Some(&parent) = next
                .parents(*id)
                .iter()
                .find(|p| self.active == Some(**p))
                .or_else(|| next.parents(*id).first())
            {
                if let (Some(child), Some(owner)) =
                    (self.clients.get(id), self.clients.get(&parent))
                {
                    let recenter = reposition
                        && next.parents(*id) != self.groups.parents(*id)
                        && !child.user_position;
                    placements.push((
                        *id,
                        owner.workspace,
                        if recenter { Some(owner.bounds) } else { None },
                    ));
                }
            }
        }
        self.groups = next;
        // Parent-first order propagates workspace intent through nested dialogs.
        let order = self.groups.stack(&ids, &BTreeMap::new());
        for id in order {
            if let Some((_, _, center)) = placements.iter().find(|(child, _, _)| *child == id) {
                let parent = self
                    .groups
                    .parents(id)
                    .iter()
                    .find(|p| self.active == Some(**p))
                    .or_else(|| self.groups.parents(id).first())
                    .copied();
                if let Some(parent) = parent {
                    let workspace = self.clients[&parent].workspace;
                    let parent_bounds = self.clients[&parent].bounds;
                    if let Some(child) = self.clients.get_mut(&id) {
                        child.workspace = workspace;
                        if center.is_some() {
                            let bounds = parent_bounds;
                            child.bounds = rect(
                                bounds.x()
                                    + (i64::from(bounds.width()) - i64::from(child.bounds.width()))
                                        / 2,
                                bounds.y()
                                    + (i64::from(bounds.height())
                                        - i64::from(child.bounds.height()))
                                        / 2,
                                child.bounds.width(),
                                child.bounds.height(),
                            );
                            child.normal = child.bounds;
                        }
                    }
                }
            }
        }
        let ids = self.clients.keys().copied().collect::<Vec<_>>();
        for id in ids {
            self.arrange(id)?;
        }
        self.publish_clients()
    }

    fn retire_relationship_target(&mut self, id: u32) -> DesktopWmResult<()> {
        let mut changed = false;
        for client in self.clients.values_mut() {
            if client.relationship.transient_for == Some(id) {
                client.relationship.transient_for = None;
                changed = true;
            }
            if client.relationship.group == Some(id) {
                client.relationship.group = None;
                changed = true;
            }
        }
        if changed && !self.clients.contains_key(&id) {
            self.rebuild_relationships(false)?;
        }
        Ok(())
    }

    fn modal_target(&mut self, id: u32) -> DesktopWmResult<u32> {
        let mut current = id;
        let mut seen = BTreeSet::new();
        while seen.insert(current) {
            let next = self.order.iter().rev().copied().find(|other| {
                !seen.contains(other)
                    && self.groups.modal_for(*other, current)
                    && self.clients.get(other).is_some_and(|c| {
                        c.accepts_focus
                            && !c.minimized
                            && (c.workspace == ALL_WORKSPACES
                                || self
                                    .clients
                                    .get(&current)
                                    .is_some_and(|p| p.workspace == c.workspace))
                    })
            });
            match next {
                Some(next) => current = next,
                None => break,
            }
        }
        Ok(current)
    }

    fn demand_attention(&mut self, id: u32) -> DesktopWmResult<()> {
        let atom = self.atom(b"_NET_WM_STATE_DEMANDS_ATTENTION")?.id();
        if let Some(c) = self.clients.get_mut(&id) {
            c.states.insert(atom);
            c.attention_requested = true;
        }
        self.arrange(id)
    }

    fn raise_client(&mut self, id: u32) {
        let family = self.groups.family(id);
        let mut raised = self
            .order
            .iter()
            .filter(|other| family.contains(other))
            .copied()
            .collect::<Vec<_>>();
        self.order.retain(|other| !family.contains(other));
        raised.retain(|other| *other != id);
        raised.push(id);
        self.order.extend(raised);
    }

    fn lower_client(&mut self, id: u32) {
        let family = self.groups.family(id);
        let mut lowered = self
            .order
            .iter()
            .filter(|id| family.contains(id))
            .copied()
            .collect::<Vec<_>>();
        self.order.retain(|id| !family.contains(id));
        lowered.append(&mut self.order);
        self.order = lowered;
    }

    fn protocol_restack(&mut self, id: u32, words: [u32; 5]) -> DesktopWmResult<()> {
        if ![1, 2].contains(&words[0])
            || words[2] > 4
            || (words[1] != 0 && (!self.clients.contains_key(&words[1]) || words[1] == id))
        {
            return Ok(());
        }
        let original = self.order.clone();
        let frame = self.clients[&id].frame;
        let sibling = if words[1] == 0 {
            None
        } else {
            Some(
                self.connection
                    .peer_window(self.clients[&words[1]].frame.id())?,
            )
        };
        let mode = match words[2] {
            0 => X11StackMode::Above,
            1 => X11StackMode::Below,
            2 => X11StackMode::TopIf,
            3 => X11StackMode::BottomIf,
            _ => X11StackMode::Opposite,
        };
        self.connection.stack_window(frame, sibling, mode)?;
        let tree = self.connection.query_window_tree(self.root)?;
        self.order = tree
            .children
            .iter()
            .filter_map(|window| {
                self.clients
                    .iter()
                    .find(|(_, c)| c.frame.id() == window.id())
                    .map(|(id, _)| *id)
            })
            .collect();
        let family = self.groups.family(id);
        let position = self
            .order
            .iter()
            .position(|p| *p == id)
            .unwrap_or(self.order.len());
        let insert = self.order[..position]
            .iter()
            .filter(|id| !family.contains(id))
            .count();
        let members = original
            .into_iter()
            .filter(|id| family.contains(id))
            .collect::<Vec<_>>();
        self.order.retain(|id| !family.contains(id));
        self.order.splice(
            insert.min(self.order.len())..insert.min(self.order.len()),
            members,
        );
        self.published
            .remove(b"_NET_CLIENT_LIST_STACKING".as_slice());
        self.restack()
    }

    fn poll_focus_policy(&mut self) -> DesktopWmResult<()> {
        if self.focus_clicks.is_none() && self.click_retry.elapsed() >= THEME_REFRESH {
            self.click_retry = Instant::now();
            if let Some(name) = &self.display_name {
                let result = (|| -> std::io::Result<focus_clicks::FocusClicks> {
                    let mut clicks = focus_clicks::FocusClicks::connect(name)?;
                    for id in self.clients.keys().copied() {
                        clicks.add(id)?;
                    }
                    Ok(clicks)
                })();
                match result {
                    Ok(clicks) => self.focus_clicks = Some(clicks),
                    Err(e) => eprintln!("Hexface client click reconnect: {e}"),
                }
            }
        }
        let presses = if let Some(clicks) = &mut self.focus_clicks {
            match clicks.poll() {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("Hexface WM click observation retired: {e}");
                    self.focus_clicks = None;
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        for press in presses {
            let (id, time, button) = (press.window, press.time, press.button);
            let modified = if self.clients.contains_key(&id)
                && [PRIMARY_BUTTON, RESIZE_BUTTON].contains(&button)
            {
                self.geometry_modifier()?.is_some_and(|(modifier, locks)| {
                    press.state & CORE_MODIFIER_MASK & !locks == modifier
                })
            } else {
                false
            };
            if modified {
                if let Some(clicks) = &mut self.focus_clicks {
                    clicks.handoff(time)?;
                }
                self.modified_geometry(id, button, press.state, press.x, press.y)?;
                continue;
            }
            if timestamp_at_least(time, self.last_user_time) {
                self.last_user_time = time;
            }
            self.pending_focus = None;
            self.pending_raise = None;
            self.close_window_menu()?;
            let result = if self.clients.contains_key(&id) {
                self.activate_with_raise(
                    id,
                    time,
                    self.preferences.raise_on_click
                        && (button == PRIMARY_BUTTON || self.preferences.raise_with_any_button),
                )
            } else {
                Ok(())
            };
            if let Some(clicks) = &mut self.focus_clicks {
                clicks.replay(time)?;
            }
            result?;
        }
        if let Some((id, time, deadline)) = self.pending_focus {
            if Instant::now() >= deadline {
                self.pending_focus = None;
                if self.clients.get(&id).is_some_and(|c| c.mapped) {
                    self.activate_with_raise(id, time, false)?;
                    if self.preferences.raise_on_focus {
                        self.pending_raise =
                            Some((id, Instant::now() + self.preferences.raise_delay));
                    }
                }
            }
        }
        if let Some((id, deadline)) = self.pending_raise {
            if Instant::now() >= deadline {
                self.pending_raise = None;
                if self.active == Some(id) {
                    self.raise_client(id);
                    self.restack()?;
                }
            }
        }
        Ok(())
    }

    fn button_action(kind: u8) -> TitleAction {
        match kind {
            b'O' => TitleAction::Menu,
            b'T' => TitleAction::Stick,
            b'S' => TitleAction::Shade,
            b'H' => TitleAction::Minimize,
            b'M' => TitleAction::Maximize,
            b'C' => TitleAction::Close,
            _ => TitleAction::None,
        }
    }

    fn frame_button_at(&self, id: u32, point: DesktopSnapPoint) -> Option<u8> {
        let c = self.clients.get(&id)?;
        let frame = c.extents.outer(c.bounds);
        let y = point.y - frame.y();
        let x = point.x - frame.x();
        if y < i64::from(c.extents.left) || y >= i64::from(c.extents.top) {
            return None;
        }
        self.preferences
            .buttons(frame.width(), c.scale)
            .into_iter()
            .find(|(_, start, width)| x >= *start && x < *start + *width)
            .map(|(b, _, _)| b)
    }

    fn title_action(&mut self, id: u32, action: TitleAction, time: u32) -> DesktopWmResult<()> {
        if !self.action_allowed(id, crate::wm_actions::WmAction::Title(action)) {
            return Ok(());
        }
        match action {
            TitleAction::Move => self.begin_keyboard_geometry(id, false),
            TitleAction::Resize => self.begin_keyboard_geometry(id, true),
            TitleAction::None => Ok(()),
            TitleAction::Maximize => self.request_snap(id, DesktopSnapRequest::ToggleMaximize),
            TitleAction::Minimize => {
                self.clients.get_mut(&id).unwrap().minimized = true;
                self.arrange(id)
            }
            TitleAction::Close => self.close(id, time),
            TitleAction::Lower => {
                self.lower_client(id);
                self.restack()
            }
            TitleAction::Menu => self.open_window_menu(id),
            other => {
                let name = match other {
                    TitleAction::MaximizeHorizontal => b"_NET_WM_STATE_MAXIMIZED_HORZ".as_slice(),
                    TitleAction::MaximizeVertical => b"_NET_WM_STATE_MAXIMIZED_VERT",
                    TitleAction::Shade => b"_NET_WM_STATE_SHADED",
                    TitleAction::Stick => b"_NET_WM_STATE_STICKY",
                    _ => unreachable!(),
                };
                let atom = self.atom(name)?.id();
                self.change_state(id, 2, &[atom])
            }
        }
    }

    fn legal_client_geometry(&self, id: u32, requested: PixelRect, edges: u8) -> Option<PixelRect> {
        let client = self.clients.get(&id)?;
        let limit = DesktopSnapSize {
            width: u32::from(u16::MAX).saturating_sub(client.extents.left + client.extents.right),
            height: u32::from(u16::MAX).saturating_sub(client.extents.top + client.extents.bottom),
        };
        let size = crate::window_geometry::legal_size(
            client.hints.snap_constraints(),
            DesktopSnapSize {
                width: requested.width(),
                height: requested.height(),
            },
            limit,
        )?;
        let x = if edges & EDGE_LEFT != 0 {
            requested.right() - i64::from(size.width)
        } else {
            requested.x()
        };
        let y = if edges & EDGE_TOP != 0 {
            requested.bottom() - i64::from(size.height)
        } else {
            requested.y()
        };
        PixelRect::new(x, y, size.width, size.height).ok()
    }

    fn begin_keyboard_geometry(&mut self, id: u32, resize: bool) -> DesktopWmResult<()> {
        let Some(client) = self.clients.get(&id) else {
            return Ok(());
        };
        let frame = client.extents.outer(client.bounds);
        let x = frame.x() + i64::from(frame.width() / 2);
        let y = frame.y() + i64::from(client.extents.top / 2);
        self.begin_drag(
            id,
            i16::try_from(x)?,
            i16::try_from(y)?,
            if resize { EDGE_RIGHT | EDGE_BOTTOM } else { 0 },
        )?;
        if let Some(drag) = self.drag.as_mut().filter(|d| d.client == id) {
            drag.keyboard = true;
            drag.automatic_snap = false;
            drag.activation_distance = 1;
        }
        Ok(())
    }

    fn geometry_key(&mut self, input: X11InputEvent) -> DesktopWmResult<bool> {
        let Some(drag) = self.drag else {
            return Ok(false);
        };
        if input.kind != X11InputKind::KeyPress {
            return Ok(false);
        }
        let symbols = self
            .connection
            .keyboard_mapping()?
            .row(input.detail)?
            .to_vec();
        if symbols.contains(&KEYSYM_ESCAPE)
            || self.control_matches(input, crate::wm_actions::WmAction::Cancel, drag.key_hold)
        {
            self.pending_title_action = None;
            self.end_drag(false)?;
            return Ok(true);
        }
        if symbols
            .iter()
            .any(|s| [KEYSYM_RETURN, KEYSYM_SPACE].contains(s))
        {
            self.pending_title_action = None;
            self.end_drag(true)?;
            return Ok(true);
        }
        let direction = if symbols.contains(&KEYSYM_LEFT)
            || self.control_matches(
                input,
                crate::wm_actions::WmAction::Navigate(crate::workspaces::WorkspaceDirection::Left),
                drag.key_hold,
            ) {
            (-1, 0)
        } else if symbols.contains(&KEYSYM_RIGHT)
            || self.control_matches(
                input,
                crate::wm_actions::WmAction::Navigate(crate::workspaces::WorkspaceDirection::Right),
                drag.key_hold,
            )
        {
            (1, 0)
        } else if symbols.contains(&KEYSYM_UP)
            || self.control_matches(
                input,
                crate::wm_actions::WmAction::Navigate(crate::workspaces::WorkspaceDirection::Up),
                drag.key_hold,
            )
        {
            (0, -1)
        } else if symbols.contains(&KEYSYM_DOWN)
            || self.control_matches(
                input,
                crate::wm_actions::WmAction::Navigate(crate::workspaces::WorkspaceDirection::Down),
                drag.key_hold,
            )
        {
            (0, 1)
        } else {
            return Ok(true);
        };
        let c = &self.clients[&drag.client];
        let fine = input.state & SHIFT_MASK != 0;
        let fast = input.state & CONTROL_MASK != 0;
        let logical = if fine {
            1
        } else if fast {
            KEY_FAST_STEP
        } else {
            KEY_MOVE_STEP.max(i64::from(self.magnetic_preferences.snap_width) + 1)
        };
        let mut step = c.scale.snap_edge(logical)?.max(1);
        if drag.edges != 0 {
            let increment = if direction.0 != 0 {
                c.hints.increment.0
            } else {
                c.hints.increment.1
            };
            step =
                ((step + i64::from(increment) - 1) / i64::from(increment)) * i64::from(increment);
        }
        let point = DesktopSnapPoint {
            x: (drag.pointer.x + direction.0 * step)
                .clamp(i64::from(i16::MIN), i64::from(i16::MAX)),
            y: (drag.pointer.y + direction.1 * step)
                .clamp(i64::from(i16::MIN), i64::from(i16::MAX)),
        };
        self.move_drag(point)?;
        Ok(true)
    }

    fn modified_geometry(
        &mut self,
        id: u32,
        button: u8,
        state: u16,
        x: i16,
        y: i16,
    ) -> DesktopWmResult<bool> {
        if ![PRIMARY_BUTTON, RESIZE_BUTTON].contains(&button) {
            return Ok(false);
        }
        let Some((modifier, locks)) = self.geometry_modifier()? else {
            return Ok(false);
        };
        if state & CORE_MODIFIER_MASK & !locks != modifier {
            return Ok(false);
        }
        self.activate_with_raise(id, 0, true)?;
        let c = &self.clients[&id];
        let frame = c.extents.outer(c.bounds);
        let edges = if button == PRIMARY_BUTTON {
            0
        } else {
            (if i64::from(x) < frame.x() + i64::from(frame.width() / 2) {
                EDGE_LEFT
            } else {
                EDGE_RIGHT
            }) | (if i64::from(y) < frame.y() + i64::from(frame.height() / 2) {
                EDGE_TOP
            } else {
                EDGE_BOTTOM
            })
        };
        self.begin_drag(id, x, y, edges)?;
        if let Some(drag) = self.drag.as_mut().filter(|d| d.client == id) {
            drag.release_button = button;
            drag.key_hold = modifier;
        }
        Ok(true)
    }

    fn input(&mut self, input: X11InputEvent) -> DesktopWmResult<()> {
        if self.hung_input(input)? {
            return Ok(());
        }
        if self.overview.is_some() {
            if let Err(error) = self.overview_input(input) {
                self.dismiss_overview();
                return Err(error);
            }
            return Ok(());
        }
        if self.cycle_input(input)? {
            return Ok(());
        }
        if matches!(
            input.kind,
            X11InputKind::ButtonPress | X11InputKind::KeyPress
        ) && timestamp_at_least(input.time_ms, self.last_user_time)
        {
            self.last_user_time = input.time_ms;
        }
        if self.window_menu_input(input)? {
            return Ok(());
        }
        match self.picker_input(input) {
            Ok(true) => return Ok(()),
            Err(error) => {
                self.close_layout_picker()?;
                return Err(error);
            }
            Ok(false) => (),
        }
        if self.drag.is_none() && input.kind == X11InputKind::ButtonPress {
            if let Some(id) = self.frame_client(input.window) {
                if self.modified_geometry(
                    id,
                    input.detail,
                    input.state,
                    input.root_x,
                    input.root_y,
                )? {
                    return Ok(());
                }
            }
        }
        if self.drag.is_none() && self.picker_secondary_press(input)? {
            return Ok(());
        }
        if self.drag.is_none() && self.keyboard_snap(input)? {
            return Ok(());
        }
        if self.drag.is_some() {
            if !input.same_screen || input.root != self.root.id() {
                return self.end_drag(false);
            }
            if self.geometry_key(input)? {
                return Ok(());
            }
            if self.drag.is_some_and(|d| d.keyboard) {
                if input.kind == X11InputKind::ButtonRelease {
                    return self.end_drag(true);
                }
                if input.kind == X11InputKind::Motion {
                    return Ok(());
                }
            }
        }

        let point = DesktopSnapPoint {
            x: i64::from(input.root_x),
            y: i64::from(input.root_y),
        };
        if input.kind == X11InputKind::ButtonRelease
            && input.detail == self.drag.map_or(PRIMARY_BUTTON, |d| d.release_button)
        {
            if self.drag.is_some() {
                self.move_drag(point)?;
                if self.drag.is_some_and(|drag| drag.automatic_snap) {
                    self.track_drag_snap(point)?;
                }
            }
            if let Some((id, kind)) = self.pressed_button.take() {
                self.arrange(id)?;
                if self.frame_button_at(id, point) == Some(kind) {
                    self.title_action(id, Self::button_action(kind), input.time_ms)?;
                }
                return Ok(());
            }
            let action = self.pending_title_action.take();
            self.end_drag(true)?;
            if let Some((id, action)) = action {
                self.title_action(id, action, input.time_ms)?;
            }
            return Ok(());
        }
        if input.kind == X11InputKind::Motion {
            if self.drag.is_none() {
                self.hover_layout_picker(point);
                let hovered = self
                    .frame_client(input.window)
                    .and_then(|id| self.frame_button_at(id, point).map(|b| (id, b)));
                if hovered != self.hover_button {
                    let old = self.hover_button;
                    self.hover_button = hovered;
                    for id in old.into_iter().chain(hovered).map(|(id, _)| id) {
                        if self.clients.contains_key(&id) {
                            self.arrange(id)?;
                        }
                    }
                }
            }
            self.move_drag(point)?;
            if let Some(drag) = self
                .drag
                .as_mut()
                .filter(|drag| drag.moved && drag.edges == 0)
            {
                drag.automatic_snap = true;
                self.track_drag_snap(point)?;
            }
            return Ok(());
        }
        if input.kind != X11InputKind::ButtonPress {
            return Ok(());
        }
        let Some(id) = self.frame_client(input.window) else {
            return Ok(());
        };
        self.activate_with_raise(
            id,
            input.time_ms,
            self.preferences.raise_on_click
                && (input.detail == PRIMARY_BUTTON || self.preferences.raise_with_any_button),
        )?;
        let client = &self.clients[&id];
        let extents = client.extents;
        let bounds = extents.outer(client.bounds);
        let x = i64::from(input.x);
        let y = i64::from(input.y);
        let border = i64::from(extents.left);
        if input.detail == MIDDLE_BUTTON && y >= border && y < i64::from(extents.top) {
            return self.title_action(id, self.preferences.middle_click, input.time_ms);
        }
        if input.detail != PRIMARY_BUTTON {
            return Ok(());
        }
        let button = self
            .preferences
            .buttons(bounds.width(), client.scale)
            .into_iter()
            .find(|(_, start, width)| x >= *start && x < *start + *width)
            .map(|(b, _, _)| b);
        if y >= border && y < i64::from(extents.top) && button.is_some() {
            self.last_title_click = None;
            self.pressed_button = Some((id, button.unwrap()));
            self.arrange(id)?;
        } else {
            if y >= border && y < i64::from(extents.top) {
                let distance = client
                    .scale
                    .snap_edge(self.preferences.double_click_distance)?;
                let double = self.last_title_click.is_some_and(|(other, time, px, py)| {
                    other == id
                        && input.time_ms.wrapping_sub(time) as u64
                            <= self.preferences.double_click_time.as_millis() as u64
                        && (i64::from(input.root_x) - i64::from(px)).abs() <= distance
                        && (i64::from(input.root_y) - i64::from(py)).abs() <= distance
                });
                self.last_title_click = Some((id, input.time_ms, input.root_x, input.root_y));
                if double {
                    self.last_title_click = None;
                    self.pending_title_action = Some((id, self.preferences.double_click));
                }
            }
            let mut edges = 0;
            if x < border {
                edges |= EDGE_LEFT;
            }
            if x >= i64::from(bounds.width()) - i64::from(extents.right) {
                edges |= EDGE_RIGHT;
            }
            if y < border {
                edges |= EDGE_TOP;
            }
            if y >= i64::from(bounds.height()) - i64::from(extents.bottom) {
                edges |= EDGE_BOTTOM;
            }
            self.begin_drag(id, input.root_x, input.root_y, edges)?;
        }
        Ok(())
    }
}

/// EWMH strut distances use root edges and inclusive partial ranges. Invalid partial records
/// never become unbounded reservations. A four-word legacy strut spans the corresponding edge.
pub fn strut_reservations(root: PixelRect, words: &[u32]) -> Vec<DesktopReservation> {
    if ![4, 12].contains(&words.len()) {
        return Vec::new();
    }
    let mut result = Vec::new();
    for (index, edge) in [
        DesktopReservationEdge::Left,
        DesktopReservationEdge::Right,
        DesktopReservationEdge::Top,
        DesktopReservationEdge::Bottom,
    ]
    .into_iter()
    .enumerate()
    {
        let vertical = index < 2;
        let limit = if vertical {
            root.height()
        } else {
            root.width()
        };
        let distance = words[index].min(if vertical {
            root.width()
        } else {
            root.height()
        });
        if distance == 0 || limit == 0 {
            continue;
        }
        let (start, end) = if words.len() == 12 {
            (words[4 + index * 2], words[5 + index * 2])
        } else {
            (0, limit - 1)
        };
        if start > end || start >= limit {
            continue;
        }
        let length = end.min(limit - 1) - start + 1;
        let bounds = match edge {
            DesktopReservationEdge::Left => {
                rect(root.x(), root.y() + i64::from(start), distance, length)
            }
            DesktopReservationEdge::Right => rect(
                root.right() - i64::from(distance),
                root.y() + i64::from(start),
                distance,
                length,
            ),
            DesktopReservationEdge::Top => {
                rect(root.x() + i64::from(start), root.y(), length, distance)
            }
            DesktopReservationEdge::Bottom => rect(
                root.x() + i64::from(start),
                root.bottom() - i64::from(distance),
                length,
                distance,
            ),
        };
        result.push(DesktopReservation { bounds, edge });
    }
    result
}

impl Drop for DesktopWindowManager {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
