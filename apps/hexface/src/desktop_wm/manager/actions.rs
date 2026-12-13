//! Module: hexface.desktop_wm.actions
//! Purpose: Dispatch shared native WM actions and reflect client attention.
//! Created: 2026-12-08
//! Architecture: Menus, title controls, shortcuts and client requests share current Motif/role
//! capability checks. Geometry, desktops and state transitions reuse their existing WM owners.
use super::*;
use crate::wm_actions::{URGENCY_HINT, WindowActionContext, WmAction};

impl DesktopWindowManager {
    pub(super) fn action_allowed(&self, id: u32, action: WmAction) -> bool {
        let Some(c) = self.clients.get(&id) else {
            return false;
        };
        WindowActionContext {
            regular: !c.dock && !c.desktop,
            decorated: c.decorated,
            fullscreen: c.fullscreen,
            fixed: c.hints.min.is_some() && c.hints.min == c.hints.max,
            transient: !self.groups.parents(id).is_empty(),
            maximized: c.horizontal && c.vertical,
            horizontal: c.horizontal,
            vertical: c.vertical,
            functions: c.functions,
        }
        .allows(action)
    }

    pub(super) fn effective_attention(&self, c: &Client) -> bool {
        self.active != Some(c.window.id())
            && (c.attention_requested || c.urgent && !c.urgency_acknowledged)
    }

    pub(super) fn refresh_urgency(&mut self, id: u32) -> DesktopWmResult<()> {
        let window = self.clients[&id].window;
        let hints = self.words(window, b"WM_HINTS", b"WM_HINTS")?;
        let urgent = hints.first().is_some_and(|flags| flags & URGENCY_HINT != 0);
        let c = self.clients.get_mut(&id).unwrap();
        if urgent != c.urgent {
            c.urgency_acknowledged = false;
            c.urgent = urgent;
        }
        if self.active == Some(id) {
            c.urgency_acknowledged = true;
        }
        Ok(())
    }

