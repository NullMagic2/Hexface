//! The shared channel owns writes, locks and change notifications.
use super::*;
use crate::xfconf::{Channel, EditResult};
pub(super) struct Settings {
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
        }
    }
}
impl Settings {
    pub fn sidebar_label(&self, s: &str) -> String {
        if !self.locale.starts_with("pt") {
            return s.to_owned();
        }
        match s {
            "Computer" => "Computador",
            "Places" => "Locais",
            "Devices" => "Dispositivos",
            "Network" => "Rede",
            "File system" => "Sistema de arquivos",
            "Browse Network" => "Navegar na rede",
            "Connect to server…" => "Conectar ao servidor…",
            "Recent" => "Recentes",
            "Trash" => "Lixeira",
            "Desktop" => "Área de trabalho",
            "Documents" => "Documentos",
            "Pictures" => "Imagens",
            "Music" => "Músicas",
            "Videos" => "Vídeos",
            _ => s,
        }
        .to_owned()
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
            .filter(|path| c.is_locked(path).unwrap_or(true))
            .map(str::to_owned)
            .collect())
        })
        .ok()
    }
    pub fn locked(&self, key: &str) -> bool {
        self.locks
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
            if Some(&side) != s.side.as_ref() {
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
        let pt = self.settings.locale.starts_with("pt");
        let ar = self.settings.locale.starts_with("ar");
        for c in &mut controls {
            let [_, _, w, h] = c.bounds;
            if c.preview.is_none() {
                let raster = if let Some(folder) = c.icon {
                    Some((
                        if folder { "folder" } else { "text-x-generic" },
                        h.saturating_sub(44).clamp(18, 84),
                    ))
                } else {
                    c.inline_icon.map(|name| {
                        (
                            name,
                            if c.kind == native::Kind::Places {
                                22
                            } else {
                                18
                            },
                        )
                    })
                };
                if let Some((name, size)) = raster {
                    // CellRendererPixbuf measures its source in logical pixels.
                    // Image, used by the other controls, takes an explicit logical size.
                    let scale = match c.kind {
                        native::Kind::Details(_)
                        | native::Kind::Compact(_)
                        | native::Kind::Icons(_) => 120,
                        _ => self.scale,
                    };
                    c.graphic =
                        self.chrome
                            .raster(name, size.min(w.saturating_sub(4)).min(h), scale)
                }
            }
            if self.settings.rtl {
                c.bounds[0] = width.saturating_sub(c.bounds[0].saturating_add(c.bounds[2]))
            }
            if !(pt || ar)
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
