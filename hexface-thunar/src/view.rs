//! Folder-specific presentation, natural ordering and identity-based selection.
use super::*;
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    ffi::{CString, c_char, c_void},
    time::UNIX_EPOCH,
};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Details,
    Icons,
    Compact,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    Size,
    Kind,
    Modified,
}
impl Field {
    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Size => "Size",
            Self::Kind => "Type",
            Self::Modified => "Modified",
        }
    }
    pub fn value(self, e: &Entry) -> String {
        match self {
            Self::Name => display(&e.name),
            Self::Size => e
                .size
                .map(|n| format!("{n} B"))
                .unwrap_or_else(|| "—".into()),
            Self::Kind => match (e.directory, e.link) {
                (true, true) => "Folder link",
                (true, false) => "Folder",
                (_, true) => "Link",
                _ => "File",
            }
            .into(),
            Self::Modified => e
                .modified
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| utc(d.as_secs()))
                .unwrap_or_else(|| "—".into()),
        }
    }
}
// Civil date from days since the Unix epoch, using March-based years.
pub fn utc(s: u64) -> String {
    let z = s / 86400 + 719468;
    let day = z % 146097;
    let y = (day - day / 1460 + day / 36524 - day / 146096) / 365;
    let d = day - (365 * y + y / 4 - y / 100);
    let m = (5 * d + 2) / 153;
    let date = d - (153 * m + 2) / 5 + 1;
    let month = (m + 2) % 12 + 1;
    let year = z / 146097 * 400 + y + u64::from(month < 3);
    format!(
        "{year:04}-{month:02}-{date:02} {:02}:{:02}",
        s / 3600 % 24,
        s / 60 % 60
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub mode: Mode,
    pub zoom: u32,
    pub fixed_name: bool,
    pub columns: Vec<(Field, u32)>,
    pub sort: Field,
    pub descending: bool,
    pub folders_first: bool,
}
const FIELDS: [Field; 4] = [Field::Name, Field::Size, Field::Kind, Field::Modified];
impl Default for Layout {
    fn default() -> Self {
        Self {
            mode: Mode::Icons,
            zoom: 100,
            fixed_name: false,
            columns: FIELDS.into_iter().zip([260, 105, 100, 166]).collect(),
            sort: Field::Name,
            descending: false,
            folders_first: true,
        }
    }
}
impl Mode {
    fn decode(value: &Value) -> Option<Self> {
        match value.as_u64() {
            Some(0) => Some(Self::Details),
            Some(1) => Some(Self::Icons),
            Some(2) => Some(Self::Compact),
            _ => None,
        }
    }
    pub fn preferred(dir: &Path) -> Option<Self> {
        Self::decode(&read_json(&dir.join("views.json"))["default"])
    }
    pub fn set_preferred(dir: &Path, mode: Option<Self>) -> io::Result<()> {
        let file = dir.join("views.json");
        let mut db = read_json(&file);
        if !db.is_object() {
            db = json!({});
        }
        db["default"] = json!(mode.map(|v| v as u8));
        write_json(&file, &db)
    }
}
impl Layout {
    pub const MIN_ZOOM: u32 = 75;
    pub const MAX_ZOOM: u32 = 175;
    pub fn icon_edge(&self) -> u32 {
        let size = if self.mode == Mode::Icons { 56 } else { 18 };
        (size * self.zoom + 50) / 100
    }
    pub fn cell_size(&self) -> (u32, u32) {
        let icon = self.icon_edge();
        match self.mode {
            Mode::Icons => ((134 * self.zoom / 100).clamp(104, 210), icon + 94),
            Mode::Compact => (132, icon + 10),
            Mode::Details => (0, icon + 10),
        }
    }
    pub fn grid(&self, width: u32, height: u32) -> (usize, usize) {
        let (w, h) = self.cell_size();
        let cols = width.checked_div(w).unwrap_or(1).clamp(1, 32);
        let rows = (height / h).clamp(1, 64);
        (cols as usize, rows as usize)
    }
    pub fn change_sort(&mut self, f: Field) {
        self.descending = self.sort == f && !self.descending;
        self.sort = f
    }
    pub fn toggle(&mut self, f: Field) {
        if f == Field::Name {
            return;
        }
        if let Some(i) = self.columns.iter().position(|c| c.0 == f) {
            self.columns.remove(i);
        } else {
            self.columns.push((f, 128))
        }
    }
    pub fn load(dir: &Path, path: &Path) -> Self {
        let Ok(key) = uri(path) else {
            return Self::default();
        };
        let v = read_json(&dir.join("views.json"));
        let fallback = Mode::decode(&v["default"]).or_else(|| Mode::decode(&v["last"]));
        let v = &v[key];
        let field = |v: &Value| FIELDS.get(v.as_u64()? as usize).copied();
        let mut out = Self::default();
        out.mode = Mode::decode(&v["mode"]).or(fallback).unwrap_or(Mode::Icons);
        out.zoom = v["zoom"]
            .as_u64()
            .unwrap_or(100)
            .clamp(Self::MIN_ZOOM.into(), Self::MAX_ZOOM.into()) as u32;
        out.fixed_name = v["fixed_name"].as_bool().unwrap_or(false);
        out.sort = field(&v["sort"]).unwrap_or(Field::Name);
        out.folders_first = v["first"].as_bool().unwrap_or(true);
        out.descending = v["desc"].as_bool().unwrap_or(false);
        if let Some(cols) = v["columns"].as_array() {
            let mut valid = vec![];
            for col in cols {
                if let Some(f) = field(&col[0]) {
                    if !valid.iter().any(|&(k, _)| k == f) {
                        valid.push((f, col[1].as_u64().unwrap_or(120).clamp(64, 4096) as u32))
                    }
                }
            }
            if valid.iter().any(|x| x.0 == Field::Name) {
                out.columns = valid
            }
        }
        out
    }
    pub fn forget(dir: &Path, path: &Path) -> io::Result<()> {
        let file = dir.join("views.json");
        let mut db = read_json(&file);
        match db.as_object_mut().and_then(|all| all.remove(&uri(path).ok()?)) {
            Some(_) => write_json(&file, &db),
            None => Ok(()),
        }
    }
    pub fn save(&self, dir: &Path, path: &Path) -> io::Result<()> {
        let file = dir.join("views.json");
        let mut db = read_json(&file);
        if !db.is_object() {
            db = json!({});
        }
        db["last"] = json!(self.mode as u8);
        db[uri(path)?] = json!({"fixed_name":self.fixed_name,"mode":self.mode as u8,"zoom":self.zoom,"sort":self.sort as u8,"desc":self.descending,"first":self.folders_first,"columns":self.columns.iter().map(|(f,w)|[(*f as u32),*w]).collect::<Vec<_>>()});
        write_json(&file, &db)
    }
    pub fn order(&self, rows: &[Entry]) -> Vec<usize> {
        let mut indices: Vec<_> = (0..rows.len()).collect();
        let locale = Locale::current();
        indices.sort_by_cached_key(|&i| natural(&locale, &rows[i].name));
        indices.sort_by(|&a, &b| {
            let (a, b) = (&rows[a], &rows[b]);
            match self.sort {
                Field::Name => std::cmp::Ordering::Equal,
                Field::Size => a.size.cmp(&b.size),
                Field::Kind => (a.directory, a.link).cmp(&(b.directory, b.link)),
                Field::Modified => a.modified.cmp(&b.modified),
            }
        });
        if self.descending {
            indices.reverse()
        }
        if self.folders_first {
            indices.sort_by_key(|&i| Reverse(rows[i].directory))
        }
        indices
    }
}
pub(crate) fn read_json(file: &Path) -> Value {
    fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}
pub(crate) fn write_json(file: &Path, v: &Value) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = file
        .parent()
        .ok_or_else(|| io::Error::other("No preference directory"))?;
    if file.metadata().is_ok_and(|m| m.permissions().readonly()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Read-only settings",
        ));
    }
    fs::create_dir_all(dir)?;
    let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
    let mut stream = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = stream
        .write_all(&serde_json::to_vec_pretty(v)?)
        .and_then(|_| fs::rename(&tmp, file));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

