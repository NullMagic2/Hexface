//! Sway keeps the windows and workspaces of the Wayland session. The panel reads them through
//! the compositor's IPC socket into the same snapshot X11 gives through EWMH, and its actions
//! become Sway commands, so the panel code is the same on both.
use super::{DesktopShellResult, DesktopSnapshot, DesktopTask, DesktopTaskAction, DesktopWindowMeta};
use crate::geometry::PixelRect;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

const COMMAND: u32 = 0;
const WORKSPACES: u32 = 1;
const SUBSCRIBE: u32 = 2;
const TREE: u32 = 4;
const MAX_REPLY: usize = 16 << 20;
const MAX_EVENT_BUFFER: usize = 256 * 1024;
/// Events that already happened need no longer.
const EVENT_WAIT: Duration = Duration::from_millis(100);
const SCRATCHPAD: &str = "__i3_scratch";
/// Hexface's default desktop count, used when no workspace settings were saved.
const DEFAULT_WORKSPACES: u32 = 3;

/// Non-blocking Sway IPC event subscription used by panel, output, and layout watches.
pub(crate) struct SwayEventWatch {
    stream: UnixStream,
    buffer: Vec<u8>,
}

impl SwayEventWatch {
    pub(crate) fn connect(events: &[&str]) -> Option<Self> {
        let socket = std::env::var_os("SWAYSOCK").filter(|s| !s.is_empty())?;
        let mut stream = UnixStream::connect(socket).ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .ok()?;
        let body = serde_json::to_string(events).ok()?;
        let mut message = b"i3-ipc".to_vec();
        message.extend_from_slice(&u32::try_from(body.len()).ok()?.to_ne_bytes());
        message.extend_from_slice(&SUBSCRIBE.to_ne_bytes());
        message.extend_from_slice(body.as_bytes());
        stream.write_all(&message).ok()?;
        let mut header = [0u8; 14];
        stream.read_exact(&mut header).ok()?;
        let length = u32::from_ne_bytes(header[6..10].try_into().ok()?) as usize;
        if &header[..6] != b"i3-ipc" || header[10..] != SUBSCRIBE.to_ne_bytes() || length > 4096 {
            return None;
        }
        let mut reply = vec![0u8; length];
        stream.read_exact(&mut reply).ok()?;
        let value: Value = serde_json::from_slice(&reply).ok()?;
        if value["success"] != true {
            return None;
        }
        stream.set_nonblocking(true).ok()?;
        Some(Self {
            stream,
            buffer: Vec::new(),
        })
    }

    /// Drain queued IPC events without blocking. Returns `None` if the socket closed or errored.
    pub(crate) fn changed(&mut self) -> Option<bool> {
        let mut chunk = [0u8; 4096];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => return None,
                Ok(n) => {
                    if self.buffer.len() + n > MAX_EVENT_BUFFER {
                        self.buffer.clear();
                        return Some(true);
                    }
                    self.buffer.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => return None,
            }
        }
        let mut dirty = false;
        while self.buffer.len() >= 14 {
            if &self.buffer[..6] != b"i3-ipc" {
                return None;
            }
            let length = u32::from_ne_bytes(self.buffer[6..10].try_into().ok()?) as usize;
            if length > MAX_REPLY {
                return None;
            }
            let total = 14usize.checked_add(length)?;
            if self.buffer.len() < total {
                break;
            }
            self.buffer.drain(..total);
            dirty = true;
        }
        Some(dirty)
    }
}

fn request(socket: &Path, kind: u32, body: &str) -> DesktopShellResult<Value> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut message = b"i3-ipc".to_vec();
    message.extend_from_slice(&u32::try_from(body.len())?.to_ne_bytes());
    message.extend_from_slice(&kind.to_ne_bytes());
    message.extend_from_slice(body.as_bytes());
    stream.write_all(&message)?;
    match receive(&mut stream)? {
        (answered, reply) if answered == kind => Ok(reply),
        _ => Err("invalid compositor reply".into()),
    }
}

/// The kind and the contents of the next message.
fn receive(stream: &mut UnixStream) -> DesktopShellResult<(u32, Value)> {
    let mut header = [0; 14];
    stream.read_exact(&mut header)?;
    let length = u32::from_ne_bytes(header[6..10].try_into()?) as usize;
    if &header[..6] != b"i3-ipc" || length > MAX_REPLY {
        return Err("invalid compositor reply".into());
    }
    let mut reply = vec![0; length];
    stream.read_exact(&mut reply)?;
    Ok((u32::from_ne_bytes(header[10..].try_into()?), serde_json::from_slice(&reply)?))
}

