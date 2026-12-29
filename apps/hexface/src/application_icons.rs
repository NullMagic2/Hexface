//! Module: hexface.application_icons
//! Purpose: Find the name and the icon of an application from the class of its windows.
//! Created: 2026-12-22
//! Architecture: The taskbar and the window switcher share these rules. A class names an icon
//! of the theme or an installed desktop entry; otherwise the window's own icon or a symbol
//! stands for it. Found icons are kept until the theme changes.
use crate::{
    color::RgbProfile,
    density_resources::{compose_raster, file_asset_with_options},
    icon_theme::IconTheme,
    image::ImagePixels,
    panel_applications::{ApplicationCatalog, ApplicationEntry, MenuWatch, parse_exec},
    panel_navigation::artwork::{Symbol, symbol},
    png::PngDecodeOptions,
    uri_launcher::DesktopDirectories,
};
use std::{collections::BTreeMap, error::Error, path::Path, sync::Arc};

/// The most memory that the picture of an icon file may take.
const MAX_FILE_PIXELS: usize = 16 * 1024 * 1024;

const GAME_CLASS: &str = "steam_app_";
const GAME_START: &str = "steam://rungameid/";

/// The shared program of Hexface, which is not the class of any one application.
const HOST: &str = "hextk-desktop-session";
/// The class, name and theme icons of Hexface's own windows, which have no desktop entry.
const OWN: [(&str, &str, [&str; 2]); 5] = [
    (
        "org.hexface.Thunar",
        "Thunar",
        ["org.xfce.thunar", "system-file-manager"],
    ),
    (
        "org.hexface.Settings",
        "Settings",
        ["preferences-system", "preferences-desktop"],
    ),
    (
        "org.hexface.Keyway",
        "Keyway",
        ["input-keyboard", "preferences-desktop-keyboard"],
    ),
    (
        "org.hexface.Snappy",
        "Snappy",
        ["org.hexface.Snappy", "applets-screenshooter"],
    ),
    (
        HOST,
        "Hexface",
        ["preferences-desktop", "preferences-system"],
    ),
];

/// The name and the theme icons of a window that belongs to Hexface.
pub fn hexface(class: &str) -> Option<(&'static str, [&'static str; 2])> {
    let found = OWN.iter().find(|(id, ..)| id.eq_ignore_ascii_case(class));
    found.map(|(_, name, icons)| (*name, *icons))
}

/// Whether an entry starts the program that a class is named after.
fn starts(entry: &ApplicationEntry, class: &str) -> bool {
    let words = entry.exec.as_deref().map(parse_exec);
    let Some(Ok(words)) = words else {
        return false;
    };
    // Steam names the windows of a game by the number that also starts it.
    if let Some(game) = class.strip_prefix(GAME_CLASS) {
        return words.last().and_then(|word| word.strip_prefix(GAME_START)) == Some(game);
    }
    // An entry may set variables first: env NAME=value program.
    let mut words = words.iter();
    let word = words.find(|word| *word != "env" && !word.contains('='));
    let program = word.and_then(|word| Path::new(word).file_name());
    program.is_some_and(|program| program.eq_ignore_ascii_case(class))
}

/// The installed applications that a window class may stand for, the best match first.
pub fn matches<'a>(
    applications: impl IntoIterator<Item = &'a ApplicationEntry>,
    class: &str,
) -> Vec<&'a ApplicationEntry> {
    if class.is_empty() || class.eq_ignore_ascii_case(HOST) {
        return Vec::new();
    }
    let same = |name: Option<&str>| name.is_some_and(|name| name.eq_ignore_ascii_case(class));
    let rank = |entry: &ApplicationEntry| {
        let stem = entry.id.strip_suffix(".desktop").unwrap_or(&entry.id);
        let signs = [
            same(entry.window_class.as_deref()),
            same(Some(stem)) || same(Some(&entry.name)),
            starts(entry, class),
        ];
        signs.iter().position(|sign| *sign)
    };
    let found = applications.into_iter();
    let mut found: Vec<_> = found
        .filter_map(|entry| Some((rank(entry)?, !entry.visible, entry)))
        .collect();
    found.sort_by_key(|(rank, hidden, _)| (*rank, *hidden));
    found.into_iter().map(|(.., entry)| entry).collect()
}

/// The drawing for an application without an icon.
pub fn fallback(class: &str) -> Symbol {
    match class.to_ascii_lowercase().as_str() {
        "xterm" | "uxterm" | "xfce4-terminal" | "gnome-terminal" | "alacritty" => Symbol::Terminal,
        "thunar" | "nautilus" | "org.gnome.nautilus" => Symbol::Folder,
        "firefox" | "chromium" | "google-chrome" => Symbol::Browser,
        _ => Symbol::Tasks,
    }
}

