//! Module: hexface.apps.tray_arrow
//! Purpose: Keep the icons of background programs behind an arrow in the panel.
//! Created: 2026-12-23
//! Architecture: Part of tray.rs, which tells the arrow about the programs. The arrow shows only
//! while there are some. Its popup is a sheet of glass like that of the sound mixer. A menu of a
//! program opens beside the arrow, because the popup closes with each choice.
use super::*;
use crate::session_host::{
    settings_access,
    shell::{
        indicator::images::{UP, panel_outline},
        start_menu::{PanelAnchor, Sheet, beside_panel},
    },
    window_kit::{POPUP_POLL_MS, class, margins, set_shown},
};
use hex_toolkit::{
    ScaleFactor,
    desktop_panel::layout::PanelEdge,
    gdk_event::{GdkEventMask, GdkScrollDirection},
    widget::WidgetStateFlags,
};
use hexface_core::utils::locale::Languages;
use std::{rc::Weak, sync::LazyLock};

const COLUMNS: usize = 5;
/// The size of the icons unless the settings of the tray name another, and the room around them.
const ICON: u32 = 24;
const ROOM: u32 = 20;
const PAD: i16 = 10;
/// The parts of the panel icon size that the arrow and its button take, in percent.
const ARROW_PART: u32 = 50;
const BUTTON_PART: u32 = 70;
const FULL: u32 = 100;

fn title() -> &'static str {
    static CHOSEN: LazyLock<&str> = LazyLock::new(|| {
        let known = [
            ("en", &"Show hidden icons"),
            ("pt", &"Mostrar ícones ocultos"),
        ];
        let languages = Languages::from_environment();
        languages.select(known.into_iter()).unwrap_or(known[0].1)
    });
    &CHOSEN
}

/// How the pointer chose an icon.
#[derive(Clone, Copy, PartialEq)]
enum Press {
    Plain,
    Middle,
    Menu,
}

pub(in crate::session_host) struct Arrow {
    pub button: Button,
    /// The icon size of the settings, or zero.
    pub icon: Cell<u32>,
    id: u64,
    pending: Rc<RefCell<Option<PendingMenu>>>,
    painted: Cell<Option<(ScaleFactor, u32, PanelEdge)>>,
    popup: RefCell<Option<Rc<Popup>>>,
}

impl Drop for Arrow {
    fn drop(&mut self) {
        if let Some(popup) = self.popup.get_mut().take() {
            popup.close();
        }
    }
}

impl Arrow {
    pub(super) fn new(
        app: &Rc<App>,
        id: u64,
        pending: &Rc<RefCell<Option<PendingMenu>>>,
    ) -> Result<Rc<Self>> {
        let button = Button::new("");
        let widget = button.widget();
        widget.set_name(Some(&format!("tray-arrow-{id}")))?;
        class(&widget, "notification-bell")?;
        widget.set_can_focus(true)?;
        widget.set_focus_on_click(false)?;
        settings_access::name(&widget, title())?;
        widget.set_tooltip_text(Some(title()))?;
        // The panel shows its new items at once, and this one only with icons.
        widget.set_no_show_all(true)?;
        let this = Rc::new(Self {
            button: button.clone(),
            icon: Default::default(),
            id,
            pending: pending.clone(),
            painted: Default::default(),
            popup: Default::default(),
        });
        let (weak, host) = (Rc::downgrade(&this), Rc::downgrade(app));
        button.connect_clicked(move |_| {
            if let (Some(this), Some(app)) = (weak.upgrade(), host.upgrade()) {
                if this.is_open() {
                    this.close();
                } else {
                    app.report(this.open(&app));
                }
            }
        })?;
        Ok(this)
    }

    pub fn is_open(&self) -> bool {
        self.popup.borrow().is_some()
    }

    pub fn close(&self) {
        let popup = self.popup.take();
        if let Some(popup) = popup {
            popup.close();
        }
        let widget = self.button.widget();
        let _ = widget.unset_state_flags(WidgetStateFlags::CHECKED);
    }

    fn open(self: &Rc<Self>, app: &Rc<App>) -> Result<()> {
        let Some(place) = self.place(app) else {
            return Ok(());
        };
        let popup = Popup::open(self, app, place)?;
        self.popup.replace(Some(popup));
        let widget = self.button.widget();
        widget.set_state_flags(WidgetStateFlags::CHECKED, false)?;
        let (weak, host) = (Rc::downgrade(self), Rc::downgrade(app));
        app.session_application
            .main_loop()
            .timeout_add(POPUP_POLL_MS, move || {
                let (Some(this), Some(app)) = (weak.upgrade(), host.upgrade()) else {
                    return false;
                };
                app.report(this.tick(&app));
                this.is_open()
            })?;
        Ok(())
    }

