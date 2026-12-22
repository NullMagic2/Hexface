//! Module: hexface.snappy.preferences
//! Purpose: Remember folders, language, video quality and the last selection.
//! Created: 2026-12-22
//! Architecture: The file and its keys are Snappy's own, so both programs share one set of
//! choices. Sections and keys this module does not know are kept as they are.
use super::{
    files::{self, Result},
    i18n::Language,
    preset::Preset,
};
use crate::capture::Area;
use hexface_core::utils::user_dirs;
use std::path::{Path, PathBuf};

/// Smallest side a selection can have, in pixels.
const LEAST: i32 = 2;

/// An INI file as text. Values are escaped the way desktop key files do it.
#[derive(Default)]
struct KeyFile(Vec<String>);

impl KeyFile {
    fn section(&self, section: &str) -> Option<(usize, usize)> {
        let title = format!("[{section}]");
        let start = self.0.iter().position(|line| line.trim() == title)? + 1;
        let length = self.0[start..]
            .iter()
            .position(|line| line.trim_start().starts_with('['));
        Some((start, length.map_or(self.0.len(), |length| start + length)))
    }

    fn line(&self, section: &str, key: &str) -> Option<usize> {
        let (start, end) = self.section(section)?;
        (start..end).find(|&at| {
            let name = self.0[at].split_once('=').map(|(name, _)| name.trim());
            name == Some(key)
        })
    }

    fn get(&self, section: &str, key: &str) -> Option<String> {
        let (_, value) = self.0[self.line(section, key)?].split_once('=')?;
        let mut text = String::new();
        let mut letters = value.trim_start().chars();
        while let Some(letter) = letters.next() {
            text.push(match letter {
                '\\' => match letters.next()? {
                    's' => ' ',
                    't' => '\t',
                    'n' => '\n',
                    'r' => '\r',
                    other => other,
                },
                _ => letter,
            });
        }
        Some(text)
    }

    fn set(&mut self, section: &str, key: &str, value: &str) {
        let mut text = value.replace('\\', "\\\\");
        for (letter, escape) in [('\t', "\\t"), ('\n', "\\n"), ('\r', "\\r")] {
            text = text.replace(letter, escape);
        }
        if text.starts_with(' ') {
            text.replace_range(..1, "\\s");
        }
        let line = format!("{key}={text}");
        if let Some(at) = self.line(section, key) {
            self.0[at] = line;
        } else if let Some((start, _)) = self.section(section) {
            self.0.insert(start, line);
        } else {
            self.0.extend([format!("[{section}]"), line]);
        }
    }
}

/// A selection with the size of the picture it was made on, both in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Remembered {
    pub area: Area,
    pub bounds: [i32; 2],
}

impl Remembered {
    pub fn new(area: Area, bounds: [i32; 2]) -> Option<Self> {
        let large = area.width >= LEAST && area.height >= LEAST;
        (large && area.clipped(bounds[0], bounds[1]) == Some(area)).then_some(Self { area, bounds })
    }

    /// The same part of a picture that may have another size.
    pub fn restore(self, bounds: [i32; 2]) -> Option<Area> {
        let scale = |value: i32, side: usize| {
            let factor = f64::from(bounds[side]) / f64::from(self.bounds[side]);
            (f64::from(value) * factor).round() as i32
        };
        let (x, y) = (scale(self.area.x, 0), scale(self.area.y, 1));
        let area = Area {
            x,
            y,
            width: scale(self.area.x + self.area.width, 0) - x,
            height: scale(self.area.y + self.area.height, 1) - y,
        };
        Self::new(area, bounds).map(|remembered| remembered.area)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Preferences {
    pub images: PathBuf,
    pub videos: PathBuf,
    pub language: Language,
    pub pointer: bool,
    pub sound: bool,
    pub quality: Preset,
    pub selection: Option<Remembered>,
    /// The next capture starts in selection mode instead of taking the whole screen.
    pub select: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            images: Self::default_images(),
            videos: Self::default_videos(),
            language: Language::system(),
            pointer: false,
            sound: true,
            quality: Preset::Discord,
            selection: None,
            select: false,
        }
    }
}

impl Preferences {
    pub fn default_images() -> PathBuf {
        default_folder("PICTURES", "Pictures")
    }

    pub fn default_videos() -> PathBuf {
        default_folder("VIDEOS", "Videos")
    }

    pub fn path() -> PathBuf {
        files::config_folder().join("snappy/preferences.ini")
    }

    pub fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let file = KeyFile(text.lines().map(Into::into).collect());
        let own = Self::default();
        let folder = |key, own| {
            let saved = file.get("folders", key).map(PathBuf::from);
            saved.filter(|path| path.is_absolute()).unwrap_or(own)
        };
        let yes = |section, key, own| file.get(section, key).map_or(own, |value| value == "true");
        let number = |key| file.get("selection", key)?.parse::<i32>().ok();
        let selection = || {
            let area = Area {
                x: number("x")?,
                y: number("y")?,
                width: number("width")?,
                height: number("height")?,
            };
            Remembered::new(area, [number("screen-width")?, number("screen-height")?])
        };
        let quality = file.get("video", "quality");
        Self {
            images: folder("images", own.images),
            videos: folder("videos", own.videos),
            language: file
                .get("interface", "language")
                .map_or(own.language, |code| Language::from_code(&code)),
            pointer: yes("capture", "show-pointer", own.pointer),
            sound: yes("video", "sound", own.sound),
            quality: Preset::ALL
                .into_iter()
                .find(|preset| quality.as_deref() == Some(preset.key()))
                .unwrap_or(own.quality),
            selection: selection(),
            select: yes("selection", "active", own.select),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let old = std::fs::read_to_string(path).unwrap_or_default();
        let mut file = KeyFile(old.lines().map(Into::into).collect());
        for (key, folder) in [("images", &self.images), ("videos", &self.videos)] {
            let folder = folder.to_str().ok_or("Capture folder must be UTF-8")?;
            file.set("folders", key, folder);
        }
        file.set("interface", "language", self.language.code());
        file.set("capture", "show-pointer", &self.pointer.to_string());
        file.set("video", "quality", self.quality.key());
        file.set("video", "sound", &self.sound.to_string());
        file.set("selection", "active", &self.select.to_string());
        if let Some(Remembered { area, bounds }) = self.selection {
            for (key, value) in [
                ("x", area.x),
                ("y", area.y),
                ("width", area.width),
                ("height", area.height),
                ("screen-width", bounds[0]),
                ("screen-height", bounds[1]),
            ] {
                file.set("selection", key, &value.to_string());
            }
        }
        let folder = path.parent().ok_or("Invalid preferences path")?;
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        let fresh = folder.join(format!(".preferences.{}", std::process::id()));
        let _ = std::fs::remove_file(&fresh);
        files::write_private(&fresh, (file.0.join("\n") + "\n").as_bytes())?;
        std::fs::rename(&fresh, path).map_err(|e| e.to_string())
    }
}

fn default_folder(kind: &str, fallback: &str) -> PathBuf {
    user_dirs::current(kind)
        .unwrap_or_else(|| files::home().join(fallback))
        .join("Snappy")
}