#[derive(Clone)]
pub struct Look {
    pub name: Option<String>,
    pub icon: Arc<ImagePixels>,
}

pub struct ApplicationIcons {
    theme: IconTheme,
    theme_name: String,
    revision: u64,
    installed: ApplicationCatalog,
    changes: MenuWatch,
    known: BTreeMap<(String, u32), Look>,
    /// The icon that each class was found to have, if any.
    names: BTreeMap<String, Option<String>>,
}

impl Default for ApplicationIcons {
    fn default() -> Self {
        Self::new(IconTheme::new())
    }
}

impl ApplicationIcons {
    /// Takes icons from a theme, and follows it when it changes.
    pub fn new(theme: IconTheme) -> Self {
        Self {
            revision: theme.revision(),
            theme,
            theme_name: String::new(),
            installed: ApplicationCatalog::default(),
            changes: MenuWatch::default(),
            known: BTreeMap::new(),
            names: BTreeMap::new(),
        }
    }

    pub fn set_theme(&mut self, name: &str) {
        if self.theme_name != name && self.theme.set_custom_theme(Some(name)).is_ok() {
            self.theme_name = name.to_owned();
        }
    }

    /// The look of an application at `edge` pixels. `own` reads the icon its window carries.
    pub fn look(
        &mut self,
        class: &str,
        edge: u32,
        own: impl FnOnce() -> Option<Arc<ImagePixels>>,
    ) -> Result<Look, Box<dyn Error>> {
        if let Some(look) = self.installed(class, edge) {
            return Ok(look);
        }
        // A window may carry its icon later, so this one is not kept.
        let icon = match own() {
            Some(icon) => icon,
            None => Arc::new(ImagePixels::new(
                symbol(fallback(class), edge)?,
                RgbProfile::Srgb,
            )),
        };
        let name = self.name(class);
        Ok(Look { name, icon })
    }

    /// The look that the theme or an installed application gives to a class.
    pub fn installed(&mut self, class: &str, edge: u32) -> Option<Look> {
        self.follow_theme();
        let key = (class.to_ascii_lowercase(), edge);
        if let Some(look) = self.known.get(&key) {
            return Some(look.clone());
        }
        self.read_installed();
        let (_, icon) = self.find(class, edge)?;
        let name = self.name(class);
        let look = Look { name, icon };
        self.known.insert(key, look.clone());
        Some(look)
    }

    /// The name of the icon that the theme or an installed application gives to a class.
    pub fn icon_name(&mut self, class: &str) -> Option<String> {
        const EDGE: u32 = 48;
        self.follow_theme();
        self.read_installed();
        if let Some(name) = self.names.get(class) {
            return name.clone();
        }
        let name = self.find(class, EDGE).map(|(name, _)| name);
        self.names.insert(class.to_owned(), name.clone());
        name
    }

    fn follow_theme(&mut self) {
        if self.revision != self.theme.revision() {
            self.revision = self.theme.revision();
            self.known.clear();
            self.names.clear();
        }
    }

    /// The first icon for a class that shows something, with its name.
    fn find(&self, class: &str, edge: u32) -> Option<(String, Arc<ImagePixels>)> {
        // What an entry says is meant for the application; a like-named icon may be chance.
        let entries = matches(self.installed.entries.values(), class);
        let icons = entries.iter().filter_map(|entry| entry.icon.as_deref());
        let lower = class.to_ascii_lowercase();
        let ours = hexface(class).into_iter().flat_map(|(_, icons)| icons);
        let names = icons.chain([lower.as_str(), class]).chain(ours);
        names
            .filter(|name| !name.is_empty())
            .filter_map(|name| Some((name.to_owned(), load(&self.theme, name, edge)?)))
            .find(|(_, icon)| visible(icon))
    }

    /// Reads the installed applications again when their folders changed.
    fn read_installed(&mut self) {
        let directories = DesktopDirectories::from_environment();
        if !self.changes.changed(&directories, None) {
            return;
        }
        let languages = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"];
        let languages = languages.iter().filter_map(|name| std::env::var(name).ok());
        let languages = languages.collect::<Vec<_>>().join(":");
        let languages = crate::hex_desktop::icon_metadata::languages(&languages);
        self.installed = ApplicationCatalog::installed(&directories, &languages);
        self.names.clear();
    }