    fn tick(&self, app: &Rc<App>) -> Result<()> {
        if app.busy.get() {
            return Ok(());
        }
        let popup = self.popup.borrow().clone();
        let place = self.place(app);
        if let (Some(popup), Some(place)) = (popup, place)
            && !popup.closed()
            && popup.in_place(&place)
        {
            return popup.update(app);
        }
        self.close();
        Ok(())
    }

    fn place(&self, app: &App) -> Option<PanelAnchor> {
        let surfaces = app.surfaces.try_borrow().ok()?;
        let surface = surfaces
            .values()
            .find(|surface| surface.tray_view.arrows.contains_key(&self.id))?;
        surface.anchor(&self.button.widget())
    }

    /// Points the arrow away from the edge of the screen, and hides it without icons.
    pub fn refresh(&self, shown: bool, scale: ScaleFactor, edge: u32, at: PanelEdge) -> Result<()> {
        let widget = self.button.widget();
        set_shown(widget, shown)?;
        let paint = Some((scale, edge, at));
        if self.painted.replace(paint) == paint {
            return Ok(());
        }
        let turn = match at {
            PanelEdge::Bottom | PanelEdge::Floating => 0,
            PanelEdge::Left => 90,
            PanelEdge::Top => 180,
            PanelEdge::Right => 270,
        };
        let shape = format!(r#"<g transform="rotate({turn} 12 12)">{UP}</g>"#);
        let drawing = panel_outline(&shape, (edge * ARROW_PART / FULL).max(1))?;
        drawing.widget().show()?;
        if let Some(old) = self.button.set_child(Some(&OwnedWidget::new(drawing)))? {
            old.widget_state().destroy();
        }
        let part = (edge * BUTTON_PART / FULL) as i32;
        let (width, height) = match at {
            PanelEdge::Left | PanelEdge::Right => (edge as i32, part),
            _ => (part, edge as i32),
        };
        widget.set_size_request(width, height);
        Ok(())
    }

    /// Passes a click on an icon to its program, or opens the program's menu.
    fn choose(&self, app: &Rc<App>, key: &ItemKey, press: Press, (x, y): (i32, i32)) {
        self.close();
        let items = app.tray.borrow().snapshot().items;
        let Some(item) = items.into_iter().find(|item| item.key == *key) else {
            return;
        };
        let opens = press == Press::Menu || press == Press::Plain && item.item_is_menu;
        if press != Press::Middle && item.menu_path.is_some() {
            self.pending.replace(Some(PendingMenu {
                key: key.clone(),
                widget: self.button.widget().clone(),
                generation: item.menu_generation,
                asked: opens,
                deadline: Instant::now() + MENU_TIMEOUT,
            }));
        }
        let action = match press {
            Press::Middle => TrayAction::Secondary(x, y),
            _ if opens && item.menu_path.is_some() => TrayAction::Menu,
            Press::Menu => TrayAction::Context(x, y),
            Press::Plain => TrayAction::Activate(x, y),
        };
        app.report(app.tray_action(key.clone(), action));
    }

    pub fn status(&self) -> Vec<serde_json::Value> {
        let popup = self.popup.borrow();
        popup.iter().flat_map(|popup| popup.status()).collect()
    }
}

struct Popup {
    arrow: Weak<Arrow>,
    app: Weak<App>,
    sheet: Sheet,
    place: PanelAnchor,
    icon: u32,
    rows: WidgetBox,
    items: RefCell<Vec<(NotifierItem, Button)>>,
}

impl Popup {
    fn open(arrow: &Rc<Arrow>, app: &Rc<App>, place: PanelAnchor) -> Result<Rc<Self>> {
        let sheet = Sheet::new(app, title(), &place.placement)?;
        sheet.window.widget().set_name(Some("tray-icons"))?;
        let rows = WidgetBox::new(BoxOrientation::Vertical, 0);
        class(&rows.widget(), "start-surface")?;
        rows.widget().set_margins(margins([PAD; 4]));
        sheet
            .window
            .set_child(Some(&OwnedWidget::new(rows.clone())))?;
        let this = Rc::new(Self {
            arrow: Rc::downgrade(arrow),
            app: Rc::downgrade(app),
            sheet,
            place,
            icon: match arrow.icon.get() {
                0 => ICON,
                chosen => chosen,
            },
            rows,
            items: Default::default(),
        });
        let weak = this.arrow.clone();
        this.sheet.watch_dismiss(false, move || {
            if let Some(arrow) = weak.upgrade() {
                arrow.close();
            }
        })?;
        this.update(app)?;
        this.sheet.show(app)?;
        // The first icon would look chosen before any key is pressed.
        this.sheet.window.set_focus(None)?;
        Ok(this)
    }

    fn close(&self) {
        if let Some(app) = self.app.upgrade() {
            self.sheet.close(&app);
        }
    }

    fn closed(&self) -> bool {
        closed_window(&self.sheet.window)
    }

    /// Whether the popup still is beside its arrow.
    fn in_place(&self, place: &PanelAnchor) -> bool {
        self.place.same_panel(place)
    }

