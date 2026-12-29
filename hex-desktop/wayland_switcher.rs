//! Alt+Tab on the dedicated Sway login. Native "focus next" operates on
//! siblings, which leaves floating windows and nested layouts unreachable.
use super::{IO_TIMEOUT, MAX_STATUS, Result, Value};
use crate::{geometry::GdkRectangle, window_requests::send};
use std::{
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    thread,
};

pub(super) const COMMAND: u32 = 0;
const SUBSCRIBE: u32 = 2;
pub(super) const TREE: u32 = 4;
const GET_WORKSPACES: u32 = 1;
const GET_INPUTS: u32 = 100;
const WORKSPACE: u32 = 0x80000000;
const OUTPUT: u32 = 0x80000001;
const WINDOW: u32 = 0x80000003;
const BINDING: u32 = 0x80000005;
/// The bindings that switch between windows, and that of another key of the switcher.
pub(super) const NEXT: &str = "nop hexface-next-window";
pub(super) const PREVIOUS: &str = "nop hexface-previous-window";
pub(super) const CYCLE: &str = "nop hexface-cycle";
/// The binding of a shortcut that snaps the focused window, before its key.
pub(super) const SNAP: &str = "nop hexface-snap ";

fn message(stream: &mut UnixStream) -> Result<(u32, Value)> {
    let mut header = [0; 14];
    stream.read_exact(&mut header)?;
    let len = u32::from_ne_bytes(header[6..10].try_into()?) as usize;
    if &header[..6] != b"i3-ipc" || len > MAX_STATUS as usize {
        return Err("Invalid compositor response".into());
    }
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes)?;
    let kind = u32::from_ne_bytes(header[10..].try_into()?);
    Ok((kind, serde_json::from_slice(&bytes)?))
}

fn receive(stream: &mut UnixStream, expected: u32) -> Result<Value> {
    match message(stream)? {
        (kind, value) if kind == expected => Ok(value),
        _ => Err("Invalid compositor response".into()),
    }
}

pub(crate) fn request(stream: &mut UnixStream, kind: u32, body: &str) -> Result<Value> {
    let mut bytes = b"i3-ipc".to_vec();
    bytes.extend_from_slice(&u32::try_from(body.len())?.to_ne_bytes());
    bytes.extend_from_slice(&kind.to_ne_bytes());
    bytes.extend_from_slice(body.as_bytes());
    stream.write_all(&bytes)?;
    receive(stream, kind)
}

/// The part of each output that panels leave free, in the coordinates of all outputs together.
pub(crate) fn work_areas() -> Result<Vec<(String, GdkRectangle)>> {
    let socket = std::env::var_os("SWAYSOCK").ok_or("Missing compositor socket")?;
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let reply = request(&mut stream, GET_WORKSPACES, "")?;
    let spaces = reply.as_array().ok_or("Invalid workspace list")?;
    Ok(spaces
        .iter()
        .filter(|space| space["visible"] == true)
        .filter_map(|space| {
            let edge = |name: &str| i32::try_from(space["rect"][name].as_i64()?).ok();
            let area = GdkRectangle {
                x: edge("x")?,
                y: edge("y")?,
                width: edge("width")?,
                height: edge("height")?,
            };
            Some((space["output"].as_str()?.to_owned(), area))
        })
        .collect())
}

pub(super) fn children(node: &Value) -> impl Iterator<Item = &Value> {
    ["nodes", "floating_nodes"]
        .into_iter()
        .filter_map(|key| node[key].as_array())
        .flatten()
}

fn collect(node: &Value, windows: &mut Vec<u64>) {
    if node["pid"].is_number() {
        if let Some(id) = node["id"].as_u64() {
            windows.push(id);
        }
    }
    for child in children(node) {
        collect(child, windows);
    }
}

fn target(tree: &Value, reverse: bool) -> Option<u64> {
    for output in children(tree).filter(|o| o["name"] != "__i3") {
        for workspace in children(output) {
            let Some(current) = focused_id(workspace) else {
                continue;
            };
            // Raising a floating window changes stacking order. Container IDs
            // give repeated presses a stable ring even across nested splits.
            let mut windows = Vec::new();
            collect(workspace, &mut windows);
            windows.sort_unstable();
            if reverse {
                windows.reverse();
            }
            let next = windows
                .iter()
                .position(|id| *id == current)
                .and_then(|index| windows.get(index + 1))
                .or_else(|| windows.first());
            return next.copied().filter(|id| *id != current);
        }
    }
    None
}

fn focused_id(node: &Value) -> Option<u64> {
    if node["focused"] == true {
        return node["id"].as_u64();
    }
    children(node).find_map(focused_id)
}

fn switch(path: &Path, reverse: bool) -> Result<()> {
    let mut commands = UnixStream::connect(path)?;
    commands.set_read_timeout(Some(IO_TIMEOUT))?;
    commands.set_write_timeout(Some(IO_TIMEOUT))?;
    let tree = request(&mut commands, TREE, "")?;
    if let Some(id) = target(&tree, reverse) {
        let reply = request(&mut commands, COMMAND, &format!("[con_id={id}] focus"))?;
        if reply[0]["success"] != true {
            return Err("Compositor could not focus the selected window".into());
        }
    }
    Ok(())
}

