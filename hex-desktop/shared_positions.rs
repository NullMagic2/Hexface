//! Desktop icon positions shared with Ubuntu Desktop (GNOME's desktop icons and
//! Nautilus) through GVfs metadata, so a file sits in the same place in both
//! sessions. Positions are global logical pixels of the icon's top-left corner.
//! Does nothing where GVfs's `gio` tool is not installed.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Condvar, Mutex},
    time::Duration,
};

const KEY: &str = "metadata::nautilus-icon-position";
const GIO: &str = "/usr/bin/gio";
/// Where a file is, or nothing for a file whose position is forgotten.
type Place = Option<[i32; 2]>;
/// Places on their way to GVfs, which reads must already see.
static WRITING: Mutex<BTreeMap<PathBuf, Place>> = Mutex::new(BTreeMap::new());
static WRITTEN: Condvar = Condvar::new();
/// The longest a closing desktop waits for GVfs.
const LAST_WRITES: Duration = Duration::from_secs(1);

fn writing() -> std::sync::MutexGuard<'static, BTreeMap<PathBuf, Place>> {
    WRITING.lock().unwrap_or_else(|held| held.into_inner())
}

/// Saved positions of these files, by path.
pub fn read(paths: &[&Path]) -> BTreeMap<PathBuf, [i32; 2]> {
    let mut found = BTreeMap::new();
    if paths.is_empty() || !Path::new(GIO).exists() {
        return found;
    }
    let Ok(output) = Command::new(GIO)
        .args(["info", "-a", KEY, "--"])
        .args(paths)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return found;
    };
    let mut path = None;
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Some(p) = line.strip_prefix("local path: ") {
            path = Some(PathBuf::from(p));
        } else if let (Some(p), Some((x, y))) = (
            &path,
            line.trim()
                .strip_prefix(KEY)
                .and_then(|v| v.strip_prefix(": "))
                .and_then(|v| v.split_once(',')),
        ) && let (Ok(x), Ok(y)) = (x.trim().parse(), y.trim().parse())
        {
            found.insert(p.clone(), [x, y]);
        }
    }
    for (path, place) in writing().iter() {
        if paths.contains(&path.as_path()) {
            match place {
                Some(point) => found.insert(path.clone(), *point),
                None => found.remove(path),
            };
        }
    }
    found
}

/// Record file positions for Ubuntu Desktop. Best effort; never waits.
pub fn write(points: Vec<(PathBuf, [i32; 2])>) {
    submit(points.into_iter().map(|(p, at)| (p, Some(at))).collect());
}

/// Forget file positions, so that both desktops place these files themselves.
pub fn forget(paths: Vec<PathBuf>) {
    submit(paths.into_iter().map(|path| (path, None)).collect());
}

fn submit(places: Vec<(PathBuf, Place)>) {
    if places.is_empty() || !Path::new(GIO).exists() {
        return;
    }
    writing().extend(places.iter().cloned());
    let _ = std::thread::Builder::new()
        .name("hexface-gio-set".into())
        .spawn(move || {
            for (path, place) in places {
                let mut command = Command::new(GIO);
                command.arg("set");
                match place {
                    Some([x, y]) => {
                        let point = format!("{x},{y}");
                        command.arg("--").arg(&path).args([KEY, &point]);
                    }
                    None => {
                        command.args(["-d", "--"]).arg(&path).arg(KEY);
                    }
                }
                let _ = command
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                let mut writing = writing();
                // A newer move of the same file is written by its own thread.
                if writing.get(&path) == Some(&place) {
                    writing.remove(&path);
                    WRITTEN.notify_all();
                }
            }
        });
}

/// Let the last positions reach GVfs before the desktop closes, or the next X11 login
/// would find an older place there.
pub fn finish() {
    let _ = WRITTEN.wait_timeout_while(writing(), LAST_WRITES, |points| !points.is_empty());
}
