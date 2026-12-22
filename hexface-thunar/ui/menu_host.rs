//! Module: hexface_thunar.ui.menu_host
//! Purpose: Show the menu bar and the right-click menus of a window as HexTk menus.
//! Created: 2026-12-22
//! Architecture: The menu module lists the rows and the native module makes the widgets.
//! This module owns the bar, fills each menu when it opens and sends the chosen command to the
//! view. HexTk places the popups and handles their pointer, keys and dismissal on both
//! desktops. The scene stays under an open menu as it was.
use super::*;
use crate::gdk_window::GdkGravity;
use crate::menu::{Menu as Popup, MenuBar, MenuItem, MenuNativePopupAnchor};
use crate::widget::WidgetLifecycleKind;
use std::rc::Weak;

struct Title {
    item: MenuItem,
    shown: Option<Control>,
}

pub(super) struct Menus {
    env: MenuEnvironment,
    model: Weak<RefCell<View>>,
    scene: crate::EventBox,
    window: Window,
    pub bar: MenuBar,
    titles: RefCell<Vec<Title>>,
    context: RefCell<Option<Popup>>,
}

impl Menus {
    pub fn new(
        env: &MenuEnvironment,
        model: &Rc<RefCell<View>>,
        window: &Window,
        scene: &crate::EventBox,
    ) -> Result<Rc<Self>> {
        let host = Rc::new(Self {
            env: env.clone(),
            model: Rc::downgrade(model),
            scene: scene.clone(),
            window: window.clone(),
            bar: native::menu_bar(env)?,
            titles: RefCell::default(),
            context: RefCell::default(),
        });
        for index in 0..menus::MENUS.len() {
            let item = native::menu_title()?;
            let menu = Popup::new(env)?;
            native::apply_style(&menu.widget())?;
            let weak = Rc::downgrade(&host);
            let submenu = menu.downgrade();
            menu.widget().connect_lifecycle(move |event| {
                if event.kind == WidgetLifecycleKind::Show
                    && let Some((host, menu)) = weak.upgrade().zip(submenu.upgrade())
                {
                    host.report(host.refill(&menu, index));
                }
            })?;
            item.set_submenu(Some(&menu))?;
            host.bar.shell().append(&item)?;
            host.titles.borrow_mut().push(Title { item, shown: None });
        }
        Ok(host)
    }

    /// Matches the bar to the titles in the scene. A dialog has none and hides it.
    pub fn update(&self, view: &View) -> Result<()> {
        let cells: Vec<_> = view
            .controls
            .iter()
            .filter(|c| c.kind == native::Kind::Menu)
            .collect();
        let widget = self.bar.widget();
        let mut titles = self.titles.borrow_mut();
        if cells.len() != titles.len() {
            return Ok(widget.hide()?);
        }
        // Most refreshes change nothing here, and an open menu must not see the bar move.
        let same = titles.iter().zip(&cells).all(|(title, cell)| {
            title
                .shown
                .as_ref()
                .is_some_and(|c| c.label == cell.label && c.bounds == cell.bounds)
        });
        if same && widget.is_visible() {
            return Ok(());
        }
        let mnemonics = view.mnemonics();
        for ((title, cell), letter) in titles.iter_mut().zip(&cells).zip(mnemonics) {
            native::update_title(&title.item, cell, letter)?;
            title.shown = Some((*cell).clone());
        }
        let left = cells.iter().map(|c| c.bounds[0]).min().unwrap_or(0);
        widget.set_margin_start(left as i16)?;
        if view.settings.rtl {
            let direction = Some(crate::WidgetLayoutDirection::RightToLeft);
            widget.set_direction(direction)?;
        }
        Ok(widget.show_all()?)
    }

    /// Opens the menu that the last command asked for, if any.
    pub fn present(self: &Rc<Self>) {
        let Some(model) = self.model.upgrade() else {
            return;
        };
        let request = model.try_borrow_mut().ok().and_then(|mut v| v.menu.take());
        if let Some(request) = request {
            self.report(self.open(request));
        }
    }

