//! The shared channel owns writes, locks and change notifications.
use super::*;
use crate::xfconf::{Channel, EditResult};
pub(super) struct Settings {
    channel: Option<Channel>,
    edit: Option<EditResult>,
    pub compact: bool,
    pub previews: bool,
    pub shortcut: String,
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
            shortcut: "F5".into(),
            rtl: matches!(
                locale.split(['_', '.', '-']).next(),
                Some("ar" | "he" | "fa" | "ur")
            ),
            locale,
        }
    }
}
impl Settings {
    pub fn write(&mut self, key: &str, value: &str) -> io::Result<()> {
        if self.edit.is_some() {
            return Err(io::Error::other("Wait for the previous setting to finish"));
        }
        let channel = self
            .channel
            .as_ref()
            .ok_or_else(|| io::Error::other("Settings service unavailable"))?;
        self.edit = Some(
            match key {
                "/shortcuts/reload"
                    if matches!(
                        value,
                        "F4" | "F5" | "F7" | "F8" | "F9" | "F10" | "F11" | "F12"
                    ) =>
                {
                    channel.set(key, value.to_owned())
                }
                "/compact-toolbar" | "/previews" => channel.set(key, value == "true"),
                _ => return Err(io::Error::other("Choose F4, F5 or F7 through F12")),
            }
            .map_err(|e| io::Error::other(e.to_string()))?,
        );
        Ok(())
    }
}
impl View {
    pub(super) fn poll_settings(&mut self) {
        let s = &mut self.settings;
        if let Some(result) = s.edit.as_ref().and_then(|e| match e.try_recv() {
            Ok(v) => Some(v.map_err(|e| e.to_string())),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Some(Err("Settings service disconnected".into()))
            }
            _ => None,
        }) {
            s.edit = None;
            self.work.pane_mut().message =
                result.err().unwrap_or_else(|| "Preferences saved".into());
            self.dirty = true
        }
        if let Some(c) = &s.channel
            && c.ready()
        {
            let values = (
                c.get_or("/compact-toolbar", false).unwrap_or(false),
                c.get_or("/previews", true).unwrap_or(true),
                c.get_or("/shortcuts/reload", "F5".to_owned())
                    .unwrap_or_else(|_| "F5".into()),
            );
            if values != (s.compact, s.previews, s.shortcut.clone()) {
                (s.compact, s.previews, s.shortcut) = values;
                self.dirty = true;
            }
        }
    }
    pub(super) fn finish_layout(&mut self, mut controls: Vec<Control>, width: u32) {
        let pt = self.settings.locale.starts_with("pt");
        let ar = self.settings.locale.starts_with("ar");
        for c in &mut controls {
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
