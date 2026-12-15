//! The shared channel owns writes, locks and change notifications.
use super::*;
use crate::xfconf::{Channel, EditResult};
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Section {
    Toolbar,
    Navigation,
    Display,
    Behavior,
    Shortcuts,
}
const INTERACTION: &[&str] = &[
    "/preview-pane",
    "/click-mode",
    "/hover-select",
    "/misc-middle-click-in-tab",
    "/misc-tab-close-middle-click",
    "/misc-switch-to-new-tab",
    "/misc-file-size-binary",
];
const WINDOW: &[&str] = &[
    "/toolbar",
    "/breadcrumbs",
    "/always-show-tabs",
    "/status-fields",
];

#[derive(Default)]
struct Undo {
    options: Option<hexface_thunar::view::Options>,
    window: Option<hexface_thunar::chrome::Chrome>,
    preferred: Option<Option<Mode>>,
}
impl Undo {
    fn restore(self, dir: &Path) -> io::Result<()> {
        if let Some(o) = self.options {
            o.save(dir)?;
        }
        if let Some(c) = self.window {
            c.save(dir)?;
        }
        if let Some(m) = self.preferred {
            Mode::set_preferred(dir, m)?;
        }
        Ok(())
    }
}
pub(super) struct Settings {
    undo: Option<Undo>,
    readonly: Vec<&'static str>,
    channel: Option<Channel>,
    edit: Option<EditResult>,
    pub compact: bool,
    pub previews: bool,
    pub keys: hexface_thunar::chrome::Keys,
    pub locks: Vec<String>,
    pub checking: Option<Task<Vec<String>>>,
    pub notice: String,
    pub swap: Option<(usize, usize, hexface_thunar::chrome::Keys)>,
    side: Option<String>,
    pub rtl: bool,
    locale: String,
    pub lang: locale::Locale,
}
impl Default for Settings {
    fn default() -> Self {
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
            .unwrap_or_default();
        Self {
            channel: Channel::shared("hexface-thunar").ok(),
            edit: None,
            undo: None,
            readonly: vec![],
            compact: false,
            previews: true,
            keys: Default::default(),
            locks: vec![],
            checking: None,
            notice: String::new(),
            swap: None,
            side: None,
            rtl: matches!(
                locale.split(['_', '.', '-']).next(),
                Some("ar" | "he" | "fa" | "ur")
            ),
            locale,
            lang: locale::Locale::current(),
        }
    }
}
impl Settings {
    pub fn sidebar_label(&self, s: &str) -> String {
        self.lang.caption(s)
    }
    pub fn check_local(&mut self, dir: &Path) {
        self.readonly.clear();
        let readonly = |p: &Path| {
            p.metadata()
                .is_ok_and(|m| m.permissions().readonly() || (!m.is_dir() && p == dir))
        };
        for (file, keys) in [
            ("window.json", WINDOW),
            ("interaction.json", INTERACTION),
            ("views.json", &["/default-view"][..]),
        ] {
            let p = dir.join(file);
            if readonly(dir) || readonly(&p) || p.is_dir() {
                self.readonly.extend_from_slice(keys)
            }
        }
    }
    pub fn side_pending(&mut self) {
        self.side = Some("pending".into());
    }
    pub fn check_policy(&mut self) {
        self.swap = None;
        self.notice.clear();
        self.checking = Task::once(|_| {
            let mut c = crate::xfconf::XfconfChannel::connect_session("hexface-thunar")
                .map_err(|e| io::Error::other(e.to_string()))?;
            Ok([
                "/previews",
                "/compact-toolbar",
                "/shortcuts/reload",
                "/shortcuts/bindings",
                "/side-pane",
                "/click-mode",
                "/hover-select",
                "/preview-pane",
            ]
            .into_iter()
            .chain(INTERACTION.iter().chain(WINDOW).copied())
            .chain(["/default-view"])
            .filter(|path| c.is_locked(path).unwrap_or(true))
            .map(str::to_owned)
            .collect())
        })
        .ok()
    }
    pub fn locked(&self, key: &str) -> bool {
        self.readonly.contains(&key)
            || self
                .locks
                .iter()
                .any(|k| k == key || key == "/shortcuts/bindings" && k == "/shortcuts/reload")
    }
    pub fn save_keys(&mut self, keys: hexface_thunar::chrome::Keys) -> io::Result<()> {
        self.write("/shortcuts/bindings", &keys.0.join(","))
    }
    pub fn write(&mut self, key: &str, value: &str) -> io::Result<()> {
        if self.locked(key) {
            return Err(io::Error::other("Preference is locked"));
        }
        if self.edit.is_some() {
            return Err(io::Error::other("Wait for the previous setting to finish"));
        }
        let channel = self
            .channel
            .as_ref()
            .ok_or_else(|| io::Error::other("Settings service unavailable"))?;
        self.edit = Some(
            match key {
                "/shortcuts/bindings" | "/side-pane" => channel.set(key, value.to_owned()),
                "/compact-toolbar" | "/previews" => channel.set(key, value == "true"),
                _ => return Err(io::Error::other("Unknown preference")),
            }
            .map_err(|e| io::Error::other(e.to_string()))?,
        );
        Ok(())
    }
}
impl View {
    pub(super) fn reset_section(&mut self, section: Section) -> io::Result<()> {
        use Section::*;
        use hexface_thunar::{chrome::Chrome, view::Options};
        self.settings.check_local(&self.prefs);
        let s = &mut self.settings;
        if s.edit.is_some() || s.checking.is_some() {
            return Err(io::Error::other("Waiting for settings"));
        }
        let mut undo = Undo::default();
        let mut opts = Options::load(&self.prefs);
        let mut window = Chrome::load(&self.prefs);
        let defaults = Chrome::default();
        let input = Options::default();
        let mut service = None;
        let mut reset_default = false;
        match section {
            Toolbar => {
                if !s.locked("/toolbar") {
                    window.order = defaults.order;
                    window.hidden = defaults.hidden;
                }
                if s.compact {
                    service = Some(("/compact-toolbar", "false"))
                }
            }
            Navigation => {
                if !s.locked("/breadcrumbs") {
                    window.breadcrumbs = defaults.breadcrumbs;
                }
                if !s.locked("/always-show-tabs") {
                    window.always_show_tabs = defaults.always_show_tabs;
                }
                if self.side != 1 || s.side.as_deref().is_some_and(|v| v != "1" && !v.is_empty()) {
                    service = Some(("/side-pane", "1"))
                }
            }
            Display => {
                if !s.locked("/preview-pane") {
                    opts.preview = input.preview;
                    opts.width = input.width;
                }
                if !s.locked("/misc-file-size-binary") {
                    opts.binary = input.binary;
                }
                if !s.locked("/status-fields") {
                    window.fields = defaults.fields;
                }
                reset_default = !s.locked("/default-view");
                if !s.previews {
                    service = Some(("/previews", "true"))
                }
            }
            Behavior => {
                if !s.locked("/click-mode") {
                    opts.click = input.click;
                }
                if !s.locked("/hover-select") {
                    opts.hover = input.hover;
                }
                if !s.locked("/misc-middle-click-in-tab") {
                    opts.middle_tab = input.middle_tab;
                }
                if !s.locked("/misc-tab-close-middle-click") {
                    opts.close_middle = input.close_middle;
                }
                if !s.locked("/misc-switch-to-new-tab") {
                    opts.activate_tab = input.activate_tab;
                }
            }
            Shortcuts => {
                s.swap = None;
                if !s.locked("/shortcuts/bindings") {
                    s.save_keys(Default::default())?;
                }
            }
        }
        let dir = &self.prefs;
        let result = (|| -> io::Result<()> {
            let old = Options::load(dir);
            if opts != old {
                opts.save(dir)?;
                undo.options = Some(old);
            }
            let old = Chrome::load(dir);
            if window != old {
                window.save(dir)?;
                undo.window = Some(old);
            }
            if reset_default && let Some(m) = Mode::preferred(dir) {
                Mode::set_preferred(dir, None)?;
                undo.preferred = Some(Some(m));
            }
            if let Some((key, value)) = service
                && !s.locked(key)
            {
                s.write(key, value)?;
                if key == "/side-pane" {
                    s.side_pending()
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            undo.restore(dir)?;
            return Err(e);
        }
        if s.edit.is_some() {
            s.undo = Some(undo);
        } else {
            s.notice = "Preferences saved".into();
        }
        self.chrome.config = window;
        self.reload_options();
        Ok(())
    }
    pub(super) fn poll_settings(&mut self) {
        let s = &mut self.settings;
        if let Some(reply) = s.checking.as_ref().and_then(|t| t.rx.try_recv().ok()) {
            s.checking = None;
            match reply {
                Ok(locks) => s.locks = locks,
                Err(e) => s.notice = e.to_string(),
            }
            self.dirty = true;
        }
        if let Some(result) = s.edit.as_ref().and_then(|e| match e.try_recv() {
            Ok(v) => Some(v.map_err(|e| e.to_string())),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Some(Err("Settings service disconnected".into()))
            }
            _ => None,
        }) {
            s.edit = None;
            if result.is_err() && s.side.as_deref() == Some("pending") {
                s.side = None
            }
            if let Some(undo) = s.undo.take()
                && result.is_err()
            {
                if let Err(e) = undo.restore(&self.prefs) {
                    s.notice = e.to_string();
                    self.dirty = true;
                    return;
                }
                self.chrome.config = hexface_thunar::chrome::Chrome::load(&self.prefs);
                self.input.options = hexface_thunar::view::Options::load(&self.prefs);
            }
            s.notice = result.err().unwrap_or_else(|| "Preferences saved".into());
            self.work.pane_mut().message = s.notice.clone();
            self.dirty = true
        }
        if let Some(c) = &s.channel
            && c.ready()
        {
            let values = (
                c.get_or("/compact-toolbar", false).unwrap_or(false),
                c.get_or("/previews", true).unwrap_or(true),
                hexface_thunar::chrome::Keys::load(
                    &c.get_or("/shortcuts/bindings", String::new())
                        .unwrap_or_default(),
                    &c.get_or("/shortcuts/reload", "F5".to_owned())
                        .unwrap_or_default(),
                ),
            );
            let side = c.get_or("/side-pane", String::new()).unwrap_or_default();
            if s.edit.is_none() && Some(&side) != s.side.as_ref() {
                if let Ok(mode @ 0..=2) = side.parse::<u8>()
                    && (s.side.is_some() || self.side == 1)
                {
                    self.side = mode;
                    self.side_top = 0;
                    self.follow = None;
                    self.dirty = true;
                }
                s.side = Some(side);
            }
            if values != (s.compact, s.previews, s.keys.clone()) {
                (s.compact, s.previews, s.keys) = values;
                self.dirty = true;
            }
        }
    }
    pub(super) fn finish_layout(&mut self, mut controls: Vec<Control>, width: u32) {
        let lang = &self.settings.lang;
        let ar = self.settings.locale.starts_with("ar");
        for c in &mut controls {
            let [_, _, w, h] = c.bounds;
            if c.preview.is_none() {
                if let Some((name, edge, link)) = c.artwork {
                    c.graphic = self.chrome.file_icon(name, edge, self.scale, link);
                } else if let Some(name) = c.inline_icon {
                    let size = if c.kind == native::Kind::Places {
                        22
                    } else {
                        18
                    };
                    c.graphic =
                        self.chrome
                            .raster(name, size.min(w.saturating_sub(4)).min(h), self.scale);
                }
            }
            if self.settings.rtl {
                c.bounds[0] = width.saturating_sub(c.bounds[0].saturating_add(c.bounds[2]))
            }
            // A path or bookmark can have the same name as an action.
            // Only pass application-owned messages to the catalog.
            if lang.pt {
                if c.kind == native::Kind::Tools
                    || c.kind == native::Kind::Editor
                    || c.name.ends_with("-new")
                {
                    if let Some(tip) = &mut c.tip {
                        *tip = lang.caption(tip);
                    }
                }
                if c.name.contains("tab-close-")
                    && let Some(tip) = &mut c.tip
                {
                    *tip = tip.replacen("Close tab ·", "Fechar aba ·", 1);
                }
                if !matches!(
                    c.kind,
                    native::Kind::Tabs(_)
                        | native::Kind::Editor
                        | native::Kind::Places
                        | native::Kind::Details(_)
                        | native::Kind::Icons(_)
                        | native::Kind::Compact(_)
                        | native::Kind::Status
                ) && !matches!(
                    c.cmd,
                    Cmd::Pick(..)
                        | Cmd::Completion(_)
                        | Cmd::File(Op::Action(_) | Op::Launch(_) | Op::Candidate(_) | Op::Row(_))
                ) && (!matches!(c.cmd, Cmd::Open(_)) || c.name == "go-home")
                    && !c.name.starts_with("place-")
                    && !c.name.starts_with("mark-")
                    && !c.name.starts_with("visibility-")
                    && c.name != "editor"
                    && c.name != "query"
                    && c.name != "location"
                {
                    c.label = lang.caption(&c.label);
                }
                continue;
            }
            if !ar
                || matches!(
                    c.cmd,
                    Cmd::Pick(..) | Cmd::Open(_) | Cmd::Tab(_) | Cmd::None
                )
            {
                continue;
            }
            let labels = match c.label.as_str() {
                "File" => ["Arquivo", "ملف"],
                "Back" => ["Voltar", "رجوع"],
                "Forward" => ["Avançar", "تقدم"],
                "Up" => ["Acima", "أعلى"],
                "Hidden" => ["Ocultos", "مخفي"],
                "Reload" => ["Recarregar", "تحديث"],
                "Search" => ["Buscar", "بحث"],
                "Close" => ["Fechar", "إغلاق"],
                "Copy" => ["Copiar", "نسخ"],
                "Paste" => ["Colar", "لصق"],
                "Cut" => ["Recortar", "قص"],
                "New folder" => ["Nova pasta", "مجلد جديد"],
                "Preferences" => ["Preferências", "تفضيلات"],
                "Cancel" => ["Cancelar", "إلغاء"],
                "Properties" => ["Propriedades", "خصائص"],
                _ => continue,
            };
            c.label = labels[usize::from(ar)].into();
        }
        // Layout changes insert or remove controls before the focused command.
        if let Some(old) = self.keyboard.and_then(|i| self.controls.get(i)) {
            self.keyboard = controls
                .iter()
                .position(|c| c.name == old.name && c.cmd == old.cmd)
                .or_else(|| {
                    controls
                        .iter()
                        .position(|c| c.name == old.name && c.cmd != Cmd::None)
                });
        }
        if let Some(i) = self.keyboard {
            if let Some(c) = controls.get_mut(i) {
                c.active = true;
                c.label = format!("› {}", c.label)
            } else {
                self.keyboard = None
            }
        }
        self.controls = controls;
        self.dirty = false;
    }
    pub(super) fn traverse(&mut self, key: &str, shift: bool) -> bool {
        if key != "F6" && key != "Tab" && self.keyboard.is_none() {
            return false;
        }
        match key {
            "Tab" | "F6" | "Down" | "Up" | "Left" | "Right" | "Home" | "End" => {
                let n = self.controls.len();
                if n == 0 {
                    return true;
                }
                let previous = key == "End"
                    || (shift && key != "Home")
                    || key == "Up"
                    || ((key == "Left" || key == "Right")
                        && ((key == "Left") != self.settings.rtl));
                let mut i = self
                    .keyboard
                    .filter(|_| !matches!(key, "Home" | "End"))
                    .unwrap_or(if previous { 0 } else { n - 1 });
                for _ in 0..n {
                    i = if previous {
                        (i + n - 1) % n
                    } else {
                        (i + 1) % n
                    };
                    if !matches!(self.controls[i].cmd, Cmd::None) {
                        self.keyboard = Some(i);
                        break;
                    }
                }
                self.dirty = true
            }
            "Return" | "KP_Enter" | "space" => {
                if let Some(cmd) = self
                    .keyboard
                    .take()
                    .and_then(|i| self.controls.get(i))
                    .map(|c| c.cmd.clone())
                {
                    self.handle(cmd, 0)
                }
            }
            "Escape" => {
                self.keyboard = None;
                self.dirty = true
            }
            _ => return false,
        }
        true
    }
}