// POSIX collation is isolated to the calling worker. Never change the process locale.
struct Locale(*mut c_void);
unsafe extern "C" {
    fn newlocale(mask: i32, name: *const c_char, base: *mut c_void) -> *mut c_void;
    fn freelocale(locale: *mut c_void);
    fn strxfrm_l(dst: *mut c_char, src: *const c_char, n: usize, locale: *mut c_void) -> usize;
}
impl Locale {
    fn current() -> Self {
        // Linux LC_COLLATE_MASK. Empty locale selects the user's environment.
        Self(unsafe { newlocale(1 << 3, c"".as_ptr(), std::ptr::null_mut()) })
    }
    fn key(&self, s: &str) -> Vec<u8> {
        let Ok(c) = CString::new(s) else {
            return s.as_bytes().to_vec();
        };
        if self.0.is_null() {
            return s.as_bytes().to_vec();
        }
        let mut bytes = vec![0u8; s.len() * 4 + 16];
        loop {
            // SAFETY: the locale is owned until Drop and the destination has exactly n writable bytes.
            let n =
                unsafe { strxfrm_l(bytes.as_mut_ptr().cast(), c.as_ptr(), bytes.len(), self.0) };
            if n < bytes.len() {
                bytes.truncate(n);
                return bytes;
            }
            if n > 65536 {
                return s.as_bytes().to_vec();
            }
            bytes.resize(n + 1, 0);
        }
    }
}
impl Drop for Locale {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { freelocale(self.0) }
        }
    }
}
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Digits(usize, String),
    Text(Vec<u8>),
}
fn natural(locale: &Locale, name: &OsStr) -> Vec<Part> {
    let text = name.to_string_lossy().to_lowercase();
    let mut s = text.as_str();
    let mut parts = vec![];
    while !s.is_empty() {
        let digit = s.as_bytes()[0].is_ascii_digit();
        let n = s
            .bytes()
            .take_while(|b| b.is_ascii_digit() == digit)
            .count();
        let piece = &s[..n];
        parts.push(if digit {
            let d = piece.trim_start_matches('0');
            Part::Digits(d.len(), d.into())
        } else {
            Part::Text(locale.key(piece))
        });
        s = &s[n..];
    }
    parts
}

