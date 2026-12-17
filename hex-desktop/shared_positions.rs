//! Desktop icon positions shared with Ubuntu Desktop (GNOME's desktop icons and
//! Nautilus) through GVfs metadata, so a file sits in the same place in both
//! sessions. Positions are global logical pixels of the icon's top-left corner.
//! Does nothing where GVfs's `gio` tool is not installed.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const KEY: &str = "metadata::nautilus-icon-position";
const GIO: &str = "/usr/bin/gio";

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
    found
}

/// Record a file's position for Ubuntu Desktop. Best effort; never waits.
pub fn write(path: &Path, point: [i32; 2]) {
    if !Path::new(GIO).exists() {
        return;
    }
    if let Ok(mut child) = Command::new(GIO)
        .args(["set", "--"])
        .arg(path)
        .args([KEY, &format!("{},{}", point[0], point[1])])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        let _ = std::thread::Builder::new()
            .name("hexface-gio-set".into())
            .spawn(move || child.wait());
    }
}
