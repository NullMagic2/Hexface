//! Desktop icon positions shared with Ubuntu Desktop (GNOME's desktop icons and
//! Nautilus) through GVfs metadata, so a file sits in the same place in both
//! sessions. Positions are global logical pixels of the icon's top-left corner.
//! Does nothing where GVfs's `gio` tool is not installed.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
};

const KEY: &str = "metadata::nautilus-icon-position";
const GIO: &str = "/usr/bin/gio";
/// Positions on their way to GVfs, which reads must already see.
static WRITING: Mutex<BTreeMap<PathBuf, [i32; 2]>> = Mutex::new(BTreeMap::new());

fn writing() -> std::sync::MutexGuard<'static, BTreeMap<PathBuf, [i32; 2]>> {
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
    for (path, point) in writing().iter() {
        if paths.contains(&path.as_path()) {
            found.insert(path.clone(), *point);
        }
    }
    found
}

/// Record file positions for Ubuntu Desktop. Best effort; never waits.
pub fn write(points: Vec<(PathBuf, [i32; 2])>) {
    if points.is_empty() || !Path::new(GIO).exists() {
        return;
    }
    writing().extend(points.iter().cloned());
    let _ = std::thread::Builder::new()
        .name("hexface-gio-set".into())
        .spawn(move || {
            for (path, point) in points {
                let _ = Command::new(GIO)
                    .args(["set", "--"])
                    .arg(&path)
                    .args([KEY, &format!("{},{}", point[0], point[1])])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                let mut writing = writing();
                // A newer move of the same file is written by its own thread.
                if writing.get(&path) == Some(&point) {
                    writing.remove(&path);
                }
            }
        });
}