    pub(super) fn dispatch_wm_action(
        &mut self,
        id: Option<u32>,
        action: WmAction,
        time: u32,
    ) -> DesktopWmResult<()> {
        use WmAction as A;
        match action {
            A::TaskView => return self.toggle_overview(),
            A::FocusPanel => {
                if let Some(panel) = self
                    .clients
                    .values()
                    .find(|c| c.dock && c.mapped && c.title.starts_with("Hexface Panel — "))
                {
                    let mut target = panel.window;
                    if self.connection.get_input_focus()?.focus
                        == crate::x11::X11ObservedFocus::Window(target)
                    {
                        if let Some(id) = self.active {
                            return self.activate(id, time);
                        }
                        target = self.desktop_focus_target();
                    }
                    self.connection.set_input_focus(
                        X11FocusDestination::Peer(target),
                        X11FocusRevert::PointerRoot,
                        X11FocusTime::current_time(),
                    )?;
                }
                return Ok(());
            }
            A::ShowDesktop => return self.set_show_desktop(!self.showing_desktop),
            A::Workspace(direction, false) => {
                let words = self.words(self.root, b"_NET_DESKTOP_LAYOUT", b"CARDINAL")?;
                let target = crate::workspaces::WorkspaceLayout::new(self.workspace_count, &words)?
                    .target(
                        self.workspace,
                        direction as u32,
                        self.preferences.wrap_layout,
                        self.preferences.wrap_cycle,
                    )?;
                return self.select_desktop(target);
            }
            A::Desktop(target, false) => return self.select_desktop(target),
            A::EditWorkspace { insert, adjacent } => {
                if self
                    .keyboard
                    .workspace_job
                    .as_ref()
                    .is_some_and(|job| !job.is_finished())
                {
                    return Ok(());
                }
                let Some(display) = self.display_name.clone() else {
                    return Ok(());
                };
                self.keyboard.workspace_job = Some(std::thread::spawn(move || {
                    let result = (|| -> crate::workspaces::WorkspaceResult<()> {
                        let mut client =
                            crate::workspaces::WorkspaceClient::connect_session(&display)?;
                        let s = client.get()?;
                        if insert {
                            let index = if adjacent {
                                s.current + 1
                            } else {
                                s.settings.count
                            };
                            client.insert(s.revision, index, "New workspace")?;
                        } else {
                            let index = if adjacent {
                                s.current
                            } else {
                                s.settings.count - 1
                            };
                            client.delete(s.revision, index)?;
                        }
                        Ok(())
                    })();
                    result.map_err(|e| e.to_string())
                }));
                return Ok(());
            }
            _ => (),
        }
        let Some(id) = id.filter(|id| self.clients.contains_key(id)) else {
            return Ok(());
        };
        if !self.action_allowed(id, action) {
            return Ok(());
        }
        match action {
            A::Title(action) => self.title_action(id, action, time),
            A::Picker => self.open_layout_picker(id),
            A::Above | A::Below | A::Fullscreen => {
                let name = match action {
                    A::Above => b"_NET_WM_STATE_ABOVE".as_slice(),
                    A::Below => b"_NET_WM_STATE_BELOW",
                    _ => b"_NET_WM_STATE_FULLSCREEN",
                };
                let atom = self.atom(name)?.id();
                self.change_state(id, 2, &[atom])
            }
            A::Raise => {
                self.raise_client(id);
                self.restack()
            }
            A::RaiseLower => {
                if self
                    .order
                    .last()
                    .is_some_and(|top| self.groups.family(id).contains(top))
                {
                    self.lower_client(id);
                } else {
                    self.raise_client(id);
                }
                self.restack()
            }
            A::Tile(layout) => {
                let output = self.output_for(self.clients[&id].bounds);
                self.request_snap(
                    id,
                    DesktopSnapRequest::Layout {
                        layout,
                        root_x: i16::try_from(output.bounds.x())?,
                        root_y: i16::try_from(output.bounds.y())?,
                    },
                )
            }
            A::SnapDirection(direction, next) => self.snap_direction(id, direction, next),
            A::Desktop(target, true) => self.move_desktop(id, target),
            A::Workspace(direction, true) => {
                let words = self.words(self.root, b"_NET_DESKTOP_LAYOUT", b"CARDINAL")?;
                let current = if self.clients[&id].workspace == ALL_WORKSPACES {
                    self.workspace
                } else {
                    self.clients[&id].workspace
                };
                let target = crate::workspaces::WorkspaceLayout::new(self.workspace_count, &words)?
                    .target(
                        current,
                        direction as u32,
                        self.preferences.wrap_layout,
                        self.preferences.wrap_cycle,
                    )?;
                self.move_desktop(id, target)
            }
            A::Monitor(direction) => {
                let current = self.output_for(self.clients[&id].bounds);
                let Some(output) = self.neighbor_for_action(&current, direction) else {
                    return Ok(());
                };
                if let Some(layout) = self.snapping.placement(id).and_then(|s| s.layout) {
                    return self.request_snap(
                        id,
                        DesktopSnapRequest::Layout {
                            layout,
                            root_x: i16::try_from(output.bounds.x())?,
                            root_y: i16::try_from(output.bounds.y())?,
                        },
                    );
                }
                let c = &self.clients[&id];
                let bounds = rect(
                    output.bounds.x() + c.bounds.x() - current.bounds.x(),
                    output.bounds.y() + c.bounds.y() - current.bounds.y(),
                    c.bounds.width(),
                    c.bounds.height(),
                );
                let c = self.clients.get_mut(&id).unwrap();
                c.bounds = bounds;
                c.normal = bounds;
                c.normal_scale = output.scale;
                self.arrange(id)
            }
            A::Fill {
                horizontal,
                vertical,
            } => self.fill_window(id, horizontal, vertical),
            _ => Ok(()),
        }
    }

    pub(super) fn select_desktop(&mut self, target: u32) -> DesktopWmResult<()> {
        if target >= self.workspace_count {
            return Ok(());
        }
        let atom = self.atom(b"_NET_CURRENT_DESKTOP")?.id();
        self.client_message(self.root.id(), atom, [target, 0, 0, 0, 0])
    }

