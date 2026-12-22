//! Toolbar and status customization, icons and the status text.
use super::*;
use hexface_thunar::chrome::Chrome;
pub(super) struct ChromeState {
    pub theme: crate::icon_theme::IconTheme,
    pub icon_settings: Option<crate::xfconf::Binding<String>>,
    revision: u64,
    scale: u32,
    icons: BTreeMap<(&'static str, u32), Option<std::sync::Arc<crate::image::ImagePixels>>>,
    links: BTreeMap<(&'static str, u32), std::sync::Arc<crate::image::ImagePixels>>,
    pub config: Chrome,
    checked: Instant,
    path: PathBuf,
    space: Option<u64>,
    reader: Option<Task<u64>>,
    requested: Instant,
}
impl ChromeState {
    pub fn new(dir: &Path) -> Self {
        let theme = crate::icon_theme::IconTheme::new();
        // Minimal compositor sessions may provide only an application data root.
        let system = Path::new("/usr/share/icons");
        if !theme.get_search_path().iter().any(|p| p == system) {
            let _ = theme.append_search_path(system);
        }
        let _ = theme.set_custom_theme(Some("Adwaita"));
        Self {
            icon_settings: crate::xfconf::Binding::icon_theme(theme.clone()).ok(),
            revision: theme.revision(),
            scale: 120,
            theme,
            icons: BTreeMap::new(),
            links: BTreeMap::new(),
            config: Chrome::load(dir),
            checked: Instant::now(),
            path: PathBuf::new(),
            space: None,
            reader: None,
            requested: Instant::now(),
        }
    }
}
// Native controls allocate square icon slots. Preserve the aspect ratio of
// rectangular theme artwork by centering it once, before caching the raster.
/// A theme's symbolic icons take the colour of the text around them, #2e3436.
fn ink() -> Option<crate::icon_theme::IconSymbolicColors> {
    use crate::color::{ProfiledColor, RgbProfile};
    let text = [46. / 255., 52. / 255., 54. / 255.];
    Some(crate::icon_theme::IconSymbolicColors {
        foreground: ProfiledColor::new(text, 1., RgbProfile::Srgb).ok()?,
        success: None,
        warning: None,
        error: None,
    })
}

fn center_icon(
    pixels: std::sync::Arc<crate::image::ImagePixels>,
) -> Option<std::sync::Arc<crate::image::ImagePixels>> {
    use crate::geometry::PixelDimensions;
    use crate::surface::{CpuSurface, RgbaPixel};

    let dims = pixels.dimensions();
    let (w, h) = (dims.width(), dims.height());
    if w == h {
        return Some(pixels);
    }
    let side = w.max(h);
    let mut square = CpuSurface::new(
        PixelDimensions::new(side, side).ok()?,
        RgbaPixel::TRANSPARENT,
    )
    .ok()?;
    square
        .blit(
            pixels.surface(),
            dims.bounds(),
            i64::from((side - w) / 2),
            i64::from((side - h) / 2),
        )
        .ok()?;
    Some(std::sync::Arc::new(crate::image::ImagePixels::new(
        square,
        pixels.profile(),
    )))
}

impl ChromeState {
    pub fn icon(
        &mut self,
        id: usize,
        size: u32,
        scale: u32,
    ) -> Option<(u32, std::sync::Arc<crate::image::ImagePixels>)> {
        if size < 14 {
            return None;
        }
        let &name = [
            "go-previous",
            "go-next",
            "go-up",
            "user-home",
            "view-refresh",
            "document-edit",
            "edit-find",
            "view-dual",
            "bookmark-new",
            "sidebar-show",
            "zoom-out",
            "zoom-in",
            "view-grid",
            "view-list",
            "view-compact",
            "view-list-details",
            "view-reveal",
            "view-preview",
            "tab-new",
            "window-new",
            "edit-undo",
            "edit-redo",
        ]
        .get(id)?;
        let symbolic = match id {
            0 => "go-previous-symbolic",
            1 => "go-next-symbolic",
            2 => "go-up-symbolic",
            3 => "user-home-symbolic",
            4 => "view-refresh-symbolic",
            6 => "system-search-symbolic",
            _ => return self.raster(name, size, scale),
        };
        self.raster(symbolic, size, scale)
            .or_else(|| self.raster(name, size, scale))
    }
    pub fn file_icon(
        &mut self,
        name: &'static str,
        size: u32,
        scale: u32,
        link: bool,
    ) -> Option<(u32, std::sync::Arc<crate::image::ImagePixels>)> {
        let (_, pixels) = self
            .raster(name, size, scale)
            .or_else(|| match name {
                "application-x-deb" => self.raster("package-x-generic", size, scale),
                "text-x-patch" => self.raster("text-x-script", size, scale),
                _ => None,
            })
            .or_else(|| self.raster("text-x-generic", size, scale))?;
        if !link {
            return Some((size, pixels));
        }
        let side = pixels.dimensions().width();
        if let Some(icon) = self.links.get(&(name, side)) {
            return Some((size, icon.clone()));
        }
        let Some((_, badge)) =
            self.raster("emblem-symbolic-link", (side * 2 / 5).max(9).min(side), 120)
        else {
            return Some((size, pixels));
        };
        let mut surface = pixels.surface().clone();
        let y = side.saturating_sub(badge.dimensions().height());
        if surface
            .blit(
                badge.surface(),
                badge.dimensions().bounds(),
                0,
                i64::from(y),
            )
            .is_err()
        {
            return Some((size, pixels));
        }
        let marked = std::sync::Arc::new(crate::image::ImagePixels::new(surface, pixels.profile()));
        if self.links.len() >= 64 {
            self.links.clear();
        }
        self.links.insert((name, side), marked.clone());
        Some((size, marked))
    }
    pub fn raster(
        &mut self,
        name: &'static str,
        size: u32,
        scale: u32,
    ) -> Option<(u32, std::sync::Arc<crate::image::ImagePixels>)> {
        if size < 8 {
            return None;
        }
        let edge = (size * scale + 60) / 120;
        if self.icons.len() > 80 {
            self.icons.clear()
        }
        let image = self.icons.entry((name, edge)).or_insert_with(|| {
            [name.to_string(), format!("{name}-symbolic")]
                .into_iter()
                .find_map(|n| {
                    let info = self.theme.lookup_icon(
                        &n,
                        edge,
                        crate::icon_theme::IconLookupFlags {
                            force_size: true,
                            ..Default::default()
                        },
                    );
                    let (pixels, _) = info.ok()??.load_symbolic(&ink()?).ok()?;
                    center_icon(pixels)
                })
        });
        image.as_ref().map(|p| (size, p.clone()))
    }
}
impl View {
    pub(super) fn poll_chrome(&mut self) {
        let chrome = &mut self.chrome;
        if let Some(binding) = &chrome.icon_settings {
            binding.sync();
        }
        if chrome.revision != chrome.theme.revision() || chrome.scale != self.scale {
            chrome.icons.clear();
            chrome.links.clear();
            chrome.revision = chrome.theme.revision();
            chrome.scale = self.scale;
            viewport::clear_widths();
            self.dirty = true;
        }
        if self.chrome.checked.elapsed() >= Duration::from_millis(300) {
            self.reload_options();
        }
        let state = &mut self.chrome;
        if state.checked.elapsed() >= Duration::from_millis(300) {
            state.checked = Instant::now();
            self.settings.check_local(&self.prefs);
            let next = Chrome::load(&self.prefs);
            if state.config != next {
                state.config = next;
                self.dirty = true
            }
        }
        let p = &self.work.pane().path;
        if !state.config.fields[1]
            || self.work.pane().remote().is_some()
            || self.work.pane().in_trash()
        {
            state.reader = None;
            state.space = None;
            state.path.clear();
            return;
        }
        if &state.path != p
            || state.reader.is_none() && state.requested.elapsed() >= Duration::from_secs(15)
        {
            if &state.path != p {
                state.space = None
            }
            state.path = p.clone();
            let path = p.clone();
            state.reader = Task::once(move |_| hexface_thunar::chrome::free_space(&path)).ok();
            state.requested = Instant::now();
        }
        if let Some(answer) = state.reader.as_ref().and_then(|r| r.rx.try_recv().ok()) {
            state.reader = None;
            state.space = answer.ok();
            self.dirty = true;
        }
    }
    pub(super) fn status_text(&self) -> String {
        let p = self.work.pane();
        if let Some(hint) = &self.hint {
            return hint.clone();
        }
        let lang = &self.settings.lang;
        let binary = self.input.options.binary;
        let fields = self.chrome.config.fields;
        let mut parts = vec![];
        if fields[0] || p.pending() || !p.message.is_empty() || p.query.is_some() {
            if p.pending() || !p.message.is_empty() || p.in_trash() || p.query.is_some() {
                if p.message.is_empty() && p.pending() {
                    parts.push(lang.tr("Reading folder…").into());
                } else if p.message.is_empty() && (p.in_trash() || p.query.is_some()) {
                    if let Some(list) = p.trash() {
                        parts.push(lang.tr("Trash").into());
                        parts.push(lang.count(list.items.len(), "item", "items"));
                        if !list.errors.is_empty() {
                            parts.push(format!("{} {}", list.errors.len(), lang.tr("unreadable")));
                        }
                    } else if let Some(q) = &p.query {
                        parts.push(format!(
                            "{} “{q}”",
                            lang.tr(if p.searching() {
                                "Searching"
                            } else {
                                "Results for"
                            })
                        ));
                        parts.push(lang.count(p.order.len(), "item", "items"));
                    }
                    if !p.selection.names.is_empty() {
                        parts.push(lang.selected(p.selection.names.len()));
                    }
                } else {
                    parts.push(lang.caption(&p.status()));
                }
            } else {
                let selected = &p.selection.names;
                let mut folders = 0;
                let mut files = 0;
                let mut bytes = Some(0u128);
                for e in p
                    .order
                    .iter()
                    .filter_map(|&i| p.rows().get(i))
                    .filter(|e| selected.is_empty() || selected.contains(&e.name))
                {
                    if e.directory {
                        folders += 1;
                    } else {
                        files += 1;
                        bytes = bytes.zip(e.size).map(|(n, b)| n + u128::from(b));
                    }
                }
                if !selected.is_empty() {
                    if selected.len() == 1 {
                        parts.push(display(selected.iter().next().unwrap()));
                    }
                    parts.push(lang.selected(selected.len()));
                }
                if folders > 0 {
                    parts.push(lang.count(folders, "folder", "folders"));
                }
                if files > 0 {
                    let mut totals = lang.count(files, "file", "files");
                    if let Some(n) = bytes {
                        totals.push_str(&format!(" ({})", lang.size(n, binary, true)));
                    }
                    parts.push(totals);
                } else if folders == 0 {
                    parts.push(lang.count(0, "item", "items"));
                }
                if p.unreadable() > 0 {
                    parts.push(format!("{} {}", p.unreadable(), lang.tr("unreadable")));
                }
            }
        }
        if fields[1] && !p.in_trash() && p.remote().is_none() && self.chrome.path == p.path {
            if let Some(bytes) = self.chrome.space {
                let space = lang.size(bytes.into(), binary, false);
                parts.push(if lang.pt {
                    format!("Espaço livre: {space}")
                } else {
                    format!("{space} free")
                })
            }
        }
        if p.selection.names.len() == 1 {
            if let Some(entry) = p
                .rows()
                .iter()
                .find(|e| p.selection.names.contains(&e.name))
            {
                if fields[2] {
                    parts.push(lang.field(Field::Kind, entry, binary))
                }
                if fields[3] {
                    parts.push(lang.field(Field::Modified, entry, binary))
                }
            }
        }
        if fields[4] {
            let n = p.rows().iter().filter(|e| e.hidden).count();
            parts.push(if lang.pt {
                format!("{n} ocultos exibidos")
            } else {
                format!("{n} hidden shown")
            })
        }
        if fields[5] {
            parts.push(format!("{}%", p.layout.zoom))
        }
        if parts.is_empty() {
            parts.push(
                p.remote()
                    .map_or_else(|| display(p.path.as_os_str()), |f| f.address.clone()),
            )
        }
        self.files.status() + &parts.join("   ·   ")
    }
    pub(super) fn edit_chrome(&mut self, cmd: Cmd) -> io::Result<()> {
        if !self.enabled(&cmd) {
            return Ok(());
        }
        let mut next = Chrome::load(&self.prefs);
        match cmd {
            Cmd::Tool(id, delta) => {
                if let Some(i) = next.order.iter().position(|&v| v == id) {
                    if delta == 0 {
                        if next.hidden.contains(&id) {
                            next.hidden.retain(|&v| v != id)
                        } else {
                            next.hidden.push(id)
                        }
                    } else {
                        let target = i
                            .saturating_add_signed(delta as isize)
                            .min(next.order.len() - 1);
                        next.order.swap(i, target);
                    }
                }
            }
            Cmd::ResetTools => {
                let defaults = Chrome::default();
                next.order = defaults.order;
                next.hidden = defaults.hidden;
            }
            Cmd::AlwaysShowTabs => next.always_show_tabs = !next.always_show_tabs,
            Cmd::Breadcrumbs => {
                next.breadcrumbs = !next.breadcrumbs;
                next.hidden.retain(|&id| id != 5);
            }
            Cmd::FieldToggle(i) => {
                if let Some(b) = next.fields.get_mut(i) {
                    *b = !*b
                }
            }
            _ => return Ok(()),
        }
        next.save(&self.prefs)?;
        self.chrome.config = next;
        Ok(())
    }
    pub(super) fn chrome_context(&mut self, i: usize) -> bool {
        let Some(c) = self.controls.get(i) else {
            return false;
        };
        if let Some(cmd) = self.side_context(c) {
            self.handle(cmd, 0);
            return true;
        }
        let m = match &c.cmd {
            Cmd::Trash(cmd) => Menu::Trash(cmd.side, cmd.item.clone()),
            Cmd::Notebook(side, id, _) => Menu::Tab(*side, *id),
            Cmd::Open(p) if c.name.starts_with("crumb-") || c.name == "root" => {
                Menu::Crumb(p.clone())
            }
            _ if c.name == "status" => Menu::Fields,
            _ if c.toolbar => Menu::Toolbar,
            _ => return false,
        };
        self.handle(Cmd::Menu(m), 0);
        true
    }
}

#[cfg(test)]
#[test]
fn rectangular_icons_retain_their_pixels_and_centered_transparency() {
    use crate::color::RgbProfile;
    use crate::geometry::PixelDimensions;
    use crate::image::ImagePixels;
    use crate::surface::{CpuSurface, RgbaPixel};
    use std::sync::Arc;

    let ink = RgbaPixel::new(25, 65, 120, 200);
    for (w, h) in [(28, 14), (14, 28), (56, 28), (28, 56), (22, 11), (28, 28)] {
        let surface = CpuSurface::new(PixelDimensions::new(w, h).unwrap(), ink).unwrap();
        let original = Arc::new(ImagePixels::new(surface, RgbProfile::Srgb));
        let result = center_icon(original.clone()).unwrap();
        let side = w.max(h);
        assert_eq!(
            result.dimensions(),
            PixelDimensions::new(side, side).unwrap()
        );
        assert_eq!(Arc::ptr_eq(&original, &result), w == h);
        let left = (side - w) / 2;
        let top = (side - h) / 2;
        for y in 0..side {
            for x in 0..side {
                let inside = (left..left + w).contains(&x) && (top..top + h).contains(&y);
                let expected = if inside { ink } else { RgbaPixel::TRANSPARENT };
                assert_eq!(result.surface().pixel(x, y), Some(expected));
            }
        }
    }
}
