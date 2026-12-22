//! Layout codes, flags and names as Keyway's own switcher shows them: the code and flag
//! come from the table the Keyway package installs (PT-BR and the Brazilian flag for br),
//! the full name from the XKB rules ("Portuguese (Brazil)").
use super::text::{Language, layout_names};
use hextk::{
    Image,
    geometry::PixelDimensions,
    icon_set::IconSize,
    icon_theme::IconTheme,
    image::{ImageGicon, ImageIcon, ImageIconProvider, ImageIconRequest, ImagePixels},
};
use serde_json::Value;
use std::{cell::RefCell, collections::HashMap, path::PathBuf, sync::Arc};

const RULES: &str = "/usr/share/X11/xkb/rules/evdev.lst";
// Keyway's flags are 4:3.
const FLAG: [u32; 2] = [24, 18];
const FLAG_DETAIL: u32 = 4;

pub(super) struct Labels {
    table: Value,
    flags: Option<PathBuf>,
    // (id, full name) for every layout and variant, such as ("br+abnt2", "Portuguese (Brazil, ...)").
    names: Vec<(String, String)>,
    translations: HashMap<String, String>,
    pixels: RefCell<HashMap<PathBuf, Option<Arc<ImagePixels>>>>,
}

impl Labels {
    pub(super) fn load(language: Language) -> Self {
        let home = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
        let system = std::env::var("XDG_DATA_DIRS")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let directory = home
            .into_iter()
            .chain(system.split(':').map(PathBuf::from))
            .map(|d| d.join("keyway"))
            .find(|d| d.join("layout_labels.json").is_file());
        let table = directory
            .as_ref()
            .and_then(|d| std::fs::read(d.join("layout_labels.json")).ok())
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .map(|v| v["layouts"].clone())
            .unwrap_or_default();
        let mut names = Vec::new();
        let rules = std::fs::read_to_string(RULES).unwrap_or_default();
        for section in rules.split("! ") {
            let (kind, body) = section.split_once('\n').unwrap_or_default();
            for line in body.lines() {
                let Some((key, name)) = line.trim().split_once(char::is_whitespace) else {
                    continue;
                };
                let name = name.trim();
                match kind.trim() {
                    "layout" => names.push((key.to_owned(), name.to_owned())),
                    "variant" => {
                        if let Some((layout, name)) = name.split_once(": ") {
                            names.push((format!("{layout}+{key}"), name.to_owned()));
                        }
                    }
                    _ => (),
                }
            }
        }
        Self {
            table,
            flags: directory.map(|d| d.join("flags")),
            names,
            translations: layout_names(language),
            pixels: Default::default(),
        }
    }
    /// The entry for a layout, or the one for its base layout when the variant has none.
    fn entry(&self, id: &str) -> &Value {
        let base = id.split('+').next().unwrap_or(id);
        [id, base]
            .into_iter()
            .map(|key| &self.table[key])
            .find(|v| v.is_object())
            .unwrap_or(&Value::Null)
    }
    pub(super) fn code(&self, id: &str) -> String {
        self.entry(id)["code"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| id.split('+').next().unwrap_or(id).to_uppercase())
    }
    pub(super) fn name(&self, id: &str) -> String {
        self.names.iter().find(|(key, _)| key == id).map_or_else(
            || id.to_owned(),
            |(_, name)| self.translated(name).to_owned(),
        )
    }
    pub(super) fn translated<'a>(&'a self, name: &'a str) -> &'a str {
        self.translations.get(name).map_or(name, String::as_str)
    }
    /// Every layout and variant of the system, with its English name.
    pub(super) fn all(&self) -> &[(String, String)] {
        &self.names
    }
    /// Sway names layouts by their full name only.
    #[cfg(feature = "native-wayland")]
    pub(super) fn id_of(&self, name: &str) -> Option<String> {
        self.names
            .iter()
            .find(|(_, n)| n == name)
            .map(|(id, _)| id.clone())
    }
    fn flag_file(&self, id: &str) -> Option<PathBuf> {
        Some(
            self.flags
                .as_ref()?
                .join(format!("{}.svg", self.entry(id)["flag"].as_str()?)),
        )
    }
    /// The layout's flag at 24 by 18 logical pixels, drawn sharp at up to 4x.
    pub(super) fn flag(&self, theme: &IconTheme, id: &str) -> Option<Image> {
        let file = self.flag_file(id)?;
        let mut drawn = self.pixels.borrow_mut();
        let pixels = drawn.entry(file).or_insert_with_key(|file| {
            let request = ImageIconRequest {
                icon: ImageIcon::Gicon(Arc::new(ImageGicon::File(file.clone()))),
                semantic_size: IconSize::MENU,
                width: FLAG[0] * FLAG_DETAIL,
                height: FLAG[1] * FLAG_DETAIL,
                use_fallback: false,
                force_size: true,
                symbolic: None,
            };
            theme.load(&request).ok()?
        });
        let size = PixelDimensions::new(FLAG[0], FLAG[1]).ok()?;
        Image::new_from_scaled_pixels(pixels.clone()?, size).ok()
    }
}