    pub(super) fn move_desktop(&mut self, id: u32, target: u32) -> DesktopWmResult<()> {
        if target >= self.workspace_count && target != ALL_WORKSPACES {
            return Ok(());
        }
        let atom = self.atom(b"_NET_WM_DESKTOP")?.id();
        self.client_message(id, atom, [target, 2, 0, 0, 0])
    }

    fn fill_window(&mut self, id: u32, horizontal: bool, vertical: bool) -> DesktopWmResult<()> {
        let c = &self.clients[&id];
        let output = self.output_for(c.bounds);
        let area = self.area_for(&output);
        let extents = c.extents;
        let frame = extents.outer(c.bounds);
        let obstacles = self
            .clients
            .iter()
            .filter(|(other, c)| **other != id && c.mapped && !c.dock && !c.desktop)
            .map(|(_, c)| c.extents.outer(c.bounds))
            .collect::<Vec<_>>();
        let (mut left, mut right, mut top, mut bottom) =
            (frame.x(), frame.right(), frame.y(), frame.bottom());
        if horizontal {
            left = area.x();
            right = area.right();
            for r in &obstacles {
                if r.y() < frame.bottom() && r.bottom() > frame.y() {
                    if r.right() <= frame.x() {
                        left = left.max(r.right());
                    }
                    if r.x() >= frame.right() {
                        right = right.min(r.x());
                    }
                }
            }
        }
        if vertical {
            top = area.y();
            bottom = area.bottom();
            for r in &obstacles {
                if r.x() < right && r.right() > left {
                    if r.bottom() <= frame.y() {
                        top = top.max(r.bottom());
                    }
                    if r.y() >= frame.bottom() {
                        bottom = bottom.min(r.y());
                    }
                }
            }
        }
        let requested = extents.inner(rect(
            left,
            top,
            u32::try_from((right - left).max(1))?,
            u32::try_from((bottom - top).max(1))?,
        ));
        let Some(legal) = self.legal_client_geometry(id, requested, 0) else {
            return Ok(());
        };
        self.snapping.clear(id);
        let c = self.clients.get_mut(&id).unwrap();
        c.horizontal = false;
        c.vertical = false;
        c.snap_restore = None;
        c.bounds = legal;
        c.normal = legal;
        c.normal_scale = output.scale;
        self.arrange(id)
    }
}

impl DesktopWindowManager {
    pub(super) fn popup_text(
        &mut self,
        surface: &mut CpuSurface,
        text: &str,
        scale: ScaleFactor,
        x: i64,
        y: i64,
        color: RgbaPixel,
    ) -> DesktopWmResult<()> {
        self.popup_text_pixels(
            surface,
            text,
            scale,
            scale.snap_edge(x)?,
            scale.snap_edge(y)?,
            color,
        )
    }

    pub(super) fn popup_text_pixels(
        &mut self,
        surface: &mut CpuSurface,
        text: &str,
        scale: ScaleFactor,
        x: i64,
        y: i64,
        color: RgbaPixel,
    ) -> DesktopWmResult<()> {
        let (description, size) = self.title_font();
        let ratio = f64::from(scale.numerator()) / f64::from(scale.denominator());
        let mut options = crate::text_layout::ItemizedTextLineOptions::new(
            crate::vector_path::PathPoint::new(x as f64, y as f64)?,
            size * ratio,
        );
        options.missing_glyphs = crate::text_run::MissingGlyphPolicy::Notdef;
        let line = crate::text_layout::ItemizedTextLine::from_text(
            &self.font_map,
            &description,
            text,
            options,
            &crate::text_run::TextShapingConfig::new(*b"Latn"),
        )?;
        let fills = line.vector_fills(
            Default::default(),
            crate::ProfiledColor::from_pixel(color, crate::RgbProfile::Srgb),
        )?;
        let raster = self
            .renderer
            .render_vector(&crate::vector_render::VectorScene::prepare(
                surface.dimensions(),
                RgbaPixel::TRANSPARENT,
                crate::RgbProfile::Srgb,
                crate::vector_render::VectorCoverage::FourSamples,
                &fills,
            )?)?;
        surface.blit(&raster.surface, surface.dimensions().bounds(), 0, 0)?;
        Ok(())
    }
}
