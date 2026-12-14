//! Literal command-line paths and versioned session snapshots.
use super::*;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    os::unix::ffi::{OsStrExt, OsStringExt},
};

/// Logical client coordinates. If a monitor went away, keep the whole
/// window reachable on the first remaining output, including negative origins.
pub fn fit_window(
    origin: Option<[i32; 2]>,
    mut size: [u32; 2],
    areas: &[[i32; 4]],
) -> (Option<[i32; 2]>, [u32; 2]) {
    let valid = || areas.iter().filter(|a| a[2] > 0 && a[3] > 0);
    let Some(area) = origin
        .and_then(|p| {
            valid().find(|a| (0..2).all(|i| p[i] >= a[i] && p[i] < a[i].saturating_add(a[i + 2])))
        })
        .or_else(|| valid().next())
    else {
        return (origin, size);
    };
    for i in 0..2 {
        size[i] = size[i].min(area[i + 2] as u32);
    }
    (
        origin.map(|p| {
            [0, 1].map(|i| {
                p[i].clamp(
                    area[i],
                    area[i].saturating_add(area[i + 2] - size[i] as i32),
                )
            })
        }),
        size,
    )
}

use workspace::{Pane, Resume, Tab, Workspace};

#[derive(Default, Debug)]
pub struct Options {
    pub paths: Vec<PathBuf>,
    pub warnings: Vec<String>,
    pub host: Vec<String>,
    pub hidden: bool,
    pub list: bool,
    pub independent: bool,
    pub manager: bool,
    pub window: bool,
    pub quit: bool,
    pub daemon: bool,
    pub bulk: bool,
    pub restore: bool,
    pub save: bool,
    pub help: bool,
    pub version: bool,
    pub client_id: String,
}
impl Options {
    pub fn parse(cwd: &Path, mut args: impl Iterator<Item = OsString>) -> io::Result<Self> {
        let mut o = Self::default();
        let mut flags = true;
        while let Some(arg) = args.next() {
            if flags && let Some(key) = arg.to_str().filter(|s| s.starts_with('-')) {
                match key {
                    "--" => flags = false,
                    "-h" | "--help" => o.help = true,
                    "-V" | "--version" => o.version = true,
                    "--standalone" => o.independent = true,
                    "--file-manager" => o.manager = true,
                    "--daemon" => o.daemon = true,
                    "-q" | "--quit" => o.quit = true,
                    "-B" | "--bulk-rename" => o.bulk = true,
                    "-w" | "--window" => o.window = true,
                    "--show-hidden" => o.hidden = true,
                    "--list" => o.list = true,
                    "--restore" => o.restore = true,
                    "--save-session" => o.save = true,
                    "--duration" | "--status-file" | "--display" | "--sm-client-id" => {
                        let v = args
                            .next()
                            .and_then(|s| s.into_string().ok())
                            .ok_or_else(|| io::Error::other(format!("Missing value for {key}")))?;
                        if key == "--sm-client-id" {
                            o.client_id = v
                        } else {
                            o.host.extend([key.into(), v])
                        }
                    }
                    _ if key.starts_with("--sm-client-id=") => o.client_id = key[15..].into(),
                    _ => o.warnings.push(format!("Unknown option {key}")),
                }
                continue;
            }
            match local_path(cwd, &arg).and_then(|p| {
                p.symlink_metadata()?;
                Ok(p)
            }) {
                Ok(p) => o.paths.push(p),
                Err(e) => o.warnings.push(format!("{} — {e}", display(&arg))),
            }
        }
        if o.paths.len() > 256 {
            return Err(io::Error::other("At most 256 locations per invocation"));
        }
        if o.paths.is_empty() && !o.warnings.is_empty() {
            return Err(io::Error::other(o.warnings.join("\n")));
        }
        if o.bulk && o.paths.is_empty() && !o.help && !o.version {
            return Err(io::Error::other("--bulk-rename requires at least one item"));
        }
        if o.paths.is_empty() && !(o.daemon || o.quit || o.save || o.restore) {
            o.paths.push(cwd.into())
        }
        if o.list && o.paths.len() != 1 {
            return Err(io::Error::other("--list requires one folder"));
        }
        if (o.quit || o.save)
            && (o.independent || o.daemon || !o.paths.is_empty() || o.restore || o.quit == o.save)
        {
            return Err(io::Error::other("Use --quit or --save-session alone"));
        }
        if o.independent && (o.manager || o.daemon) {
            return Err(io::Error::other("Standalone windows do not own services"));
        }
        Ok(o)
    }
}
#[derive(Clone, Debug, Default)]
pub struct Request {
    pub action: String,
    pub paths: Vec<PathBuf>,
    pub destination: Option<PathBuf>,
    pub token: String,
    pub hidden: bool,
    pub window: bool,
}
impl Request {
    pub fn groups(&self) -> io::Result<Vec<(PathBuf, Vec<OsString>)>> {
        let mut result: Vec<(PathBuf, Vec<OsString>)> = vec![];
        for p in &self.paths {
            if matches!(self.action.as_str(), "folders" | "open") && p.is_dir() {
                result.push((p.clone(), vec![]));
                continue;
            }
            let parent = p
                .parent()
                .ok_or_else(|| io::Error::other("No parent folder"))?;
            let name = p
                .file_name()
                .ok_or_else(|| io::Error::other("Invalid item"))?;
            if let Some(group) = result.iter_mut().find(|(dir, _)| dir == parent) {
                group.1.push(name.into())
            } else {
                result.push((parent.into(), vec![name.into()]))
            }
        }
        Ok(result)
    }
}
pub fn snapshot(w: &Workspace, size: [u32; 2], sidebar: usize) -> io::Result<Value> {
    let mut tabs = vec![];
    for t in &w.tabs {
        let mut panes = vec![];
        for p in &t.panes {
            // Inactive tabs may still be waiting for their first directory read
            // when a second save is requested.
            let (top, left, first, mode, remote) = if let Some(saved) = &p.resume {
                (
                    saved.top,
                    saved.left,
                    saved.first.as_deref(),
                    saved.mode,
                    saved.remote.as_ref(),
                )
            } else {
                let top = if p.query.is_some() { 0 } else { p.top };
                let first = p
                    .order
                    .get(top)
                    .and_then(|i| p.rows().get(*i))
                    .map(|e| e.name.as_os_str());
                (
                    top,
                    p.left,
                    first,
                    p.layout.mode,
                    p.remote().map(|f| &f.address),
                )
            };
            panes.push(json!({
                "uri":uri(&p.path)?, "hidden":p.hidden, "trash":p.in_trash(),
                "remote":remote, "top":top, "left":left,
                "first":first.map(OsStr::as_bytes), "mode":format!("{mode:?}")
            }))
        }
        tabs.push(json!({"active":t.active,"panes":panes}))
    }
    Ok(json!({"size":size,"sidebar":sidebar,"active":w.active,"tabs":tabs}))
}
// Preserve the existing primary-tab shape for older session consumers. The
// visible right page lives beside the left page. Its background tabs follow
// the primary tabs, so the shared 128-pane restore limit covers both notebooks.
pub fn snapshot_books(
    left: &Workspace,
    right: Option<&Workspace>,
    focused: usize,
    ratio: u32,
    size: [u32; 2],
    sidebar: usize,
) -> io::Result<Value> {
    let mut result = snapshot(left, size, sidebar)?;
    if let Some(right) = right {
        let active = left.active;
        let mut extra = snapshot(right, size, sidebar)?;
        let bad = || io::Error::other("Invalid split notebook");
        let pages = extra["tabs"]
            .as_array_mut()
            .filter(|a| right.active < a.len())
            .ok_or_else(bad)?;
        let mut visible = pages.remove(right.active);
        let pane = visible["panes"]
            .as_array_mut()
            .and_then(|a| a.pop())
            .ok_or_else(bad)?;
        result["tabs"][active]["panes"]
            .as_array_mut()
            .ok_or_else(bad)?
            .push(pane);
        result["tabs"][active]["active"] = json!(focused);
        result["notebooks"] = json!({"left":left.tabs.len(),"selected":right.active,"ratio":ratio});
        result["tabs"].as_array_mut().ok_or_else(bad)?.append(pages);
    }
    Ok(result)
}
pub fn save(dir: &Path, windows: &BTreeMap<u64, Value>) -> io::Result<()> {
    if windows.is_empty() {
        return Err(io::Error::other("No open windows"));
    }
    // Preserve the last good session if this one would exceed restore limits.
    let panes = windows
        .values()
        .flat_map(|w| w["tabs"].as_array().into_iter().flatten())
        .map(|tab| tab["panes"].as_array().map_or(0, Vec::len))
        .sum::<usize>();
    if windows.len() > 32 || panes > 128 {
        return Err(io::Error::other("Session exceeds 32 windows or 128 panes"));
    }
    let data = json!({"version":1,"windows":windows.values().collect::<Vec<_>>()});
    if serde_json::to_vec_pretty(&data)?.len() > 1024 * 1024 {
        return Err(io::Error::other("Session too large"));
    }
    crate::view::write_json(&dir.join("session.json"), &data)
}
pub struct Saved {
    pub work: Workspace,
    pub right: Option<Workspace>,
    pub focus: usize,
    pub ratio: u32,
    pub size: [u32; 2],
    pub sidebar: usize,
    pub sidebar_width: Option<u32>,
    pub origin: Option<[i32; 2]>,
}
pub fn restore(dir: &Path) -> io::Result<Vec<Saved>> {
    let file = dir.join("session.json");
    if file.metadata()?.len() > 1024 * 1024 {
        return Err(io::Error::other("Session too large"));
    }
    let data: Value = serde_json::from_slice(&fs::read(file)?)?;
    let bad = || io::Error::other("Invalid Thunar session");
    if data["version"] != 1 {
        return Err(bad());
    }
    let mut windows = vec![];
    let mut count = 0;
    for w in data["windows"]
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= 32)
        .ok_or_else(bad)?
    {
        let mut tabs = vec![];
        for t in w["tabs"]
            .as_array()
            .filter(|a| !a.is_empty())
            .ok_or_else(bad)?
        {
            let mut panes = vec![];
            for p in t["panes"]
                .as_array()
                .filter(|a| !a.is_empty() && a.len() <= 2)
                .ok_or_else(bad)?
            {
                count += 1;
                if count > 128 {
                    return Err(bad());
                }
                let raw = p["uri"]
                    .as_str()
                    .filter(|s| s.starts_with("file:"))
                    .ok_or_else(bad)?;
                let path = local_path(Path::new("/"), raw.as_ref())?;
                // Pane::new dispatches a reader. Never stat a saved mount on this thread.
                let mut pane = Pane::new(path, p["hidden"].as_bool().unwrap_or(false), dir.into())?;
                if p["trash"] == true {
                    pane.route(workspace::Route::Trash)?
                } else {
                    let remote = p["remote"].as_str().filter(|s| remote::validate(s).is_ok());
                    if let Some(address) = remote {
                        pane.route(workspace::Route::Network(address.into(), false))?;
                    }
                    let mode = match p["mode"].as_str() {
                        Some("Details") => Some(view::Mode::Details),
                        Some("Icons") => Some(view::Mode::Icons),
                        Some("Compact") => Some(view::Mode::Compact),
                        _ => None,
                    };
                    if let Some(mode) = mode {
                        let first = p["first"]
                            .as_array()
                            .filter(|a| a.len() <= 1024)
                            .and_then(|a| {
                                a.iter()
                                    .map(|b| u8::try_from(b.as_u64()?).ok())
                                    .collect::<Option<Vec<_>>>()
                            })
                            .map(OsString::from_vec);
                        pane.resume = Some(Resume {
                            top: p["top"].as_u64().unwrap_or(0).min(ENTRY_LIMIT as u64) as usize,
                            left: p["left"].as_u64().unwrap_or(0).min(65536) as u32,
                            first,
                            mode,
                            remote: remote.map(str::to_owned),
                        });
                    }
                }
                panes.push(pane);
            }
            tabs.push(Tab {
                active: (t["active"].as_u64().unwrap_or(0) as usize).min(panes.len() - 1),
                panes,
            })
        }
        let size =
            [0usize, 1].map(|i| w["size"][i].as_u64().unwrap_or(640).clamp(260, 16384) as u32);
        let mut right = None;
        let mut focus = 0;
        let mut ratio = 500;
        if let Some(config) = w.get("notebooks") {
            let count = config["left"]
                .as_u64()
                .filter(|v| *v > 0 && *v <= tabs.len() as u64)
                .ok_or_else(bad)? as usize;
            let active = w["active"]
                .as_u64()
                .filter(|v| *v < count as u64)
                .ok_or_else(bad)? as usize;
            let mut extra = tabs.split_off(count);
            let selected = config["selected"]
                .as_u64()
                .filter(|v| *v <= extra.len() as u64)
                .ok_or_else(bad)? as usize;
            if tabs[active].panes.len() != 2 {
                return Err(bad());
            }
            focus = tabs[active].active;
            tabs[active].active = 0;
            extra.insert(selected, Tab::single(tabs[active].panes.remove(1)));
            ratio = config["ratio"].as_u64().unwrap_or(500).clamp(150, 850) as u32;
            right = Some(Workspace {
                tabs: extra,
                active: selected,
            });
        }
        windows.push(Saved {
            sidebar_width: w["sidebar_width"].as_u64().map(|v| v.clamp(95, 640) as u32),
            origin: serde_json::from_value(w["origin"].clone()).ok(),
            right,
            focus,
            ratio,
            size,
            sidebar: w["sidebar"].as_u64().unwrap_or(1).min(2) as usize,
            work: Workspace {
                active: (w["active"].as_u64().unwrap_or(0) as usize).min(tabs.len() - 1),
                tabs,
            },
        })
    }
    Ok(windows)
}
