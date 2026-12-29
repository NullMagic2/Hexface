//! Shared bounded desktop input policy and source accelerator paths. No operation executes here.
use crate::accelerator::{AcceleratorKey, AcceleratorMap, AcceleratorPolicy};
use serde_json::json;
use std::{collections::BTreeMap, io};
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Action {
    Open,
    Close,
    PrimaryMenu,
    SecondaryMenu,
    Reload,
    Arrange,
    Next,
    SelectAll,
    Clear,
    Toggle,
    HomeFolder,
    ShowHidden,
    Properties,
    CreateFolder,
    CreateDocument,
    Rename,
    Cut,
    Copy,
    Paste,
    Trash,
    Delete,
    /// Deletes for good after a question of this session.
    Erase,
    OpenWith,
    SetDefaultApp,
    Reveal,
}
impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Close => "close",
            Self::PrimaryMenu => "primary-menu",
            Self::SecondaryMenu => "secondary-menu",
            Self::Reload => "reload",
            Self::Arrange => "arrange",
            Self::Next => "next",
            Self::SelectAll => "select-all",
            Self::Clear => "clear",
            Self::Toggle => "toggle",
            Self::HomeFolder => "open-home",
            Self::ShowHidden => "show-hidden",
            Self::Properties => "properties",
            Self::CreateFolder => "create-folder",
            Self::CreateDocument => "create-document",
            Self::Rename => "rename",
            Self::Cut => "cut",
            Self::Copy => "copy",
            Self::Paste => "paste",
            Self::Trash => "trash",
            Self::Delete => "delete",
            Self::Erase => "erase",
            Self::OpenWith => "open-with",
            Self::SetDefaultApp => "set-default-app",
            Self::Reveal => "reveal",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Next,
    Previous,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Action(Action),
    Move(Direction),
}
#[derive(Clone, Debug)]
pub struct Binding {
    pub scope: u8,
    pub path: String,
    pub action: Action,
    pub key: AcceleratorKey,
}
pub struct Registry {
    map: AcceleratorMap,
    paths: Vec<(u8, String, Action)>,
    policy: AcceleratorPolicy,
}
impl Registry {
    pub fn new(bytes: Option<&[u8]>) -> io::Result<Self> {
        let policy = AcceleratorPolicy::default();
        let map = AcceleratorMap::new(policy.clone());
        let mut paths = vec![];
        let entries: [(u8, &str, &str, Action); 36] = [
            (0, "XfceDesktop/reload", "<Primary>r", Action::Reload),
            (0, "XfceDesktop/reload-1", "F5", Action::Reload),
            (0, "XfceDesktop/reload-2", "Reload", Action::Reload),
            (
                0,
                "XfceDesktop/primary-menu",
                "<Shift>F10",
                Action::PrimaryMenu,
            ),
            (0, "XfceDesktop/primary-menu-2", "Menu", Action::PrimaryMenu),
            (
                0,
                "XfceDesktop/secondary-menu",
                "<Primary><Shift>F10",
                Action::SecondaryMenu,
            ),
            (
                0,
                "XfceDesktop/secondary-menu-2",
                "<Primary>Menu",
                Action::SecondaryMenu,
            ),
            (0, "XfceDesktop/next-background", "", Action::Next),
            (3, "XfdesktopIconView/activate", "space", Action::Open),
            (3, "XfdesktopIconView/activate-2", "KP_Space", Action::Open),
            (3, "XfdesktopIconView/activate-3", "Return", Action::Open),
            (3, "XfdesktopIconView/activate-4", "ISO_Enter", Action::Open),
            (3, "XfdesktopIconView/activate-5", "KP_Enter", Action::Open),
            (
                3,
                "XfdesktopIconView/toggle-cursor",
                "<Primary>space",
                Action::Toggle,
            ),
            (
                3,
                "XfdesktopIconView/toggle-cursor-2",
                "<Primary>KP_Space",
                Action::Toggle,
            ),
            (
                3,
                "XfdesktopIconView/select-all",
                "<Primary>a",
                Action::SelectAll,
            ),
            (3, "XfdesktopIconView/unselect-all", "Escape", Action::Clear),
            (3, "XfdesktopIconView/arrange-icons", "", Action::Arrange),
            (
                1,
                "XfdesktopWindowIconManager/unminimize",
                "<Primary>O",
                Action::Open,
            ),
            (
                1,
                "XfdesktopWindowIconManager/close",
                "<Primary>C",
                Action::Close,
            ),
            (
                2,
                "XfdesktopFileIconManager/create-folder",
                "<Primary><Shift>n",
                Action::CreateFolder,
            ),
            (
                2,
                "XfdesktopFileIconManager/create-document",
                "",
                Action::CreateDocument,
            ),
            (
                2,
                "XfdesktopFileIconManager/open",
                "<Primary>o",
                Action::Open,
            ),
            (
                2,
                "XfdesktopFileIconManager/open-with-other",
                "",
                Action::OpenWith,
            ),
            (
                2,
                "XfdesktopFileIconManager/open-home",
                "<Alt>Home",
                Action::HomeFolder,
            ),
            (2, "XfdesktopFileIconManager/rename", "F2", Action::Rename),
            (2, "XfdesktopFileIconManager/cut", "<Primary>x", Action::Cut),
            (
                2,
                "XfdesktopFileIconManager/copy",
                "<Primary>c",
                Action::Copy,
            ),
            (
                2,
                "XfdesktopFileIconManager/copy-2",
                "<Primary>Insert",
                Action::Copy,
            ),
            (
                2,
                "XfdesktopFileIconManager/paste",
                "<Primary>v",
                Action::Paste,
            ),
            (
                2,
                "XfdesktopFileIconManager/paste-2",
                "<Shift>Insert",
                Action::Paste,
            ),
            (2, "XfdesktopFileIconManager/trash", "Delete", Action::Trash),
            (
                2,
                "XfdesktopFileIconManager/trash-2",
                "KP_Delete",
                Action::Trash,
            ),
            (
                2,
                "XfdesktopFileIconManager/delete",
                "<Shift>Delete",
                Action::Erase,
            ),
            (
                2,
                "XfdesktopFileIconManager/delete-2",
                "<Shift>KP_Delete",
                Action::Erase,
            ),
            (
                2,
                "XfdesktopFileIconManager/toggle-show-hidden",
                "<Primary>h",
                Action::ShowHidden,
            ),
        ];
        for (mode, path, key, action) in entries.into_iter().chain([
            (
                2,
                "XfdesktopFileIconManager/properties",
                "<Alt>Return",
                Action::Properties,
            ),
            (
                2,
                "XfdesktopFileIconManager/properties-2",
                "<Alt>ISO_Enter",
                Action::Properties,
            ),
            (
                2,
                "XfdesktopFileIconManager/properties-3",
                "<Alt>KP_Enter",
                Action::Properties,
            ),
            (2, "XfdesktopFileIconManager/cut-2", "", Action::Cut),
            (2, "XfdesktopFileIconManager/trash-3", "", Action::Trash),
            (2, "XfdesktopFileIconManager/delete-3", "", Action::Delete),
        ]) {
            let path = format!("<Actions>/{path}");
            let key = policy
                .parse(key)
                .map_err(|e| io::Error::other(format!("{e:?}")))?;
            map.add_entry(&path, key).map_err(io::Error::other)?;
            paths.push((mode, path, action));
        }
        if let Some(bytes) = bytes {
            if bytes.len() > 256 * 1024 || bytes.contains(&0) {
                return Err(io::Error::other("Accelerator file bound"));
            }
            std::str::from_utf8(bytes).map_err(io::Error::other)?;
            map.load_fd(&mut io::Cursor::new(bytes))
                .map_err(io::Error::other)?;
        }
        Ok(Self { map, paths, policy })
    }
    pub fn all_entries(&self) -> Vec<(String, AcceleratorKey)> {
        let mut entries = vec![];
        self.map
            .foreach_unfiltered(|e| entries.push((e.path.clone(), e.key)));
        entries
    }
    pub fn bindings(&self) -> Vec<Binding> {
        self.paths
            .iter()
            .filter_map(|(scope, path, action)| {
                self.map.lookup_entry(path).ok().flatten().map(|e| Binding {
                    scope: *scope,
                    path: path.clone(),
                    action: *action,
                    key: e.key,
                })
            })
            .collect()
    }
    pub fn resolve(&self, mode: u8, keyval: u32, state: u32) -> Option<Key> {
        let mods = state & self.policy.get_default_mod_mask();
        let normalized = crate::keysym::keyval_case(keyval).lower;
        let key = AcceleratorKey {
            keyval: normalized,
            modifiers: mods,
        };
        for (scope, path, action) in &self.paths {
            if (*scope == 0 || *scope == mode || (*scope == 3 && mode != 0))
                && self
                    .map
                    .lookup_entry(path)
                    .ok()
                    .flatten()
                    .is_some_and(|v| v.key.keyval != 0 && v.key == key)
            {
                return Some(Key::Action(*action));
            }
        }
        if mode == 0 || mods & !(1 | 4) != 0 {
            return None;
        }
        let direction = match normalized {
            0xff09 | 0xfe20 if mods & 4 == 0 => {
                if mods & 1 != 0 || normalized == 0xfe20 {
                    Direction::Previous
                } else {
                    Direction::Next
                }
            }
            0xff51 | 0xff96 => Direction::Left,
            0xff53 | 0xff98 => Direction::Right,
            0xff52 | 0xff97 => Direction::Up,
            0xff54 | 0xff99 => Direction::Down,
            0xff50 | 0xff95 => Direction::Home,
            0xff57 | 0xff9c => Direction::End,
            0x70 if mods & 4 != 0 => Direction::Up,
            0x6e if mods & 4 != 0 => Direction::Down,
            _ => return None,
        };
        Some(Key::Move(direction))
    }
}
#[derive(Clone, Copy, Default)]
pub struct Capabilities {
    pub file_open: bool,
    pub file_reveal: bool,
    pub file_operations: bool,
    pub file_properties_multi: bool,
    pub creation: bool,
    pub clipboard: bool,
    pub paste: bool,
    pub windows: bool,
}
pub fn available(action: Action, mode: u8, count: usize, caps: Capabilities) -> bool {
    match action {
        Action::Reload | Action::PrimaryMenu | Action::SecondaryMenu | Action::Next => true,
        Action::Arrange => mode != 0,
        Action::SelectAll | Action::Clear | Action::Toggle => mode != 0,
        Action::Open => count > 0 && ((mode == 1 && caps.windows) || (mode == 2 && caps.file_open)),
        Action::Close => count > 0 && mode == 1 && caps.windows,
        Action::HomeFolder => mode == 2 && caps.file_open,
        Action::Reveal => mode == 2 && count > 0 && caps.file_reveal,
        Action::Properties => {
            mode == 2
                && count > 0
                && ((count == 1 && caps.file_operations) || caps.file_properties_multi)
        }
        Action::OpenWith => mode == 2 && count == 1 && caps.file_operations,
        Action::SetDefaultApp => mode == 2 && count == 1 && caps.file_operations,
        Action::Rename => mode == 2 && count > 0 && caps.file_operations,
        Action::CreateFolder | Action::CreateDocument => mode == 2 && caps.creation,
        Action::Copy | Action::Cut => mode == 2 && count > 0 && caps.clipboard,
        Action::Paste => mode == 2 && caps.paste,
        Action::Trash | Action::Delete | Action::Erase => mode == 2 && count > 0 && caps.file_operations,
        Action::ShowHidden => mode == 2,
    }
}
#[derive(Default)]
pub struct Search {
    query: String,
    due: u64,
}
impl Search {
    pub fn clear(&mut self) {
        self.query.clear();
        self.due = 0;
    }
    pub fn expire(&mut self, now: u64) {
        if self.due <= now {
            self.clear();
        }
    }
    pub fn commit(
        &mut self,
        text: &str,
        now: u64,
        labels: &[(String, String)],
    ) -> Result<Option<String>, String> {
        self.expire(now);
        if text.is_empty()
            || text.chars().any(char::is_control)
            || self.query.chars().count() + text.chars().count() > 128
            || self.query.len() + text.len() > 512
        {
            return Err("Type-ahead input bound".into());
        }
        self.query.extend(text.chars().flat_map(char::to_lowercase));
        self.due = now.saturating_add(1500);
        Ok(labels
            .iter()
            .find(|(_, name)| {
                name.chars()
                    .flat_map(char::to_lowercase)
                    .collect::<String>()
                    .starts_with(&self.query)
            })
            .map(|(id, _)| id.clone()))
    }
    pub fn status(&self) -> serde_json::Value {
        json!({"query":self.query,"expires_ms":self.due})
    }
}
#[derive(Default)]
pub struct Activation {
    first: Option<(String, u64)>,
    last: Option<(Vec<String>, u32)>,
}
impl Activation {
    pub fn cancel(&mut self) {
        self.first = None;
    }
    pub fn release(
        &mut self,
        single: bool,
        count: u32,
        id: &str,
        ids: Vec<String>,
        epoch: u64,
        time: u32,
    ) -> Option<Vec<String>> {
        if count == 1 {
            self.first = Some((id.into(), epoch));
        }
        let accepted = if single {
            count == 1
        } else {
            count == 2 && self.first.as_ref() == Some(&(id.into(), epoch))
        };
        if !accepted || ids.is_empty() || ids.len() > 1024 {
            return None;
        }
        if self
            .last
            .as_ref()
            .is_some_and(|(old, at)| old == &ids && time.wrapping_sub(*at) < 400)
        {
            return None;
        }
        self.last = Some((ids.clone(), time));
        Some(ids)
    }
}
#[derive(Clone, Debug)]
pub struct Intent {
    pub action: Action,
    pub ids: Vec<String>,
    pub point: [i32; 2],
    pub time: u32,
    pub epoch: u64,
}
pub fn menu_actions(
    mode: u8,
    selected: usize,
    caps: Capabilities,
) -> Vec<(Action, &'static str, bool)> {
    let items = if mode == 1 && selected > 0 {
        vec![
            (Action::Open, "Restore window"),
            (Action::Close, "Close window"),
        ]
    } else if mode == 2 && selected > 0 {
        vec![
            (Action::Open, "Open"),
            (Action::Reveal, "Show in File Manager"),
            (Action::OpenWith, "Open with another application"),
            (Action::SetDefaultApp, "Set Default Application..."),
            (Action::Cut, "Cut"),
            (Action::Copy, "Copy"),
            (Action::Paste, "Paste Into Folder"),
            (Action::Rename, "Rename"),
            (Action::Trash, "Move to Trash…"),
            (Action::Delete, "Delete…"),
            (Action::Properties, "Properties"),
        ]
    } else {
        vec![
            (Action::CreateFolder, "Create folder"),
            (Action::Paste, "Paste"),
            (Action::Arrange, "Arrange desktop icons"),
            (Action::Next, "Next background"),
            (Action::Reload, "Reload desktop"),
        ]
    };
    items
        .into_iter()
        .map(|(a, label)| (a, label, available(a, mode, selected, caps)))
        .collect()
}
pub fn capabilities_json(mode: u8, count: usize, caps: Capabilities) -> serde_json::Value {
    let mut map = BTreeMap::new();
    for a in [
        Action::Open,
        Action::Close,
        Action::HomeFolder,
        Action::Reveal,
        Action::OpenWith,
        Action::SetDefaultApp,
        Action::Properties,
        Action::CreateFolder,
        Action::CreateDocument,
        Action::Rename,
        Action::Cut,
        Action::Copy,
        Action::Paste,
        Action::Trash,
        Action::Delete,
        Action::ShowHidden,
    ] {
        map.insert(a.name(), available(a, mode, count, caps));
    }
    json!(map)
}
