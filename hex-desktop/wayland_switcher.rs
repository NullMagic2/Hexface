//! Alt+Tab on the dedicated Sway login. Native "focus next" operates on
//! siblings, which leaves floating windows and nested layouts unreachable.
use super::{IO_TIMEOUT, MAX_STATUS, Result, Value};
use std::{
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::Path,
    thread,
};

const COMMAND: u32 = 0;
const SUBSCRIBE: u32 = 2;
const TREE: u32 = 4;
const BINDING: u32 = 0x80000005;

fn receive(stream: &mut UnixStream, expected: u32) -> Result<Value> {
    let mut header = [0; 14];
    stream.read_exact(&mut header)?;
    let len = u32::from_ne_bytes(header[6..10].try_into()?) as usize;
    if &header[..6] != b"i3-ipc"
        || header[10..] != expected.to_ne_bytes()
        || len > MAX_STATUS as usize
    {
        return Err("Invalid compositor response".into());
    }
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub(crate) fn request(stream: &mut UnixStream, kind: u32, body: &str) -> Result<Value> {
    let mut bytes = b"i3-ipc".to_vec();
    bytes.extend_from_slice(&u32::try_from(body.len())?.to_ne_bytes());
    bytes.extend_from_slice(&kind.to_ne_bytes());
    bytes.extend_from_slice(body.as_bytes());
    stream.write_all(&bytes)?;
    receive(stream, kind)
}

fn children(node: &Value) -> impl Iterator<Item = &Value> {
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

pub(super) struct Switcher {
    events: UnixStream,
    reader: Option<thread::JoinHandle<()>>,
}

impl Switcher {
    pub(super) fn start(path: &Path) -> Result<Self> {
        let mut events = UnixStream::connect(path)?;
        events.set_read_timeout(Some(IO_TIMEOUT))?;
        events.set_write_timeout(Some(IO_TIMEOUT))?;
        if request(&mut events, SUBSCRIBE, r#"["binding"]"#)?["success"] != true {
            return Err("Compositor rejected shortcut events".into());
        }
        events.set_read_timeout(None)?;
        let mut input = events.try_clone()?;
        let path = path.to_owned();
        let reader = thread::Builder::new()
            .name("window-switcher".into())
            .spawn(move || {
                while let Ok(event) = receive(&mut input, BINDING) {
                    let reverse = match event["binding"]["command"].as_str() {
                        Some("nop hexface-next-window") => false,
                        Some("nop hexface-previous-window") => true,
                        _ => continue,
                    };
                    if let Err(e) = switch(&path, reverse) {
                        eprintln!("Window switch failed: {e}");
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
    let _switcher = Switcher::start(Path::new(&std::env::var_os("SWAYSOCK").unwrap())).unwrap();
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