#[derive(Default, Debug, Clone)]
pub struct Selection {
    pub names: HashSet<OsString>,
    pub focus: Option<OsString>,
    pub anchor: Option<OsString>,
}
impl Selection {
    pub fn pick(
        &mut self,
        rows: &[Entry],
        order: &[usize],
        index: usize,
        extend: bool,
        toggle: bool,
    ) {
        let Some(&i) = order.get(index) else { return };
        let name = rows[i].name.clone();
        if !toggle {
            self.names.clear()
        }
        if extend {
            let start = order
                .iter()
                .position(|&j| Some(&rows[j].name) == self.anchor.as_ref())
                .unwrap_or(index);
            for &j in &order[start.min(index)..=start.max(index)] {
                self.names.insert(rows[j].name.clone());
            }
        } else {
            if !self.names.insert(name.clone()) {
                self.names.remove(&name);
            }
            self.anchor = Some(name.clone());
        }
        self.focus = Some(name)
    }
    pub fn pattern(&mut self, rows: &[Entry], pattern: &str) {
        self.names = rows
            .iter()
            .filter(|e| matches_pattern(pattern, &e.name.to_string_lossy()))
            .map(|e| e.name.clone())
            .collect();
        self.focus = rows
            .iter()
            .find(|e| self.names.contains(&e.name))
            .map(|e| e.name.clone());
        self.anchor = self.focus.clone()
    }
    pub fn invert(&mut self, rows: &[Entry]) {
        self.names = rows
            .iter()
            .filter(|r| !self.names.contains(&r.name))
            .map(|e| e.name.clone())
            .collect()
    }
    pub fn reconcile(&mut self, old: &[Entry], new: &[Entry]) {
        let by_name: HashMap<_, _> = new.iter().map(|e| (&e.name, e.identity)).collect();
        let mut moved = HashMap::new();
        for item in new {
            if let Some(id) = item.identity {
                moved
                    .entry(id)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(&item.name));
            }
        }
        let mut map = HashMap::new();
        for entry in old {
            let name = &entry.name;
            if by_name.get(name) == Some(&entry.identity) {
                map.insert(name, name);
            } else if let Some(Some(next)) = entry.identity.and_then(|id| moved.get(&id)) {
                map.insert(name, *next);
            }
        }
        self.names = self
            .names
            .iter()
            .filter_map(|n| map.get(n).map(|s| (*s).clone()))
            .collect();
        self.focus = self
            .focus
            .as_ref()
            .and_then(|f| map.get(f))
            .map(|s| (*s).clone())
            .or_else(|| {
                new.iter()
                    .find(|e| self.names.contains(&e.name))
                    .map(|e| e.name.clone())
            });
        self.anchor = self
            .anchor
            .as_ref()
            .and_then(|f| map.get(f))
            .map(|s| (*s).clone())
            .or_else(|| self.focus.clone());
    }
}
pub(crate) fn matches_pattern(pattern: &str, s: &str) -> bool {
    let p: Vec<_> = pattern.chars().collect();
    let t: Vec<_> = s.chars().collect();
    let (mut i, mut j, mut star) = (0, 0, None);
    while i < t.len() {
        if p.get(j) == Some(&'*') {
            star = Some((i, j));
            j += 1
        } else if p.get(j) == Some(&'?') || p.get(j) == t.get(i) {
            i += 1;
            j += 1
        } else if let Some((k, pos)) = star {
            i = k + 1;
            star = Some((i, pos));
            j = pos + 1
        } else {
            return false;
        }
    }
    p[j..].iter().all(|c| *c == '*')
}