    fn open(self: &Rc<Self>, request: menus::Request) -> Result<()> {
        if let Menu::Main(index) = request.menu {
            let item = self.titles.borrow().get(index).map(|t| t.item.clone());
            return match item {
                Some(item) if self.bar.widget().is_visible() => Ok(item.activate_item()?),
                _ => Ok(()),
            };
        }
        if let Some(previous) = self.context.take() {
            previous.widget().destroy();
        }
        let popup = Popup::new(&self.env)?;
        native::apply_style(&popup.widget())?;
        popup.attach_to_widget(&self.scene.widget(), None)?;
        {
            let model = self.model.upgrade().ok_or("The window has closed")?;
            let view = model.try_borrow()?;
            self.fill(&popup, &view, &request.menu)?;
        }
        let [x, y] = request.at.map(|v| v as i32);
        let (x, y) = self
            .scene
            .widget()
            .translate_coordinates(&self.window.widget(), x, y)?
            .unwrap_or((x, y));
        popup.widget().show_all()?;
        popup.popup_at_rect(MenuNativePopupAnchor {
            rect: crate::geometry::GdkRectangle {
                x,
                y,
                width: 1,
                height: 1,
            },
            rect_anchor: GdkGravity::SouthEast,
            menu_anchor: GdkGravity::NorthWest,
        })?;
        self.context.replace(Some(popup));
        Ok(())
    }

    fn refill(self: &Rc<Self>, menu: &Popup, index: usize) -> Result<()> {
        for old in menu.shell().items() {
            menu.shell().remove(&old)?;
            old.widget().destroy();
        }
        let model = self.model.upgrade().ok_or("The window has closed")?;
        if index == 0 {
            model.try_borrow_mut()?.gather_actions();
        }
        let view = model.try_borrow()?;
        self.fill(menu, &view, &Menu::Main(index))
    }

    fn fill(self: &Rc<Self>, menu: &Popup, view: &View, rows: &Menu) -> Result<()> {
        for row in view.menu_items(rows) {
            let item = native::menu_row(&row)?;
            if view.settings.rtl {
                let direction = Some(crate::WidgetLayoutDirection::RightToLeft);
                item.widget().set_direction(direction)?;
            }
            if let Cmd::Menu(rows) = &row.cmd {
                let submenu = Popup::new(&self.env)?;
                native::apply_style(&submenu.widget())?;
                self.fill(&submenu, view, rows)?;
                item.widget()
                    .set_sensitive(!submenu.shell().items().is_empty())?;
                item.set_submenu(Some(&submenu))?;
            } else if row.cmd != Cmd::None {
                self.connect(&item, &row);
            }
            self.describe(&item, menus::command_help(&row, &view.settings.lang));
            menu.shell().append(&item)?;
            item.widget().show_all()?;
        }
        Ok(())
    }

    fn connect(self: &Rc<Self>, item: &MenuItem, row: &Control) {
        // Choosing the current row of a set changes nothing.
        if row.checked == Some(true) && menus::exclusive(&row.cmd) {
            return;
        }
        let weak = Rc::downgrade(self);
        let cmd = row.cmd.clone();
        item.connect_activate(move |_| {
            if let Some(host) = weak.upgrade()
                && let Some(model) = host.model.upgrade()
            {
                model.borrow_mut().handle(cmd.clone(), 0);
            }
        });
    }

    fn describe(self: &Rc<Self>, item: &MenuItem, help: String) {
        let hint = |text: Option<String>| {
            let model = self.model.clone();
            move |_: &MenuItem| {
                if let Some(model) = model.upgrade()
                    && let Ok(mut view) = model.try_borrow_mut()
                {
                    view.hint = text.clone();
                    view.dirty = true;
                }
            }
        };
        item.connect_select(hint(Some(help)));
        item.connect_deselect(hint(None));
    }

    fn report(&self, result: Result<()>) {
        if let Err(e) = result
            && let Some(model) = self.model.upgrade()
            && let Ok(mut view) = model.try_borrow_mut()
        {
            view.work.pane_mut().message = e.to_string();
            view.dirty = true;
        }
    }
}
