//! Eligible drives mount silently. Browsing and software offers are opt-in. A match creates an offer, never a launch.
use super::*;
use crate::{
    jobs::Target,
    volumes::{Volume, bad},
};
use std::collections::BTreeMap;
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Blank,
    Video,
    Audio,
    Camera,
    Player,
    Printer,
    Tablet,
    Keyboard,
    Mouse,
}
pub const HANDLERS: [Kind; 9] = [
    Kind::Blank,
    Kind::Video,
    Kind::Audio,
    Kind::Camera,
    Kind::Player,
    Kind::Printer,
    Kind::Tablet,
    Kind::Keyboard,
    Kind::Mouse,
];
impl Kind {
    pub fn key(self) -> &'static str {
        match self {
            Self::Blank => "burn",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Camera => "photos",
            Self::Player => "player",
            Self::Printer => "printer",
            Self::Tablet => "tablet",
            Self::Keyboard => "keyboard",
            Self::Mouse => "mouse",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Blank => "Burn a disc",
            Self::Audio => "Play audio",
            Self::Video => "Play video",
            Self::Camera => "Import photos",
            Self::Player => "Music player",
            Self::Printer => "Set up printer",
            Self::Tablet => "Set up tablet",
            Self::Keyboard => "Set up keyboard",
            Self::Mouse => "Set up mouse",
        }
    }
}
pub fn classify(fields: &str) -> Vec<Kind> {
    let mut result = vec![];
    let flag = |key: &str| {
        fields
            .lines()
            .filter_map(|l| l.trim_start_matches("E:").split_once('='))
            .any(|(k, v)| k == key && !matches!(v, "" | "0" | "false"))
    };
    for (k, yes) in [
        (Kind::Camera, flag("ID_GPHOTO2") || flag("ID_CAMERA")),
        (
            Kind::Player,
            flag("ID_MEDIA_PLAYER") || flag("ID_MTP_DEVICE"),
        ),
        (
            Kind::Printer,
            flag("ID_PRINTER")
                || fields.contains("ID_USB_INTERFACES=:07")
                || fields.contains("ID_USB_DRIVER=usblp"),
        ),
        (Kind::Tablet, flag("ID_INPUT_TABLET")),
        (Kind::Keyboard, flag("ID_INPUT_KEYBOARD")),
        (Kind::Mouse, flag("ID_INPUT_MOUSE")),
    ] {
        if yes {
            result.push(k)
        }
    }
    result
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub mount: bool,
    pub browse: bool,
    pub autorun: bool,
    pub commands: BTreeMap<Kind, String>,
}
pub const FLAGS: [&str; 3] = ["mount", "browse", "autorun"];
impl Default for Policy {
    fn default() -> Self {
        Self::read(Self::default_flag, |_| String::new())
    }
}
impl Policy {
    pub fn default_flag(field: &str) -> bool {
        field == "mount"
    }
    pub fn read(
        mut boolean: impl FnMut(&str) -> bool,
        mut string: impl FnMut(&str) -> String,
    ) -> Self {
        Self {
            mount: boolean("mount"),
            browse: boolean("browse"),
            autorun: boolean("autorun"),
            commands: HANDLERS
                .into_iter()
                .filter_map(|k| {
                    let value = string(k.key());
                    (!value.trim().is_empty()).then_some((k, value))
                })
                .collect(),
        }
    }
    pub fn enabled(&self, v: &Volume) -> bool {
        v.removable
            && (v.filesystem
                && ((self.mount && !v.manual_mount_only)
                    || self.browse
                    || self.autorun
                    || [Kind::Camera, Kind::Video]
                        .iter()
                        .any(|k| self.commands.contains_key(k)))
                || v.kinds.iter().any(|k| self.commands.contains_key(k)))
    }
    pub fn needs_mount(&self, v: &Volume) -> bool {
        self.mount
            && !v.manual_mount_only
            && v.filesystem
            && v.roots.is_empty()
            && v.removable
            && !v.kinds.contains(&Kind::Blank)
    }
}
#[derive(Clone, Debug)]
pub enum Suggestion {
    None,
    Browse,
    Run(Target),
    Handler(Kind, String),
}
pub fn choose(v: &Volume, p: &Policy) -> io::Result<Suggestion> {
    if !v.removable || (!p.browse && !p.autorun && p.commands.is_empty()) {
        return Ok(Suggestion::None);
    }
    let mut kinds = v.kinds.clone();
    if let Ok(root) = v.mounted() {
        let has = |s: &str| root.join(s).symlink_metadata().is_ok_and(|m| m.is_dir());
        if has("VIDEO_TS") || has("BDMV") || has("VCD") {
            kinds.push(Kind::Video)
        }
        if has("DCIM") || has("dcim") {
            kinds.push(Kind::Camera)
        }
    }
    for k in HANDLERS {
        if kinds.contains(&k)
            && let Some(cmd) = p.commands.get(&k)
        {
            return Ok(Suggestion::Handler(k, cmd.clone()));
        }
    }
    if let Ok(root) = v.mounted() {
        if p.autorun {
            for name in [".autorun", "autorun", "autorun.sh"] {
                let file = root.join(name);
                if file
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
                {
                    return Ok(Suggestion::Run(Target::new(&file)?));
                }
            }
        }
        if p.browse {
            return Ok(Suggestion::Browse);
        }
    }
    Ok(Suggestion::None)
}
pub fn validate(argv: &[String]) -> io::Result<()> {
    let Some(program) = argv.first() else {
        return Err(bad("Enter a program"));
    };
    if program.contains('%') || program.is_empty() {
        return Err(bad("Enter a literal program name"));
    }
    let exe = |p: &Path| {
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
    };
    if !(Path::new(program).is_absolute() && exe(Path::new(program))
        || !program.contains('/')
            && std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .any(|p| p.is_absolute() && exe(&p.join(program))))
    {
        return Err(bad(format!(
            "Cannot find executable {program}. Install it or change the media command."
        )));
    }
    for arg in &argv[1..] {
        if arg.contains('%') && !matches!(arg.as_str(), "%d" | "%m" | "%u" | "%%") {
            return Err(bad("Use %d, %m, %u or %% as a separate argument"));
        }
    }
    Ok(())
}
pub fn arguments(v: &Volume, argv: &[String]) -> io::Result<Vec<OsString>> {
    validate(argv)?;
    argv.iter()
        .map(|a| {
            Ok(match a.as_str() {
                "%d" => v.node.as_os_str().to_owned(),
                "%m" => v.mounted()?.as_os_str().to_owned(),
                "%u" => uri(v.mounted()?)?.into(),
                "%%" => "%".into(),
                _ => a.into(),
            })
        })
        .collect()
}