/// Preserve the original folder-open/file-select policy until the user chooses
/// one activation policy for both kinds of item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    Browse,
    Double,
    Single,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub middle_tab: bool,
    pub close_middle: bool,
    pub activate_tab: bool,
    pub binary: bool,
    pub click: Click,
    pub hover: bool,
    pub preview: bool,
    pub width: u32,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            click: Click::Single,
            hover: false,
            preview: false,
            width: 236,
            middle_tab: false,
            close_middle: true,
            activate_tab: true,
            binary: true,
        }
    }
}
impl Options {
    pub fn load(dir: &Path) -> Self {
        let v = read_json(&dir.join("interaction.json"));
        let defaults = Self::default();
        Self {
            middle_tab: v["middle_tab"].as_bool().unwrap_or(defaults.middle_tab),
            close_middle: v["close_middle"].as_bool().unwrap_or(defaults.close_middle),
            activate_tab: v["activate_tab"].as_bool().unwrap_or(defaults.activate_tab),
            binary: v["binary"].as_bool().unwrap_or(defaults.binary),
            click: match v["click"].as_str() {
                Some("single") => Click::Single,
                Some("double") => Click::Double,
                Some("browse") => Click::Browse,
                _ => defaults.click,
            },
            hover: v["hover"].as_bool().unwrap_or(defaults.hover),
            preview: v["preview"].as_bool().unwrap_or(defaults.preview),
            width: v["width"]
                .as_u64()
                .map_or(defaults.width, |n| n.clamp(110, 560) as u32),
        }
    }
    pub fn save(self, dir: &Path) -> io::Result<()> {
        let click = match self.click {
            Click::Single => "single",
            Click::Double => "double",
            Click::Browse => "browse",
        };
        let path = dir.join("interaction.json");
        let mut data = read_json(&path);
        if !data.is_object() {
            data = json!({});
        }
        data["click"] = json!(click);
        data["hover"] = json!(self.hover);
        data["preview"] = json!(self.preview);
        data["width"] = json!(self.width);
        data["middle_tab"] = json!(self.middle_tab);
        data["close_middle"] = json!(self.close_middle);
        data["activate_tab"] = json!(self.activate_tab);
        data["binary"] = json!(self.binary);
        write_json(&path, &data)
    }
    pub fn caption(self) -> &'static str {
        match self.click {
            Click::Single => "Open with one click",
            Click::Double => "Open with double-click",
            Click::Browse => "Single-click folders only",
        }
    }
}
