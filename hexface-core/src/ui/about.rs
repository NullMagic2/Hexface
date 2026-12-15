//! Read optional OS and hardware files without executing their contents.
//! Gather on a worker and pass the owned result to the UI thread.
use super::accessibility::WidgetAccessibility;
use super::{Result, notices};
use crate::utils::{
    locale::{Languages, TextDomain},
    text::{prefix, remove_controls},
};
use hextk::{
    BoxOrientation, Button, Label, OwnedWidget, ScrolledWindow, WidgetBox, Window,
    dialog::{DialogWindow, ResponseId},
    icon_theme::IconTheme,
};
use std::{collections::BTreeMap, fs, io::Read, path::Path};

fn read(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    let mut data = String::new();
    fs::File::open(path)
        .ok()?
        .take(1024 * 1024)
        .read_to_string(&mut data)
        .ok()?;
    if data.contains('\0') || data.trim().is_empty() {
        return None;
    }
    Some(data.trim().to_owned())
}
fn clean(text: &str) -> String {
    remove_controls(prefix(text.trim(), 256), None)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn field(text: &str, key: &str) -> Option<String> {
    text.lines()
        .filter_map(|s| s.split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, s)| clean(s.trim_matches(['\'', '"'])))
        .filter(|s| !s.is_empty())
}
#[derive(Debug, Default)]
pub struct SystemInfo {
    pub device: Option<String>,
    pub os: Option<String>,
    pub kernel: Option<String>,
    pub processors: BTreeMap<String, usize>,
    pub memory_kib: Option<u64>,
    pub graphics: Vec<String>,
    pub vendor: Option<String>,
    pub session: Option<String>,
}
impl SystemInfo {
    pub fn current() -> Self {
        let mut info = Self::collect(Path::new("/"));
        info.session = std::env::var("XDG_SESSION_TYPE").ok().map(|s| clean(&s));
        info
    }
    pub fn collect(root: &Path) -> Self {
        let get = |p: &str| read(&root.join(p));
        let mut info = Self::default();
        let release = get("etc/os-release")
            .or_else(|| get("usr/lib/os-release"))
            .unwrap_or_default();
        info.os = field(&release, "PRETTY_NAME").or_else(|| field(&release, "NAME"));
        info.device = get("proc/sys/kernel/hostname")
            .or_else(|| get("etc/hostname"))
            .map(|s| clean(&s));
        info.kernel = get("proc/sys/kernel/osrelease").map(|s| clean(&s));
        info.vendor = get("usr/share/xfce4/vendorinfo")
            .or_else(|| get("usr/share/vendorinfo"))
            .map(|s| prefix(&s, 4096).to_owned());
        for block in get("proc/cpuinfo").unwrap_or_default().split("\n\n") {
            let name = block
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| {
                    matches!(k.trim(), "model name" | "Model Name" | "cpu" | "Processor")
                })
                .map(|(_, name)| clean(name));
            if let Some(model) = name.filter(|s| !s.is_empty()) {
                *info.processors.entry(model).or_default() += 1;
            }
        }
        info.memory_kib = get("proc/meminfo").and_then(|s| {
            s.lines().find_map(|l| {
                l.strip_prefix("MemTotal:")?
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok()
            })
        });
        let mut cards = vec![];
        if let Ok(devices) = fs::read_dir(root.join("sys/class/drm")) {
            for item in devices.flatten() {
                let name = item.file_name();
                let Some(index) = name
                    .to_str()
                    .and_then(|s| s.strip_prefix("card"))
                    .and_then(|s| s.parse::<u32>().ok())
                else {
                    continue;
                };
                let path = item.path().join("device");
                let attributes = read(&path.join("uevent")).unwrap_or_default();
                let model = read(&path.join("product_name"))
                    .map(|s| clean(&s))
                    .or_else(|| field(&attributes, "PCI_ID"));
                let driver = field(&attributes, "DRIVER");
                let description = match (model, driver) {
                    (Some(model), Some(driver)) => format!("{model} ({driver})"),
                    (Some(model), None) | (None, Some(model)) => model,
                    _ => continue,
                };
                cards.push((index, description));
            }
        }
        cards.sort();
        info.graphics = cards.into_iter().map(|(_, gpu)| gpu).collect();
        info
    }
    pub fn summary(&self, domain: &TextDomain) -> String {
        let mut lines = vec![];
        let mut row = |label: &str, value: Option<&str>| {
            if let Some(s) = value.filter(|s| !s.is_empty()) {
                lines.push(format!("{}    {s}", domain.gettext(label)));
            }
        };
        row("Device", self.device.as_deref());
        row("Operating System", self.os.as_deref());
        row("Architecture", Some(std::env::consts::ARCH));
        row("Kernel", self.kernel.as_deref());
        row("Windowing System", self.session.as_deref());
        for (model, count) in &self.processors {
            row("CPU", Some(&format!("{model} × {count}")));
        }
        if let Some(kib) = self.memory_kib {
            row(
                "Memory",
                Some(&format!("{:.1} GiB", kib as f64 / 1048576.0)),
            );
        }
        for gpu in &self.graphics {
            row("GPU", Some(gpu));
        }
        row("Vendor", self.vendor.as_deref());
        lines.join("\n\n")
    }
}
#[derive(Clone, Copy, Debug)]
pub enum License {
    Bsd,
    Gpl,
    Lgpl,
}
impl License {
    pub fn text(self, domain: &TextDomain) -> String {
        domain
            .gettext(match self {
                Self::Bsd => notices::BSD,
                Self::Gpl => notices::GPL,
                Self::Lgpl => notices::LGPL,
            })
            .into()
    }
}
pub struct About {
    pub name: String,
    pub version: String,
    pub authors: Vec<String>,
    pub translators: Option<String>,
    pub system: SystemInfo,
    pub license: License,
}
impl About {
    pub fn hexface(system: SystemInfo) -> Self {
        Self {
            name: "Hexface".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            authors: vec!["Hexface contributors".into(), "Xfce contributors".into()],
            translators: None,
            system,
            license: License::Lgpl,
        }
    }
    pub fn view(
        &self,
        parent: &Window,
        _theme: Option<&IconTheme>,
        languages: &Languages,
        locale_root: &Path,
    ) -> Result<AboutDialog> {
        let domain = languages.textdomain("hexface", locale_root);
        let fallback = languages.textdomain("libxfce4ui", locale_root);
        let tr = |key: &str| {
            let s = domain.gettext(key);
            if s == key {
                fallback.gettext(key).to_owned()
            } else {
                s.to_owned()
            }
        };
        let title = format!("{} {}", tr("About"), self.name);
        let dialog = DialogWindow::with_environment(Some(&title), false, &parent.environment())?;
        let window = dialog.window();
        window.set_transient_for(Some(parent))?;
        window.set_destroy_with_parent(true);
        window.set_position(hextk::window::WindowPosition::CenterOnParent)?;
        window.set_default_size(540, 400)?;
        window.widget().desktop_accessible()?.set_name(Some(&title));
        let content = dialog.get_content_area();
        let tabs = WidgetBox::new(BoxOrientation::Horizontal, 4);
        tabs.set_homogeneous(true)?;
        content.pack_start(OwnedWidget::new(tabs.clone()), false, true, 4)?;
        let translated = tr("translator-credits");
        let credits = self
            .translators
            .as_deref()
            .or_else(|| (translated != "translator-credits").then_some(translated.as_str()));
        let mut authors = self.authors.join("\n");
        if let Some(text) = credits {
            authors.push_str("\n\n");
            authors.push_str(text);
        }
        let mut pages = Vec::new();
        for (key, caption, text) in [
            (
                "main",
                "About",
                format!(
                    "{} {}\n\n{}",
                    self.name,
                    self.version,
                    tr("A desktop environment built with Rust and HexTk")
                ),
            ),
            ("credits", "Credits", authors),
            ("system", "System", self.system.summary(&domain)),
            (
                "license",
                "License",
                self.license
                    .text(&languages.textdomain("libxfce4util", locale_root)),
            ),
        ] {
            let name = tr(caption);
            let button = Button::new(&name);
            button.widget().desktop_accessible()?.set_name(Some(&name));
            tabs.pack_start(OwnedWidget::new(button.clone()), true, true, 0)?;
            let label = Label::new(text);
            label.set_line_wrap(true)?;
            label.set_max_width_chars(64)?;
            label.set_selectable(true)?;
            label.set_xalign(0.0)?;
            label.widget().desktop_accessible()?.set_name(Some(&name));
            let scrolled = ScrolledWindow::new()?;
            scrolled.set_min_content_height(160)?;
            scrolled.add_with_viewport(OwnedWidget::new(label.clone()))?;
            scrolled.widget().show_all()?;
            scrolled.widget().set_no_show_all(true)?;
            scrolled.widget().set_visible(key == "main")?;
            content.pack_start(OwnedWidget::new(scrolled.clone()), true, true, 4)?;
            pages.push(AboutPage {
                key,
                button,
                label,
                scrolled,
            });
        }
        for (idx, page) in pages.iter().enumerate() {
            let widgets: Vec<_> = pages
                .iter()
                .map(|p| p.scrolled.widget().downgrade())
                .collect();
            page.button.connect_clicked(move |_| {
                for (i, w) in widgets.iter().enumerate() {
                    if let Some(w) = w.upgrade() {
                        let _ = w.set_visible(i == idx);
                    }
                }
            })?;
        }
        let site = Label::new("");
        site.set_markup(
            r#"<a href="https://github.com/NullMagic2/Hexface">github.com/NullMagic2/Hexface</a>"#,
        )?;
        site.widget()
            .desktop_accessible()?
            .set_name(Some("Hexface on GitHub"));
        site.widget()
            .desktop_accessible()?
            .set_role(super::accessibility::AccessibleRole::LINK);
        content.pack_start(OwnedWidget::new(site), false, false, 2)?;
        dialog
            .add_button(&tr("Close"), ResponseId::CLOSE)?
            .widget()
            .desktop_accessible()?
            .set_name(Some(&tr("Close")));
        dialog.set_default_response(ResponseId::CLOSE)?;
        let weak = dialog.downgrade();
        dialog.connect_close_phase(false, move |request| {
            request.stop_emission();
            if let Some(d) = weak.upgrade() {
                let _ = d.response(ResponseId::CLOSE);
            }
        });
        dialog.connect_response(|(dialog, _)| dialog.window().widget().destroy());
        content.widget().show_all()?;
        Ok(AboutDialog { dialog, pages })
    }
}

pub struct AboutDialog {
    dialog: DialogWindow,
    pages: Vec<AboutPage>,
}
pub struct AboutPage {
    key: &'static str,
    pub button: Button,
    pub label: Label,
    pub scrolled: ScrolledWindow,
}
impl AboutDialog {
    pub fn close(&self) -> Result<()> {
        self.dialog.close()?;
        Ok(())
    }
    pub fn window(&self) -> Window {
        self.dialog.window()
    }
    pub fn page(&self, key: &str) -> Option<&AboutPage> {
        self.pages.iter().find(|p| p.key == key)
    }
}
