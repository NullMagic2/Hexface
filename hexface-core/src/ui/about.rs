//! Read optional OS and hardware files without executing their contents.
//! Gather on a worker and pass the owned result to the UI thread.
use super::{Result, notices};
use crate::utils::{
    locale::{Languages, TextDomain},
    text::{prefix, remove_controls},
};
use hextk::{
    Label, OwnedWidget, ScrolledWindow, Window,
    about_dialog::{AboutDefaults, AboutDialog},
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
        theme: Option<&IconTheme>,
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
        let defaults = AboutDefaults {
            program_name: Some(self.name.as_str().into()),
            ..Default::default()
        };
        let about = AboutDialog::new_with_environment(defaults, theme, &parent.environment())?;
        let window = about.window();
        window.set_transient_for(Some(parent))?;
        window.set_destroy_with_parent(true);
        window.set_position(hextk::window::WindowPosition::CenterOnParent)?;
        window.set_default_size(540, 400)?;
        window
            .widget()
            .get_accessible()?
            .set_name(Some(&format!("{} {}", tr("About"), self.name)));
        about.set_version(Some(&self.version))?;
        about.set_website(Some("https://github.com/NullMagic2/Hexface"))?;
        about.set_website_label(Some("Hexface on GitHub"))?;
        about.set_comments(Some(&tr("A desktop environment built with Rust and HexTk")))?;
        about.set_authors(Some(
            &self.authors.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
        ))?;
        let translated = tr("translator-credits");
        let credits = self
            .translators
            .as_deref()
            .or_else(|| (translated != "translator-credits").then_some(translated.as_str()));
        about.set_translator_credits(credits)?;
        about.set_wrap_license(true)?;
        about.set_license(Some(
            &self
                .license
                .text(&languages.textdomain("libxfce4util", locale_root)),
        ))?;
        about.synchronize_content()?;
        let content = about.content().ok_or("About content unavailable")?;
        let stack = &content.stack;
        for (key, title) in [("main", "About"), ("credits", "Credits")] {
            if let Some(page) = stack.child_by_name(key) {
                stack.set_child_title(page.id, Some(tr(title)))?;
            }
        }
        if let Some(page) = stack.child_by_name("license") {
            stack.remove(page.id)?;
        }
        for (id, title, text) in [
            ("system", "System", self.system.summary(&domain)),
            (
                "license",
                "License",
                about.get_license().ok_or("Missing license")?.to_string(),
            ),
        ] {
            let label = Label::new(text);
            label.set_line_wrap(true)?;
            label.set_max_width_chars(64)?;
            label.set_selectable(true)?;
            label.set_xalign(0.0)?;
            label.widget().get_accessible()?.set_name(Some(&tr(title)));
            let scrolled = ScrolledWindow::new()?;
            scrolled.set_min_content_height(160)?;
            scrolled.add_with_viewport(OwnedWidget::new(label))?;
            scrolled.widget().show_all()?;
            stack.add_titled(OwnedWidget::new(scrolled), id.into(), tr(title))?;
        }
        Ok(about)
    }
}