fn command(socket: &Path, text: &str) -> DesktopShellResult<()> {
    let reply = request(socket, COMMAND, text)?;
    match reply.as_array().and_then(|r| r.iter().find(|r| r["success"] != true)) {
        Some(failed) => Err(failed["error"].as_str().unwrap_or("compositor command failed").into()),
        None => Ok(()),
    }
}

fn children(node: &Value) -> impl Iterator<Item = &Value> {
    ["nodes", "floating_nodes"]
        .into_iter()
        .filter_map(|key| node[key].as_array())
        .flatten()
}

/// Windows under `node`, each with its output name, output bounds, and workspace index (None in the scratchpad).
fn windows(
    node: &Value,
    output: Option<&str>,
    output_rect: Option<PixelRect>,
    workspace: Option<Option<u32>>,
    out: &mut Vec<(Value, Option<String>, Option<PixelRect>, Option<u32>)>,
) {
    let (output, output_rect) = match node["type"].as_str() {
        Some("output") => match node["name"].as_str().filter(|n| *n != "__i3") {
            Some(name) => (Some(name), node_bounds(node).or(output_rect)),
            None => (output, output_rect),
        },
        _ => (output, output_rect),
    };
    let workspace = match node["type"].as_str() {
        Some("workspace") if node["name"] == SCRATCHPAD => Some(None),
        Some("workspace") => Some(
            node["num"]
                .as_i64()
                .filter(|n| *n >= 1)
                .map(|n| (n - 1) as u32),
        ),
        _ => workspace,
    };
    if node["pid"].is_number() && node["id"].is_u64() {
        out.push((
            node.clone(),
            output.map(str::to_owned),
            output_rect,
            workspace.flatten(),
        ));
    }
    for child in children(node) {
        windows(child, output, output_rect, workspace, out);
    }
}

fn node_bounds(node: &Value) -> Option<PixelRect> {
    let rect = &node["rect"];
    let x = rect["x"].as_i64()?;
    let y = rect["y"].as_i64()?;
    let w = u32::try_from(rect["width"].as_i64()?).ok().filter(|&w| w > 0)?;
    let h = u32::try_from(rect["height"].as_i64()?).ok().filter(|&h| h > 0)?;
    PixelRect::new(x, y, w, h).ok()
}

fn settings() -> (u32, Vec<String>) {
    match crate::workspaces::capture_workspace_seed() {
        Ok(Some(seed)) => (seed.settings.count, seed.settings.names),
        _ => (DEFAULT_WORKSPACES, Vec::new()),
    }
}

