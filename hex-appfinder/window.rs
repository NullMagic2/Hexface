//! Finder window geometry, shared mode, list and grid presentation.
use super::*;
use crate::entry::EntryIconPosition;
use crate::image::{ImageIcon, ImageIconProvider, ImageIconRequest};
use crate::window::WindowPosition;
pub(super) const SIZES: [i32; 7] = [16, 24, 32, 48, 64, 96, 128];

pub(super) fn title(expanded: bool) -> String {
    format!(
        "{} — {DESKTOP_SESSION_NAME}",
        if expanded {
            "Applications"
        } else {
            "Run Program"
        }
    )
}

#[derive(Clone, Copy)]
pub(crate) struct Geometry {
    width: i32,
    height: i32,
    pub(super) pane: i32,
    expanded: bool,
    center: bool,
    undecorated: bool,
}
impl Geometry {
    pub(super) fn read(expanded: bool, p: &Preferences) -> Self {
        let mut channel = XfconfChannel::connect_session("xfce4-appfinder").ok();
        let mut read = |key: &str, default: i32| match channel
            .as_mut()
            .and_then(|c| c.get(key).ok())
            .flatten()
        {
            Some(XfconfValue::I32(n)) if n > 0 => n.min(16384),
            _ => default,
        };
        Self {
            width: read("/last/window-width", 580).max(260),
            height: read("/last/window-height", 422).max(180),
            pane: read("/last/pane-position", 180),
            expanded,
            center: p.center,
            undecorated: p.undecorated,
        }
    }
    fn size(self, display: &GdkNativeDisplay) -> Result<(i32, i32)> {
        let monitor = display
            .get_primary_monitor()
            .ok_or("No display output")?
            .snapshot();
        let area = crate::desktop_ui::OutputViewport::from_monitor(&monitor)?;
        let edge = |n: u32| {
            area.scale
                .unscale_edge(i64::from(n))
                .map(|v| v.clamp(1, 16384) as i32)
        };
        Ok((
            self.width.min(edge(area.usable.width())?),
            (if self.expanded { self.height } else { 108 }).min(edge(area.usable.height())?),
        ))
    }
    pub(crate) fn prepare(&self, w: &Window, d: &GdkNativeDisplay) -> Result<()> {
        let (width, height) = self.size(d)?;
        w.set_default_size(width, height)?;
        if self.center {
            w.set_position(WindowPosition::Center)?;
        }
        w.request_decorated(!self.undecorated)?;
        Ok(())
    }
    fn save(self, old: Self) -> Result<()> {
        if (self.width, self.height, self.pane) == (old.width, old.height, old.pane) {
            return Ok(());
        }
        let mut c = XfconfChannel::connect_session("xfce4-appfinder")?;
        for (key, n, before) in [
            ("/last/window-width", self.width, old.width),
            ("/last/window-height", self.height, old.height),
            ("/last/pane-position", self.pane, old.pane),
        ] {
            if n != before {
                c.set(key, XfconfValue::I32(n))?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Layout {
    pub(super) grid: bool,
    pub(super) cols: usize,
    beside: bool,
    size: i32,
    revision: u64,
    scale: (u32, u32),
}
impl Layout {
    pub(super) fn current(view: &View, app: &App, model: &Catalog) -> Self {
        let p = &model.prefs;
        let size = SIZES[p.item_size];
        let width = view.results.widget().allocation().width.max(1);
        let cell = if p.beside {
            size + 152
        } else {
            (size + 24).max(134)
        };
        let cols = if p.grid {
            ((width - 18) / cell).clamp(1, 24) as usize
        } else {
            1
        };
        let scale = view
            .window
            .widget()
            .get_window()
            .map(|w| w.get_scale_factor())
            .unwrap_or_default();
        Self {
            grid: p.grid,
            cols,
            beside: p.beside,
            size,
            revision: app.runtime.window_environment().icon_theme().revision(),
            scale: (scale.numerator() as u32, scale.denominator() as u32),
        }
    }
}

fn short(s: &str, n: usize) -> String {
    let mut iter = s.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut text: String = iter.by_ref().take(n).collect();
    if iter.next().is_some() {
        text.push('…');
    }
    text
}

impl View {
    pub(super) fn refresh_entry_icons(&self, app: &App) -> Result<()> {
        let expanded = self.expanded.get();
        let theme = icons::provider(app);
        let _ = self.query.set_icon_from_icon_name(
            EntryIconPosition::Primary,
            Some(if self.error.get() {
                "dialog-error"
            } else if expanded {
                "edit-find"
            } else {
                "system-run"
            }),
            Some(theme),
        );
        Ok(())
    }
    pub(super) fn mode(&self, app: &App, expanded: bool) -> Result<()> {
        let switching = self.expanded.replace(expanded) != expanded;
        self.compact.enable(!expanded, app)?;
        self.filter();
        self.body.widget().set_visible(expanded)?;
        self.pane.widget().set_visible(
            expanded
                && self
                    .snapshot
                    .borrow()
                    .as_ref()
                    .is_some_and(|m| !m.prefs.hidden),
        )?;
        self.preview.widget().set_visible(expanded)?;
        self.toggle
            .set_label(if expanded { "Run" } else { "Find" })?;
        self.launch
            .set_label(if expanded { "Launch" } else { "Run" })?;
        self.launch
            .widget()
            .set_sensitive(!expanded && !self.query.get_text()?.trim().is_empty())?;
        self.query.widget().set_name(Some(if expanded {
            "application-search"
        } else {
            "run-command"
        }))?;
        describe(
            &self.query.widget(),
            ENTRY,
            if expanded {
                "Find an application"
            } else {
                "Run a command"
            },
            "Ctrl+L selects text. Ctrl+comma opens preferences. Enter launches. Escape closes.",
        )?;
        for b in [&self.toggle, &self.launch] {
            settings_access::name(&b.widget(), &b.label())?;
        }
        self.refresh_entry_icons(app)?;
        if switching {
            let mut g = self.geometry.get();
            g.expanded = expanded;
            self.geometry.set(g);
            self.window.set_title(Some(&title(expanded)))?;
            if let Some(native) = self.window.native_adapter() {
                let (width, height) = g.size(&app.display)?;
                app.runtime
                    .context()
                    .wait_future(native.resize(width.into(), height.into()), NATIVE_TIMEOUT)??;
            }
        }
        let _ = self.query.widget().grab_focus();
        if switching && !expanded {
            self.query.editable().set_position(None);
        }
        Ok(())
    }
    pub(super) fn observe_window(&self, app: &App, model: &Catalog) -> Result<()> {
        let mut g = self.geometry.get();
        let old = g;
        let bounds = self.window.widget().allocation();
        if bounds.width >= 260 {
            g.width = bounds.width;
        }
        if g.expanded && bounds.height >= 180 {
            g.height = bounds.height;
            if self.pane.widget().is_visible() && self.body.position() > 0 {
                g.pane = self.body.position();
            }
        }
        if g.undecorated != model.prefs.undecorated {
            g.undecorated = model.prefs.undecorated;
            app.runtime
                .context()
                .wait_future(self.window.set_decorated(!g.undecorated), NATIVE_TIMEOUT)??;
        }
        if g.center != model.prefs.center {
            g.center = model.prefs.center;
            self.window.set_position(if g.center {
                WindowPosition::Center
            } else {
                WindowPosition::None
            })?;
        }
        self.geometry.set(g);
        if let Err(e) = g.save(old) {
            eprintln!("Finder geometry: {e}");
        }
        if !model.prefs.close_on_blur {
            self.blur.set(None);
            return Ok(());
        }
        // A popup or an owned prompt can hold focus for longer than the
        // dismissal delay. Never charge that time to the parent on return.
        let owned = app.dialogs.borrow().iter().any(|d| {
            !closed_window(d)
                && d.transient_for().is_some_and(|w| {
                    w.widget()
                        .get_window()
                        .zip(self.window.widget().get_window())
                        .is_some_and(|(a, b)| a.native_window().id() == b.native_window().id())
                })
        });
        if owned
            || self.compact.active()
            || self
                .menu
                .borrow()
                .as_ref()
                .is_some_and(|m| m.shell().is_active())
        {
            self.blur.set(None);
            self.focused.set(true);
            return Ok(());
        }
        if let Some(native) = self.window.native_adapter() {
            if app
                .runtime
                .context()
                .wait_future(native.has_toplevel_focus(), NATIVE_TIMEOUT)??
            {
                self.focused.set(true);
                self.blur.set(None);
            } else if self.focused.replace(false) {
                self.blur.set(Some(Instant::now()));
            }
        }
        if self
            .blur
            .get()
            .is_some_and(|at| at.elapsed() >= Duration::from_millis(150))
        {
            self.window.widget().destroy();
        }
        Ok(())
    }
    pub(super) fn clear_rows(&self) -> Result<()> {
        for row in self.list.rows() {
            self.list.remove(&row)?;
        }
        self.store.clear()?;
        self.cursor.set(0);
        Ok(())
    }
    pub(super) fn configure_results(&self, l: Layout, m: &Catalog) -> Result<()> {
        self.list_scroll.widget().set_visible(!l.grid)?;
        self.grid_scroll.widget().set_visible(l.grid)?;
        self.list.set_activate_on_single_click(m.prefs.single);
        self.grid.set_activate_on_single_click(m.prefs.single);
        if l.grid {
            self.grid.set_item_orientation(if l.beside {
                BoxOrientation::Horizontal
            } else {
                BoxOrientation::Vertical
            })?;
            let width = if l.beside {
                l.size + 152
            } else {
                (l.size + 24).max(134)
            };
            self.grid.set_item_width((width - 12) / 2)?;
            self.grid.set_columns(l.cols as i32)?;
        }
        Ok(())
    }

    pub(super) fn focus_result(&self, index: usize) -> Result<()> {
        if self.grid_scroll.widget().is_visible() {
            let path = TreePath::from_indices(&[index as i32])?;
            self.grid.set_cursor(&path, None, false)?;
            self.grid.widget().grab_focus()?;
            self.grid.scroll_to_path(&path, false, 0., 0.)?;
        } else if let Some(row) = self.list.row_at_index(index as i32) {
            self.window
                .set_focus(Some(&OwnedWidget::new(row.clone())))?;
        }
        Ok(())
    }
    pub(super) fn category_icon(&self, app: &App, i: usize, m: &Catalog) -> Result<crate::Image> {
        let name = match i {
            0 => "applications-other",
            1 => "user-bookmarks",
            2 => "document-open-recent",
            _ => "folder",
        };
        let image = crate::Image::new_from_icon_name(
            Some(name),
            crate::icon_set::IconSize::MENU,
            icons::provider(app),
        )?;
        image.set_pixel_size(SIZES[m.prefs.category_size])?;
        Ok(image)
    }
    pub(super) fn append_result(
        self: &Rc<Self>,
        app: &Rc<App>,
        model: &Catalog,
        key: &str,
        index: usize,
        l: Layout,
    ) -> Result<()> {
        let item = model.items.get(key);
        let (label, comment, tip, name) = if let Some(i) = item {
            let e = &i.entry;
            let title = if model.prefs.generic && !e.generic_name.is_empty() {
                &e.generic_name
            } else {
                &e.name
            };
            (
                title.as_str(),
                e.comment.as_str(),
                format!("{}\n{}\n{}", e.name, e.comment, e.path.display()),
                e.icon.as_deref(),
            )
        } else {
            let cmd = key.strip_prefix("/cmd:").unwrap_or_default();
            (cmd, "", cmd.to_owned(), Some("system-run"))
        };
        let mut caption = short(label, if l.grid { 15 } else { 52 });
        if !l.grid && !comment.is_empty() {
            caption.push('\n');
            caption.push_str(&short(comment, 58));
        }
        let name = name
            .filter(|s| !s.is_empty())
            .unwrap_or("application-x-executable");
        let provider = icons::provider(app);
        if l.grid {
            let pixels = provider.load(&ImageIconRequest {
                icon: ImageIcon::Name(name.into()),
                semantic_size: crate::icon_set::IconSize::MENU,
                width: l.size as u32,
                height: l.size as u32,
                use_fallback: true,
                force_size: true,
                symbolic: None,
            })?;
            let mut values = vec![
                (0, ColumnValue::String(Some(caption))),
                (2, ColumnValue::String(Some(tip))),
            ];
            if let Some(pixels) = pixels {
                values.push((1, ColumnValue::boxed(pixels)));
            }
            self.store.insert_with_values(-1, &values)?;
        } else {
            let line = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
            let image = crate::Image::new_from_icon_name(
                Some(name),
                crate::icon_set::IconSize::MENU,
                provider,
            )?;
            image.set_pixel_size(l.size)?;
            let text = Label::new(&caption);
            text.set_xalign(0.)?;
            text.set_ellipsize(crate::text_layout::TextEllipsizeMode::End)?;
            add(&line, OwnedWidget::new(image), false)?;
            add(&line, OwnedWidget::new(text), true)?;
            let row = self.list.insert(OwnedWidget::new(line), -1)?;
            let widget = row.widget();
            widget.set_name(Some(&format!("finder-result-{index}")))?;
            widget.get_style_context()?.add_class("finder-item")?;
            describe(&widget, LIST_ITEM, label, &tip)?;
            widget.set_tooltip_text(Some(&tip))?;
            self.bind_keys(app, &widget, Some(key.to_owned()))?;
            widget.show_all()?;
        }
        Ok(())
    }
}