fn evdev_id_map() -> Vec<(String, String)> {
    let rules = std::fs::read_to_string("/usr/share/X11/xkb/rules/evdev.lst").unwrap_or_default();
    let mut names = Vec::new();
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
    names
}

/// The keyboard's layouts by id, and the index of the one in use.
fn layouts(
    commands: &mut UnixStream,
    names_table: &[(String, String)],
) -> Result<(Vec<String>, usize)> {
    let inputs = request(commands, GET_INPUTS, "")?;
    let mut layout_names: Vec<String> = Vec::new();
    let mut active = 0usize;
    for device in inputs
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["type"] == "keyboard")
    {
        if let Some(arr) = device["xkb_layout_names"].as_array()
            && arr.len() > layout_names.len()
        {
            layout_names = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            active = device["xkb_active_layout_index"].as_u64().unwrap_or(0) as usize;
        }
    }
    let ids = layout_names
        .iter()
        .map(|name| {
            names_table
                .iter()
                .find(|(_, n)| n == name)
                .map_or_else(|| name.clone(), |(id, _)| id.clone())
        })
        .collect();
    Ok((ids, active))
}

fn use_layout(commands: &mut UnixStream, index: usize) -> Result<()> {
    let reply = request(
        commands,
        COMMAND,
        &format!("input type:keyboard xkb_switch_layout {index}"),
    )?;
    if reply[0]["success"] != true {
        return Err("Compositor could not switch keyboard layout".into());
    }
    Ok(())
}

pub(super) fn connect(path: &Path) -> Result<UnixStream> {
    let commands = UnixStream::connect(path)?;
    commands.set_read_timeout(Some(IO_TIMEOUT))?;
    commands.set_write_timeout(Some(IO_TIMEOUT))?;
    Ok(commands)
}

/// Gives a focused window back the layout it was left with.
fn restore_layout(
    path: &Path,
    window: u64,
    windows: &mut crate::keyway_config::WindowLayouts,
    names_table: &[(String, String)],
) -> Result<()> {
    let mut commands = connect(path)?;
    let (ids, active) = layouts(&mut commands, names_table)?;
    let restored = ids
        .get(active)
        .and_then(|active| windows.focus(window, active))
        .and_then(|id| ids.iter().position(|known| *known == id));
    match restored {
        Some(index) => use_layout(&mut commands, index),
        None => Ok(()),
    }
}

fn switch_layout(
    path: &Path,
    action: &str,
    cycle: &mut crate::keyway_config::LayoutCycle,
    names_table: &[(String, String)],
) -> Result<()> {
    let mut commands = connect(path)?;
    let (ids, active) = layouts(&mut commands, names_table)?;
    if ids.len() < 2 {
        return Ok(());
    }
    let cfg = crate::keyway_config::KeywayConfig::load();
    let target = if action == "nop hexface-keyway-next" {
        cycle.step(&ids, active, false, &cfg)
    } else if action == "nop hexface-keyway-prev" {
        cycle.step(&ids, active, true, &cfg)
    } else if let Some(want) = action.strip_prefix("nop hexface-keyway-select ") {
        let idx = ids.iter().position(|id| id == want.trim());
        if let Some(i) = idx {
            cycle.observe(&ids[i]);
        }
        idx
    } else {
        None
    };
    match target {
        Some(index) => use_layout(&mut commands, index),
        None => Ok(()),
    }
}

/// Passes on what may leave a window at the wrong place or size.
fn tell(windows: &Path, kind: u32, event: &Value) {
    let id = event["container"]["id"].to_string();
    let sent = match (kind, event["change"].as_str()) {
        (WINDOW, Some(change @ ("new" | "close" | "title"))) => send(windows, &[change, "con", &id]),
        (WINDOW, Some("focus" | "fullscreen_mode")) | (WORKSPACE | OUTPUT, _) => {
            send(windows, &["layout"])
        }
        _ => Ok(()),
    };
    if let Err(error) = sent {
        eprintln!("Window change not delivered: {error}");
    }
}

pub(super) struct Switcher {
    events: UnixStream,
    reader: Option<thread::JoinHandle<()>>,
}