fn app_id(node: &Value) -> Option<String> {
    [&node["app_id"], &node["window_properties"]["class"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

/// The snapshot, with each window's metadata (application id, output, urgency, bounds)
/// for icons, grouping, output filtering, and workspace pager thumbnails.
pub(super) fn snapshot(
    socket: &Path,
    hidden: &[u32],
) -> DesktopShellResult<(DesktopSnapshot, BTreeMap<u32, DesktopWindowMeta>)> {
    let tree = request(socket, TREE, "")?;
    let spaces = request(socket, WORKSPACES, "")?;
    let current = spaces
        .as_array()
        .into_iter()
        .flatten()
        .find(|w| w["focused"] == true)
        .and_then(|w| w["num"].as_i64())
        .filter(|n| *n >= 1)
        .map_or(0, |n| (n - 1) as u32);
    let mut found = Vec::new();
    windows(&tree, None, None, None, &mut found);
    let (configured, names) = settings();
    let used = found
        .iter()
        .filter_map(|(_, _, _, w)| *w)
        .max()
        .map_or(0, |w| w + 1);
    let count = configured
        .max(used)
        .max(current + 1)
        .clamp(1, super::MAX_WORKSPACES);
    let workspace_names = (0..count)
        .map(|i| {
            names
                .get(i as usize)
                .cloned()
                .unwrap_or_else(|| format!("Workspace {}", i + 1))
        })
        .collect();
    let active = found
        .iter()
        .find(|(node, _, _, _)| node["focused"] == true)
        .and_then(|(node, _, _, _)| node["id"].as_u64())
        .map(|id| id as u32);
    let metadata = found
        .iter()
        .filter_map(|(node, output, output_rect, _)| {
            let id = node["id"].as_u64()? as u32;
            let bounds = node_bounds(node);
            let fs_mode = node["fullscreen_mode"].as_i64().unwrap_or(0);
            let visible = node["visible"] == true || node["focused"] == true;
            let borderless_fullscreen = node["focused"] == true
                && node["type"].as_str() == Some("floating_con")
                && output_rect.is_some_and(|out| {
                    bounds.is_some_and(|b| {
                        b.x() <= out.x()
                            && b.y() <= out.y()
                            && b.right() >= out.right()
                            && b.bottom() >= out.bottom()
                    })
                });
            Some((
                id,
                DesktopWindowMeta {
                    application: app_id(node),
                    output: output.clone(),
                    urgent: node["urgent"] == true,
                    bounds,
                    fullscreen: fs_mode != 0 || borderless_fullscreen,
                    fullscreen_global: fs_mode == 2,
                    visible,
                    x11: node["window"].as_u64().and_then(|id| u32::try_from(id).ok()),
                },
            ))
        })
        .collect();
    let showing_desktop = !hidden.is_empty()
        && found
            .iter()
            .filter(|(_, _, _, ws)| *ws == Some(current))
            .count()
            == 0;
    let tasks = found
        .into_iter()
        .take(super::MAX_TASKS)
        .map(|(node, _, _, workspace)| {
            let id = node["id"].as_u64().unwrap_or_default() as u32;
            let title: String = node["name"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_control())
                .take(super::MAX_TITLE_BYTES)
                .collect();
            DesktopTask {
                window: id,
                title: if title.is_empty() {
                    format!("Window {id}")
                } else {
                    title
                },
                workspace,
                minimized: node["scratchpad_state"].as_str().is_some_and(|s| s != "none")
                    && workspace.is_none(),
            }
        })
        .collect();
    let snapshot = DesktopSnapshot {
        tasks,
        active,
        workspace: current,
        workspace_names,
        showing_desktop,
    };
    Ok((snapshot, metadata))
}

/// The window that has the keyboard, or gets it back after a layer surface held it.
/// None when the focused workspace itself was chosen.
fn focus_target(node: &Value) -> Option<u64> {
    if node["pid"].is_number() {
        return node["id"].as_u64();
    }
    let first = node["focus"].as_array()?.first()?;
    focus_target(children(node).find(|child| child["id"] == *first)?)
}

pub(super) fn focused_window(socket: &Path) -> DesktopShellResult<Option<u64>> {
    Ok(focus_target(&request(socket, TREE, "")?))
}

/// Sway takes a click inside a panel popup for one on the workspace, which leaves no window
/// focused once the popup closed. Focus `window` again; true when nothing is left to do.
pub(super) fn return_focus(socket: &Path, window: u64) -> DesktopShellResult<bool> {
    let tree = request(socket, TREE, "")?;
    let mut found = Vec::new();
    windows(&tree, None, None, None, &mut found);
    // Another window may have been chosen, and this one closed, minimized or left behind.
    if found.iter().any(|(node, ..)| node["focused"] == true)
        || !found
            .iter()
            .any(|(node, ..)| node["id"] == window && node["visible"] == true)
    {
        return Ok(true);
    }
    command(socket, &format!("[con_id={window}] focus"))?;
    Ok(false)
}

pub(super) fn task_action(
    socket: &Path,
    window: u32,
    action: DesktopTaskAction,
) -> DesktopShellResult<()> {
    let target = format!("[con_id={window}]");
    match action {
        // A minimized window waits in the scratchpad, which keeps its place and size.
        DesktopTaskAction::Activate => {
            let (snapshot, _) = snapshot(socket, &[])?;
            if snapshot.tasks.iter().any(|t| t.window == window && t.minimized) {
                command(socket, &format!("{target} scratchpad show"))?;
            }
            command(socket, &format!("{target} focus"))
        }
        // The session first takes a picture for the window switcher.
        DesktopTaskAction::Minimize => crate::window_requests::minimize(window)
            .or_else(|_| command(socket, &format!("{target} move scratchpad"))),
        DesktopTaskAction::Close => command(socket, &format!("{target} kill")),
        DesktopTaskAction::ToggleMaximized => {
            crate::window_requests::toggle_maximized(window).map_err(Into::into)
        }
    }
}

pub(super) fn switch_workspace(socket: &Path, workspace: u32) -> DesktopShellResult<()> {
    command(socket, &format!("workspace number {}", workspace + 1))
}

pub(super) fn show_desktop(
    socket: &Path,
    show: bool,
    hidden: &mut Vec<u32>,
) -> DesktopShellResult<()> {
    if show {
        let (snap, _) = snapshot(socket, &[])?;
        hidden.clear();
        for task in snap
            .tasks
            .iter()
            .filter(|t| !t.minimized && t.workspace == Some(snap.workspace))
        {
            if command(socket, &format!("[con_id={}] move scratchpad", task.window)).is_ok() {
                hidden.push(task.window);
            }
        }
    } else {
        for window in hidden.drain(..) {
            let _ = command(socket, &format!("[con_id={window}] scratchpad show"));
        }
    }
    Ok(())
}

fn socket() -> Option<std::path::PathBuf> {
    let socket = std::env::var_os("SWAYSOCK").filter(|s| !s.is_empty())?;
    Some(socket.into())
}

/// The name of the output whose workspace has the focus.
pub(crate) fn focused_output() -> Option<String> {
    let workspaces = request(&socket()?, WORKSPACES, "").ok()?;
    let focused = workspaces.as_array()?.iter().find(|w| w["focused"] == true)?;
    focused["output"].as_str().map(Into::into)
}

fn find<'a>(node: &'a Value, wanted: &dyn Fn(&Value) -> bool) -> Option<&'a Value> {
    if wanted(node) {
        return Some(node);
    }
    children(node).find_map(|child| find(child, wanted))
}

fn is_fullscreen(node: &Value) -> bool {
    node["pid"].is_number() && node["fullscreen_mode"].as_u64().is_some_and(|mode| mode > 0)
}

/// A fullscreen window that another one is about to cover, which ends its state.
pub(crate) struct Covered {
    window: u64,
    events: SwayEventWatch,
}

/// A window that is fullscreen again, with its place in the other state.
#[derive(Clone, Copy)]
pub(crate) struct Restored {
    window: u64,
    place: Option<[i64; 4]>,
}

/// The fullscreen window on the focused workspace.
pub(crate) fn fullscreen_window() -> Option<Covered> {
    let output = focused_output()?;
    let tree = request(&socket()?, TREE, "").ok()?;
    let output = find(&tree, &|node| node["type"] == "output" && node["name"] == output.as_str())?;
    let shown = find(output, &|node| is_fullscreen(node) && node["visible"] == true)?;
    Some(Covered { window: shown["id"].as_u64()?, events: SwayEventWatch::connect(&["window"])? })
}

impl Covered {
    /// Makes the window fullscreen again, unless it was closed meanwhile.
    pub(crate) fn restore(mut self) -> Restored {
        let restored = Restored { window: self.window, place: self.place() };
        restored.apply();
        restored
    }

    /// Where Sway put the window when it was covered. Later it may take over a size that the
    /// application was still drawing.
    fn place(&mut self) -> Option<[i64; 4]> {
        let stream = &mut self.events.stream;
        stream.set_nonblocking(false).ok()?;
        stream.set_read_timeout(Some(EVENT_WAIT)).ok()?;
        loop {
            let (_, event) = receive(stream).ok()?;
            let node = &event["container"];
            if event["change"] == "fullscreen_mode" && node["id"].as_u64() == Some(self.window) {
                let edges = ["x", "y", "width", "height"].map(|key| node["rect"][key].as_i64());
                let [left, top, width, height] = edges.map(Option::unwrap_or_default);
                let title = node["deco_rect"]["height"].as_i64().unwrap_or_default();
                return Some([left, top - title, width, height + title]);
            }
        }
    }
}

impl Restored {
    fn apply(self) {
        let place = self.place.map_or(String::new(), |[left, top, width, height]| {
            format!(
                "resize set width {width} px height {height} px, \
                 move absolute position {left} {top}, "
            )
        });
        let window = self.window;
        let text = format!("[con_id={window}] fullscreen disable, {place}fullscreen enable");
        if let Some(socket) = socket() {
            let _ = command(&socket, &text);
        }
    }

    /// Repeats this if Sway shrank the window to a size its application was still drawing.
    pub(crate) fn refit(self) {
        let Some(tree) = socket().and_then(|socket| request(&socket, TREE, "").ok()) else {
            return;
        };
        let short = find(&tree, &|output| {
            let shrunk = |node: &Value| {
                is_fullscreen(node)
                    && node["id"].as_u64() == Some(self.window)
                    && node["rect"]["height"] != output["rect"]["height"]
            };
            output["type"] == "output" && find(output, &shrunk).is_some()
        });
        if short.is_some() {
            self.apply();
        }
    }
}