    /// The name of the application that a class belongs to.
    pub fn name(&self, class: &str) -> Option<String> {
        let entry = matches(self.installed.entries.values(), class);
        let entry = entry.first().map(|entry| entry.name.clone());
        entry.or_else(|| hexface(class).map(|(name, _)| name.to_owned()))
    }
}

/// Whether a picture shows anything. One that is made of letters only comes out empty.
fn visible(icon: &ImagePixels) -> bool {
    icon.surface().pixels().iter().any(|pixel| pixel.alpha != 0)
}

/// An icon of the theme, or the picture in a file, which an entry may name instead.
fn load(theme: &IconTheme, name: &str, edge: u32) -> Option<Arc<ImagePixels>> {
    let path = Path::new(name);
    if !path.is_absolute() {
        let image = theme.load_icon(name, edge, Default::default()).ok()?;
        return crate::hex_desktop::assets::working(image).ok();
    }
    let options = PngDecodeOptions {
        unmarked_profile: Some(RgbProfile::Srgb),
        max_decoded_bytes: MAX_FILE_PIXELS,
        ..Default::default()
    };
    let scale = crate::ScaleFactor::default();
    let (image, _) = file_asset_with_options(path, edge, scale, options).ok()?;
    let image = crate::hex_desktop::assets::working(image).ok()?;
    let image = compose_raster(image.surface(), None, edge).ok()?;
    Some(Arc::new(ImagePixels::new(image, RgbProfile::Srgb)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, name: &str, exec: &str) -> ApplicationEntry {
        ApplicationEntry {
            id: id.into(),
            name: name.into(),
            exec: Some(exec.into()),
            visible: true,
            ..Default::default()
        }
    }

    #[test]
    fn a_class_finds_its_entry_before_its_program() {
        let mut hidden = entry("helper.desktop", "Helper", "/opt/tool/tool-bin");
        hidden.window_class = Some("Tool".into());
        hidden.visible = false;
        let mut shown = entry("maker-tool.desktop", "The Tool", "/opt/tool/tool-bin %U");
        shown.window_class = Some("tool".into());
        let entries = [
            entry("private.desktop", "Private window", "/usr/bin/firefox -p"),
            entry("Firefox.desktop", "Web browser", "/usr/bin/firefox %u"),
            entry("editor.desktop", "Editor", "env MODE=1 \"/opt/code\" %F"),
            entry("tool.desktop", "Other", "other"),
            entry("A game.desktop", "A game", "steam steam://rungameid/42"),
            hidden,
            shown,
        ];
        let names = |class| -> Vec<_> {
            let found = matches(&entries, class).into_iter();
            found.map(|entry| entry.name.as_str()).collect()
        };
        assert_eq!(names("firefox"), ["Web browser", "Private window"]);
        assert_eq!(names("Code"), ["Editor"]);
        assert_eq!(names("steam_app_42"), ["A game"]);
        assert!(names("steam_app_4").is_empty());
        assert_eq!(names("TOOL"), ["The Tool", "Helper", "Other"]);
        assert!(names("").is_empty() && names("unknown").is_empty());
        let shared = [entry(
            "tool.desktop",
            "Tool",
            "/usr/lib/hexface/hextk-desktop-session",
        )];
        assert!(matches(&shared, HOST).is_empty());
        assert_eq!(hexface("ORG.hexface.thunar").unwrap().0, "Thunar");
    }

    #[test]
    fn an_entry_may_name_a_picture_file() {
        let folder = std::env::temp_dir().join(format!("hexface-icon-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("icon.svg");
        let picture = r#"<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512">
            <rect width="512" height="512" fill="lime"/></svg>"#;
        std::fs::write(&path, picture).unwrap();
        let mut icons = ApplicationIcons::default();
        icons.read_installed();
        let mut maker = entry("maker-tool.desktop", "The Tool", "/opt/tool/tool-bin");
        maker.icon = Some(path.to_str().unwrap().into());
        icons.installed.entries.insert(maker.id.clone(), maker);
        let look = icons.look("tool-bin", 48, || None).unwrap();
        let empty = r#"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="48"/>"#;
        std::fs::write(&path, empty).unwrap();
        assert!(icons.installed("tool-bin", 32).is_none());
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(look.name.as_deref(), Some("The Tool"));
        let size = look.icon.dimensions();
        assert_eq!([size.width(), size.height()], [48; 2]);
        let middle = look.icon.surface().pixel(24, 24).unwrap();
        assert_eq!([middle.red, middle.green, middle.blue], [0, 255, 0]);
    }
}