impl Switcher {
    /// Starts the shortcuts. Changes to windows are also reported to `windows`.
    pub(super) fn start(path: &Path, windows: Option<PathBuf>) -> Result<Self> {
        let mut events = UnixStream::connect(path)?;
        events.set_read_timeout(Some(IO_TIMEOUT))?;
        events.set_write_timeout(Some(IO_TIMEOUT))?;
        if request(&mut events, SUBSCRIBE, r#"["binding","window","workspace","output"]"#)?["success"] != true {
            return Err("Compositor rejected shortcut events".into());
        }
        events.set_read_timeout(None)?;
        let mut input = events.try_clone()?;
        let path = path.to_owned();
        let reader = thread::Builder::new()
            .name("window-switcher".into())
            .spawn(move || {
                let mut cycle = crate::keyway_config::LayoutCycle::default();
                let names_table = evdev_id_map();
                let mut list = crate::keyboard_layout::LayoutList::connect().ok();
                let mut layouts = crate::keyway_config::WindowLayouts::default();
                while let Ok((kind, event)) = message(&mut input) {
                    if let Some(windows) = &windows {
                        tell(windows, kind, &event);
                    }
                    if kind == WINDOW && event["change"] == "focus" {
                        let per_window = list.as_mut().is_some_and(|list| {
                            list.update();
                            list.per_window()
                        });
                        if !per_window {
                            layouts = Default::default();
                        } else if let Some(id) = event["container"]["id"].as_u64()
                            && let Err(e) = restore_layout(&path, id, &mut layouts, &names_table)
                        {
                            eprintln!("Keyboard layout restore failed: {e}");
                        }
                    }
                    if kind != BINDING {
                        continue;
                    }
                    let Some(cmd) = event["binding"]["command"].as_str() else {
                        continue;
                    };
                    match cmd {
                        NEXT | PREVIOUS => {
                            let reverse = cmd == PREVIOUS;
                            let way = if reverse { "previous" } else { "next" };
                            let sent = windows.as_ref().map(|w| send(w, &["switch", way]));
                            if let Err(e) = match sent {
                                Some(sent) => sent.map_err(Into::into),
                                None => switch(&path, reverse),
                            } {
                                eprintln!("Window switch failed: {e}");
                            }
                        }
                        c if c.starts_with("nop hexface-keyway-") => {
                            if let Err(e) = switch_layout(&path, c, &mut cycle, &names_table) {
                                eprintln!("Keyboard layout switch failed: {e}");
                            }
                        }
                        c => {
                            let request = match c.strip_prefix(CYCLE) {
                                Some(key) => Some(("key", key.trim_start())),
                                None => c.strip_prefix(SNAP).map(|key| ("snap", key)),
                            };
                            if let (Some((verb, key)), Some(windows)) = (request, &windows)
                                && let Err(e) = send(windows, &[verb, key])
                            {
                                eprintln!("Window shortcut not delivered: {e}");
                            }
                        }
                    }
                }
            })?;
        Ok(Self {
            events,
            reader: Some(reader),
        })
    }
}

impl Drop for Switcher {
    fn drop(&mut self) {
        let _ = self.events.shutdown(Shutdown::Both);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires tools/run_wayland_fixture.py with native hexface-thunar"]
fn private_wayland_window_switching() {
    assert_eq!(std::env::var("HEXTK_WAYLAND_PRIVATE").as_deref(), Ok("1"));
    let _switcher = Switcher::start(Path::new(&std::env::var_os("SWAYSOCK").unwrap()), None).unwrap();
    let binaries = std::env::current_exe().unwrap();
    assert!(
        std::process::Command::new("/usr/bin/python3")
            .args(["-B", "tools/test_wayland_window_switching.py"])
            .arg(binaries.parent().unwrap().parent().unwrap())
            .status()
            .unwrap()
            .success()
    );
}

/// Inventory only known native application IDs. Never derive launch commands from titles.
pub(super) fn clients(path: &Path) -> Result<(bool, std::collections::BTreeSet<u32>)> {
    fn visit(node: &Value, apps: &mut (bool, std::collections::BTreeSet<u32>)) {
        match node["app_id"].as_str() {
            Some("org.hexface.Appfinder") => apps.0 = true,
            Some("org.hexface.Thunar") => {
                if let Some(pid) = node["pid"].as_u64().and_then(|v| u32::try_from(v).ok()) {
                    if apps.1.len() < 32 {
                        apps.1.insert(pid);
                    }
                }
            }
            _ => (),
        }
        for child in children(node) {
            visit(child, apps)
        }
    }
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let mut apps = Default::default();
    visit(&request(&mut stream, TREE, "")?, &mut apps);
    Ok(apps)
}

/// Ask native clients to close after checkpointing, while the dedicated
/// compositor can still deliver xdg_toplevel.close. Never signal a tree PID.
pub(super) fn close_clients(path: &Path) -> Result<()> {
    use std::time::{Duration, Instant};
    let (finder, windows) = clients(path)?;
    if !finder && windows.is_empty() {
        return Ok(());
    }
    let mut stream = UnixStream::connect(path)?;
    let grace = Duration::from_millis(500);
    stream.set_read_timeout(Some(grace))?;
    stream.set_write_timeout(Some(grace))?;
    let reply = request(
        &mut stream,
        COMMAND,
        r#"[app_id="^org[.]hexface[.](Thunar|Appfinder)$"] kill"#,
    )?;
    if reply[0]["success"] != true {
        return Err("Compositor declined the native window close request".into());
    }
    let until = Instant::now() + grace;
    while Instant::now() < until {
        thread::sleep(Duration::from_millis(20));
        let (finder, windows) = clients(path)?;
        if !finder && windows.is_empty() {
            return Ok(());
        }
    }
    Err("Native windows did not finish closing before logout".into())
}
