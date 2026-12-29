//! One power indicator per panel. Tray and panel locations share one client.
use super::*;
use hex_power_management::manager::preferences::{Action, Client, Snapshot};
use hex_toolkit::{
    gdk_event::{GdkEventMask, GdkScrollDirection as Dir},
    geometry::{PixelDimensions, PixelRect},
    surface::{CpuSurface, RgbaPixel},
    widget::WidgetEventKind,
};
use std::time::Instant;

#[derive(Clone)]
struct Badge {
    button: Button,
    row: WidgetBox,
    image: Image,
    label: Label,
}
impl Badge {
    fn new() -> Result<Self> {
        let button = Button::new("");
        let row = WidgetBox::new(BoxOrientation::Horizontal, 4);
        let image = Image::new();
        let label = Label::new("");
        add(&row, OwnedWidget::new(image.clone()), false)?;
        add(&row, OwnedWidget::new(label.clone()), false)?;
        button.set_child(Some(&OwnedWidget::new(row.clone())))?;
        Ok(Self {
            button,
            row,
            image,
            label,
        })
    }
}
struct Popup {
    window: Window,
    root: WidgetBox,
}
pub(super) struct Power {
    client: Client,
    power_slot: WidgetBox,
    normal: Badge,
    tray: RefCell<Option<Badge>>,
    data: RefCell<Snapshot>,
    placement: RefCell<Option<PanelPlacement>>,
    vertical: Cell<bool>,
    size: Cell<i32>,
    popup: RefCell<Option<Popup>>,
    pending: Cell<Option<(Instant, u32)>>,
    repaint: Cell<bool>,
}
impl Drop for Power {
    fn drop(&mut self) {
        self.close()
    }
}
impl Power {
    pub fn new(app: &Rc<App>, power_slot: &WidgetBox) -> Result<Option<Rc<Self>>> {
        if app.role != "panel" || std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
            return Ok(None);
        }
        let this = Rc::new(Self {
            client: Client::start(false, false)?,
            power_slot: power_slot.clone(),
            normal: Badge::new()?,
            tray: Default::default(),
            data: Default::default(),
            placement: Default::default(),
            vertical: Cell::new(false),
            size: Cell::new(0),
            popup: Default::default(),
            pending: Cell::new(None),
            repaint: Cell::new(true),
        });
        this.attach(app, &this.normal.button)?;
        add(power_slot, OwnedWidget::new(this.normal.button.clone()), false)?;
        Ok(Some(this))
    }
    fn attach(self: &Rc<Self>, app: &Rc<App>, button: &Button) -> Result<()> {
        let w = button.widget();
        w.set_name(Some("panel-power"))?;
        w.get_style_context()?.add_class("hex-control")?;
        w.set_events(
            w.get_events()
                .union(GdkEventMask::SCROLL)
                .union(GdkEventMask::SMOOTH_SCROLL),
        )?;
        let weak = Rc::downgrade(self);
        w.connect_specific_event(WidgetEventKind::Scroll, move |e| {
            let up = match e.event.get_scroll_direction() {
                Some(Dir::Up | Dir::Right) => true,
                Some(Dir::Left | Dir::Down) => false,
                _ => match e.event.get_scroll_deltas() {
                    Some(d) if d.y != 0. => d.y < 0.,
                    _ => return false,
                },
            };
            let Some(this) = weak.upgrade() else {
                return false;
            };
            let data = this.data.borrow();
            if data.live.brightness.is_none() {
                return false;
            }
            this.pending.take();
            this.client.send(&data.live.owner, Action::Step(up)).is_ok()
        })?;
        let (weak, host) = (Rc::downgrade(self), Rc::downgrade(app));
        button.connect_clicked(move |_| {
            if let (Some(this), Some(app)) = (weak.upgrade(), host.upgrade()) {
                app.report(this.toggle(&app))
            }
        })?;
        Ok(())
    }
    pub fn reset_tray(&self) {
        self.close();
        self.tray.take();
        self.repaint.set(true);
    }
    pub fn tray_slot(self: &Rc<Self>, app: &Rc<App>, row: &WidgetBox) -> Result<()> {
        if self.tray.borrow().is_some() {
            return Ok(());
        }
        let b = Badge::new()?;
        self.attach(app, &b.button)?;
        add(row, OwnedWidget::new(b.button.clone()), false)?;
        self.tray.replace(Some(b));
        Ok(())
    }
    pub fn on_panel(&self) -> bool {
        !self.in_tray() && !self.data.borrow().live.owner.is_empty()
    }
    fn in_tray(&self) -> bool {
        self.data.borrow().settings.flag("show-tray-icon") && self.tray.borrow().is_some()
    }
    fn badge(&self) -> Badge {
        if self.in_tray() {
            if let Some(b) = self.tray.borrow().clone() {
                return b;
            }
        }
        self.normal.clone()
    }
    pub fn opened(&self) -> bool {
        self.popup
            .borrow()
            .as_ref()
            .is_some_and(|p| !closed_window(&p.window))
    }
    pub fn close(&self) {
        self.pending.take();
        if let Some(p) = self.popup.take() {
            p.window.widget().destroy();
        }
    }
    fn toggle(self: &Rc<Self>, app: &Rc<App>) -> Result<()> {
        if self.opened() {
            self.close();
            return Ok(());
        }
        self.close();
        let Some(place) = self.placement.borrow().clone() else {
            return Ok(());
        };
        if self.data.borrow().live.owner.is_empty() {
            return Ok(());
        }
        let window = Window::with_environment(&app.runtime.window_environment())?;
        window.set_title(Some("Power controls"))?;
        window.request_decorated(false)?;
        let root = column();
        self.contents(app, &root)?;
        let view = hex_toolkit::ScrolledWindow::new()?;
        view.set_child(Some(OwnedWidget::new(root.clone())))?;
        window.set_child(Some(&OwnedWidget::new(view.clone())))?;
        window.set_default_size(340, 310);
        let weak = window.downgrade();
        window
            .widget()
            .connect_specific_event(WidgetEventKind::KeyPress, move |e| {
                if e.event.get_keyval() != Some(0xff1b) {
                    return false;
                }
                if let Some(w) = weak.upgrade() {
                    w.widget().destroy()
                }
                true
            })?;
        root.widget().show_all()?;
        view.widget().show_all()?;
        window.widget().realize()?;
        let native = window
            .widget()
            .get_window()
            .ok_or("Power controls unavailable")?;
        native.set_scale_factor(place.scale)?;
        let context = app.runtime.context();
        context.wait_future(native.set_override_redirect(true), NATIVE_TIMEOUT)??;
        context.wait_future(
            native.set_type_hint(GdkWindowTypeHint::PopupMenu),
            NATIVE_TIMEOUT,
        )??;
        context.wait_future(native.set_skip_taskbar_hint(true), NATIVE_TIMEOUT)??;
        let screen = place.region;
        let bar = place.bounds;
        let width = place.scale.snap_edge(340)?.min(screen.width() as i64);
        let height = place.scale.snap_edge(310)?.min(screen.height() as i64);
        let (x, y) = if self.vertical.get() {
            (
                if bar.right() + width <= screen.right() {
                    bar.right()
                } else {
                    bar.x() - width
                },
                bar.bottom() - height,
            )
        } else {
            (
                bar.right() - width,
                if bar.bottom() + height <= screen.bottom() {
                    bar.bottom()
                } else {
                    bar.y() - height
                },
            )
        };
        let rect = PixelRect::new(
            x.clamp(screen.x(), screen.right() - width),
            y.clamp(screen.y(), screen.bottom() - height),
            width as u32,
            height as u32,
        )?;
        context.wait_future(
            window
                .native_adapter()
                .ok_or("Missing power popup adapter")?
                .set_physical_bounds(Some(rect)),
            NATIVE_TIMEOUT,
        )??;
        window.widget().show()?;
        self.popup.replace(Some(Popup { window, root }));
        Ok(())
    }
    fn contents(self: &Rc<Self>, app: &Rc<App>, root: &WidgetBox) -> Result<()> {
        let data = self.data.borrow();
        let live = &data.live;
        let action =
            |title: &str, run: Box<dyn Fn(&Rc<Self>, &Rc<App>) -> Result<()>>| -> Result<()> {
                let b = Button::new(title);
                if title.contains("presentation mode") {
                    b.widget().set_name(Some("power-presentation"))?;
                }
                let (weak, host) = (Rc::downgrade(self), Rc::downgrade(app));
                b.connect_clicked(move |_| {
                    if let (Some(this), Some(app)) = (weak.upgrade(), host.upgrade()) {
                        app.report(run(&this, &app))
                    }
                })?;
                add(root, OwnedWidget::new(b), false)
            };
        if let Some((level, max)) = live.brightness {
            let scale = hex_toolkit::SpinButton::with_range(
                0.,
                max as f64,
                1.,
            )?;
            scale.widget().set_size_request(200, 36);
            scale.set_value(level as f64)?;
            scale.widget().set_name(Some("power-brightness"))?;
            settings_access::name(&scale.widget(), "Display brightness")?;
            let weak = Rc::downgrade(self);
            scale.connect_value_changed(move |v| {
                if let Some(this) = weak.upgrade() {
                    this.pending.set(Some((Instant::now(), v.adjustment.value.round() as u32)))
                }
            });
            add(
                root,
                OwnedWidget::new(Label::new("Display brightness")),
                false,
            )?;
            add(root, OwnedWidget::new(scale), false)?;
        }
        let target = !live.presentation;
        action(
            if target {
                "Enable presentation mode"
            } else {
                "End presentation mode"
            },
            Box::new(move |this, _| {
                this.client
                    .send(&this.data.borrow().live.owner, Action::Presentation(target))?;
                Ok(())
            }),
        )?;
        for d in &live.devices {
            let path = d.path.clone();
            action(
                &d.description,
                Box::new(move |this, app| {
                    this.close();
                    power_settings::open(app, false, Some(path.clone()))
                }),
            )?;
        }
        if !live.inhibitors.is_empty() {
            let text = Label::new(format!("Keeping awake · {}", live.inhibitors.join(", ")));
            text.set_line_wrap(true)?;
            add(root, OwnedWidget::new(text), false)?;
        }
        action(
            "Power settings",
            Box::new(|this, app| {
                this.close();
                power_settings::open(app, false, None)
            }),
        )?;
        action(
            "Screensaver settings",
            Box::new(|this, app| {
                this.close();
                power_settings::open(app, true, None)
            }),
        )?;
        action(
            "Close",
            Box::new(|this, _| {
                this.close();
                Ok(())
            }),
        )?;
        root.widget().show_all()?;
        Ok(())
    }
    pub fn tick(
        self: &Rc<Self>,
        app: &Rc<App>,
        place: Option<&PanelPlacement>,
        vertical: bool,
        size: i32,
    ) -> Result<()> {
        if self.placement.borrow().as_ref() != place
            || vertical != self.vertical.get()
            || size != self.size.get()
        {
            self.close();
            self.placement.replace(place.cloned());
            self.vertical.set(vertical);
            self.size.set(size);
            // A wide neighbouring plugin can expand the grid beyond the
            // visible strip. Keep the power indicator inside the panel edge.
            self.power_slot.widget().set_alignment(
                hex_toolkit::WidgetLayoutAxis::Horizontal,
                if vertical {
                    hex_toolkit::WidgetAlignment::Start
                } else {
                    hex_toolkit::WidgetAlignment::Fill
                },
            );
            self.power_slot.set_orientation(if vertical {
                BoxOrientation::Vertical
            } else {
                BoxOrientation::Horizontal
            })?;
            self.repaint.set(true)
        }
        if !self.opened() {
            self.pending.take();
        }
        for (next, msg) in self.client.updates() {
            if let Some(e) = msg.filter(|v| v != "Saved") {
                eprintln!("Power panel: {e}")
            }
            if *self.data.borrow() == next {
                continue;
            }
            if self.data.borrow().live.owner != next.live.owner
                || self.data.borrow().settings.flag("show-tray-icon")
                    != next.settings.flag("show-tray-icon")
            {
                self.close()
            }
            self.data.replace(next);
            self.repaint.set(true);
        }
        if let Some((when, value)) = self.pending.get() {
            if when.elapsed() < Duration::from_millis(120) {
                return Ok(());
            }
            self.pending.take();
            self.client
                .send(&self.data.borrow().live.owner, Action::Slide(value))?;
        }
        if !self.repaint.replace(false) {
            return Ok(());
        }
        let missing = self.data.borrow().live.owner.is_empty();
        if !self.on_panel() {
            self.normal.button.widget().hide()?;
        }
        if !self.in_tray() || missing {
            if let Some(t) = self.tray.borrow().as_ref() {
                t.button.widget().hide()?
            }
        }
        if missing {
            return Ok(());
        }
        let Badge {
            button,
            row,
            image,
            label,
        } = self.badge();
        let data = self.data.borrow();
        button.widget().set_alignment(
            hex_toolkit::WidgetLayoutAxis::Horizontal,
            if vertical {
                hex_toolkit::WidgetAlignment::Start
            } else {
                hex_toolkit::WidgetAlignment::Fill
            },
        );
        button
            .widget()
            .set_size_request(if vertical { size.max(1) } else { -1 }, -1);
        row.set_orientation(if vertical {
            BoxOrientation::Vertical
        } else {
            BoxOrientation::Horizontal
        })?;
        let supply = data.live.display.as_ref();
        let mark = data.live.presentation && data.settings.flag("show-presentation-indicator");
        let art = battery(
            size,
            supply.and_then(|s| s.percent),
            supply.is_some_and(|s| s.charging),
            mark,
        )?;
        image.set_from_surface(art, hex_toolkit::color::RgbProfile::Srgb)?;
        let caption = supply
            .map(|s| s.label(data.settings.number("show-panel-label", 1), vertical))
            .unwrap_or_default();
        if label.text() != caption {
            label.set_text(&caption)?;
        }
        let tip = supply.map_or("Power settings", |s| s.description.as_str());
        window_kit::set_tooltip(&button.widget(), Some(tip))?;
        settings_access::name(&button.widget(), tip)?;
        window_kit::set_shown(&image.widget(), true)?;
        window_kit::set_shown(label.widget(), !caption.is_empty())?;
        window_kit::set_shown(&row.widget(), true)?;
        window_kit::set_shown(&button.widget(), true)?;
        if let Some(p) = self
            .popup
            .borrow()
            .as_ref()
            .filter(|p| !closed_window(&p.window))
        {
            clear(&p.root)?;
            self.contents(app, &p.root)?;
        }
        Ok(())
    }
    pub fn status(&self, panel: Option<&Window>) -> serde_json::Value {
        let b = self.badge().button;
        let w = b.widget();
        let r = w.allocation();
        let (x, y) = panel
            .and_then(|p| w.translate_coordinates(&p.widget(), 0, 0).ok().flatten())
            .unwrap_or((r.x, r.y));
        let d = self.data.borrow();
        serde_json::json!({"visible":w.get_mapped(),"bounds":[x,y,r.width,r.height],"tray":self.in_tray(),"vertical":self.vertical.get(),"label":d.live.display.as_ref().map(|s|s.label(d.settings.number("show-panel-label",1),self.vertical.get())),"presentation":d.live.presentation,"inhibitors":d.live.inhibitors,"menu":self.popup.borrow().as_ref().filter(|p|!closed_window(&p.window)).map(|p|dialog_status(&p.window))})
    }
}
fn battery(size: i32, percent: Option<u32>, charging: bool, mark: bool) -> Result<CpuSurface> {
    let w = (size * 3 / 5).clamp(16, 32) as u32;
    let h = w * 2 / 3;
    let mut image = CpuSurface::new(PixelDimensions::new(w, h)?, RgbaPixel::TRANSPARENT)?;
    let ink = RgbaPixel::new(40, 40, 74, 255);
    let color = if mark {
        RgbaPixel::new(183, 26, 104, 255)
    } else if percent.is_some_and(|n| n <= 15) {
        RgbaPixel::new(194, 44, 64, 255)
    } else if charging {
        RgbaPixel::new(10, 130, 106, 255)
    } else {
        ink
    };
    let mut fill = |x: u32, y: u32, a: u32, b: u32, c| -> Result<()> {
        if a > 0 && b > 0 {
            image.fill_rect(PixelRect::new(x.into(), y.into(), a, b)?, c);
        }
        Ok(())
    };
    if let Some(p) = percent {
        fill(0, 1, w - 4, 2, ink)?;
        fill(0, h - 3, w - 4, 2, ink)?;
        fill(0, 1, 2, h - 2, ink)?;
        fill(w - 6, 1, 2, h - 2, ink)?;
        fill(w - 3, h / 3, 3, h / 3, ink)?;
        fill(3, 4, (w - 10) * p.min(100) / 100, h - 8, color)?;
    } else {
        for x in [w / 3, w * 2 / 3 - 2] {
            fill(x, 0, 2, h / 3, color)?
        }
        fill(w / 4, h / 3, w / 2, h / 3, color)?;
        fill(w / 2 - 1, h * 2 / 3 - 1, 2, h / 3, color)?;
    }
    Ok(image)
}