    /// Shows the icons that there are now.
    fn update(self: &Rc<Self>, app: &Rc<App>) -> Result<()> {
        let mut items = app.tray.borrow().snapshot().items;
        items.retain(NotifierItem::shown);
        let same = {
            let old = self.items.borrow();
            old.len() == items.len() && old.iter().zip(&items).all(|((old, _), new)| old == new)
        };
        if same {
            return Ok(());
        }
        clear(&self.rows)?;
        let mut buttons = Vec::new();
        for items in items.chunks(COLUMNS) {
            let row = WidgetBox::new(BoxOrientation::Horizontal, 0);
            for item in items {
                let button = self.icon(app, item, buttons.len())?;
                add(&row, OwnedWidget::new(button.clone()), false)?;
                buttons.push((item.clone(), button));
            }
            add(&self.rows, OwnedWidget::new(row), false)?;
        }
        self.rows.widget().show_all()?;
        let count = buttons.len().max(1);
        self.items.replace(buttons);
        let cells = [count.min(COLUMNS), count.div_ceil(COLUMNS)];
        let [width, height] = cells.map(|cells| cells as i32 * self.cell() + 2 * i32::from(PAD));
        let place = beside_panel(
            &self.place.placement,
            self.place.edge,
            self.place.button,
            (width, height),
        )?;
        let place = place.ok_or("No room for the hidden icons")?;
        self.sheet.place(app, place)
    }

    fn cell(&self) -> i32 {
        (self.icon + ROOM) as i32
    }

    fn icon(&self, app: &Rc<App>, item: &NotifierItem, index: usize) -> Result<Button> {
        let button = Button::new("");
        let widget = button.widget();
        widget.set_name(Some(&format!("tray-notifier-{index}")))?;
        widget.set_focus_on_click(false)?;
        let scale = self.place.placement.scale;
        paint_item(app, &button, item, self.icon, scale)?;
        widget.set_size_request(self.cell(), self.cell());
        settings_access::name(&widget, item.tooltip.trim())?;
        let point = Rc::new(Cell::new((0, 0)));
        let (arrow, host, key) = (self.arrow.clone(), Rc::downgrade(app), item.key.clone());
        let at = point.clone();
        let choose = Rc::new(move |press| {
            if let (Some(arrow), Some(app)) = (arrow.upgrade(), host.upgrade()) {
                arrow.choose(&app, &key, press, at.get());
            }
        });
        let click = choose.clone();
        button.connect_clicked(move |_| click(Press::Plain))?;
        widget.connect_specific_event(WidgetEventKind::ButtonPress, move |event| {
            if let Some(at) = event.event.get_root_coords() {
                point.set((at.x as i32, at.y as i32));
            }
            match event.event.get_button() {
                Some(SECONDARY) => choose(Press::Menu),
                Some(MIDDLE) => choose(Press::Middle),
                _ => return false,
            }
            true
        })?;
        let events = widget.get_events();
        let events = events.union(GdkEventMask::SCROLL);
        widget.set_events(events.union(GdkEventMask::SMOOTH_SCROLL))?;
        let (host, key) = (Rc::downgrade(app), item.key.clone());
        widget.connect_specific_event(WidgetEventKind::Scroll, move |event| {
            let steps = |by: f64| (by * f64::from(SCROLL_STEP)) as i32;
            let (delta, across) = match event.event.get_scroll_direction() {
                Some(GdkScrollDirection::Up) => (SCROLL_STEP, false),
                Some(GdkScrollDirection::Down) => (-SCROLL_STEP, false),
                Some(GdkScrollDirection::Left) => (SCROLL_STEP, true),
                Some(GdkScrollDirection::Right) => (-SCROLL_STEP, true),
                _ => match event.event.get_scroll_deltas() {
                    Some(by) if by.x.abs() > by.y.abs() => (steps(-by.x), true),
                    Some(by) => (steps(-by.y), false),
                    None => return false,
                },
            };
            if let Some(app) = host.upgrade() {
                app.report(app.tray_action(key.clone(), TrayAction::Scroll(delta, across)));
            }
            true
        })?;
        Ok(button)
    }

    fn status(&self) -> Vec<serde_json::Value> {
        let items = self.items.borrow();
        let window = self.sheet.window.widget().get_window();
        let id = window.map(|window| window.native_window().id());
        let describe = |(item, button): &(NotifierItem, Button)| {
            let widget = button.widget();
            let b = widget.allocation();
            let window = self.sheet.window.widget();
            let at = widget.translate_coordinates(&window, 0, 0).ok().flatten();
            let (x, y) = at.unwrap_or((b.x, b.y));
            serde_json::json!({
                "owner": item.key.owner,
                "path": item.key.path,
                "title": item.title.chars().take(MAX_STATUS_TEXT).collect::<String>(),
                "status": item.status,
                "window": id,
                "bounds": [x, y, b.width, b.height],
            })
        };
        items.iter().map(describe).collect()
    }
}
