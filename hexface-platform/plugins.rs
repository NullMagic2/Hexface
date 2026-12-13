//! Inspect panel descriptors as data. Never open their modules or run commands.
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::Path,
};

fn descriptor(text: &str) -> Option<&str> {
    let mut active = false;
    let mut seen = false;
    let mut fields = BTreeMap::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            active = line == "[Xfce Panel]";
            if active && seen {
                return None;
            }
            seen |= active;
        } else if active && !line.is_empty() && !line.starts_with('#') {
            let (key, value) = line.split_once('=')?;
            let key = key.trim();
            if matches!(key, "Type" | "X-XFCE-Module" | "X-XFCE-API")
                && fields.insert(key, value.trim()).is_some()
            {
                return None;
            }
        }
    }
    let module = *fields.get("X-XFCE-Module")?;
    (*fields.get("Type")? == "X-XFCE-PanelPlugin"
        && *fields.get("X-XFCE-API")? == "2.0"
        && !module.is_empty()
        && module
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)))
    .then_some(module)
}

fn read_module(path: &Path) -> Option<String> {
    use std::os::unix::fs::OpenOptionsExt;
    const LIMIT: u64 = 128 * 1024;
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    // Linux O_NOFOLLOW | O_NONBLOCK also handles a swapped link or FIFO.
    let file = fs::File::options()
        .read(true)
        .custom_flags(0o400000 | 0o4000)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut data = String::new();
    file.take(LIMIT + 1).read_to_string(&mut data).ok()?;
    if data.len() as u64 > LIMIT {
        return None;
    }
    descriptor(&data).map(str::to_owned)
}

pub fn scan(path: &Path, catalog: &Value) -> io::Result<Value> {
    let pins = catalog["plugins"]
        .as_object()
        .ok_or_else(|| io::Error::other("Invalid plugin catalog"))?;
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(path)? {
        let path = entry?.path();
        if path.extension().is_none_or(|ext| ext != "desktop") {
            continue;
        }
        if found.len() >= 1024 {
            return Err(io::Error::other("Too many panel descriptors"));
        }
        if let Some(name) = path.file_stem().and_then(|s| s.to_str()) {
            found.insert(name.to_owned(), read_module(&path));
        }
    }
    let mut plugins = vec![];
    for (id, pin) in pins {
        let state = match found.remove(id) {
            None => "missing",
            Some(None) => "invalid",
            Some(Some(module)) if pin["module"] == module => "matched",
            _ => "module-mismatch",
        };
        let package = pin["package"]
            .as_str()
            .ok_or_else(|| io::Error::other("Invalid source package"))?;
        plugins.push(
            json!({"id":id,"module":pin["module"],"source_package":package,
            "source_version":catalog["packages"][package],"descriptor":state}),
        );
    }
    Ok(
        json!({"additional_plugins":plugins, "outside_additional_baseline":found, "modules_loaded":false}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    const GOOD: &str =
        "[Xfce Panel]\nType=X-XFCE-PanelPlugin\nX-XFCE-Module=clipman\nX-XFCE-API=2.0\n";
    #[test]
    fn descriptor_identity() {
        assert_eq!(descriptor(GOOD), Some("clipman"));
        for bad in [
            GOOD.replace("2.0", "1.0"),
            GOOD.replace("clipman", "../clipman"),
            GOOD.repeat(2),
            GOOD.replace("Xfce Panel", "Desktop Entry"),
            format!("{GOOD}X-XFCE-Module=other"),
        ] {
            assert!(descriptor(&bad).is_none())
        }
    }
}
