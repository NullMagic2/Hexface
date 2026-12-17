//! XDG user directories (Desktop, Documents, Downloads, ...) as the system names
//! them in `user-dirs.dirs`, in any language. Every Hexface component and every
//! other desktop sharing the home (GNOME, Xfce, ...) then agree on one folder.
use std::{
    io,
    path::{Component, Path, PathBuf},
};

/// `user-dirs.dirs` keys with the English names used when a key is absent.
pub const KEYS: [(&str, &str); 8] = [
    ("DESKTOP", "Desktop"),
    ("DOCUMENTS", "Documents"),
    ("DOWNLOAD", "Downloads"),
    ("MUSIC", "Music"),
    ("PICTURES", "Pictures"),
    ("VIDEOS", "Videos"),
    ("TEMPLATES", "Templates"),
    ("PUBLICSHARE", "Public"),
];

const MAX_BYTES: u64 = 16 * 1024;

fn bad(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// The directory declared for `key` (e.g. "DOCUMENTS") in `user-dirs.dirs` text.
/// Values are data, never shell: only `$HOME/...` or absolute literal paths.
/// The last assignment wins, as when the file is sourced.
pub fn lookup(home: &Path, text: &str, key: &str) -> io::Result<Option<PathBuf>> {
    let prefix = format!("XDG_{key}_DIR=");
    let mut selected = None;
    for line in text.lines().map(str::trim) {
        let Some(value) = line.strip_prefix(&prefix) else {
            continue;
        };
        let value = value
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .ok_or_else(|| bad("XDG user directory quoting"))?;
        let mut decoded = String::new();
        let mut chars = value.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some(c @ ('\\' | '"' | '$' | '`')) => decoded.push(c),
                    _ => return Err(bad("Unsupported XDG user directory escape")),
                }
            } else {
                decoded.push(c);
            }
        }
        let path = if decoded == "$HOME" || decoded == "${HOME}" {
            home.to_owned()
        } else if let Some(rest) = decoded
            .strip_prefix("$HOME/")
            .or_else(|| decoded.strip_prefix("${HOME}/"))
        {
            home.join(rest)
        } else {
            PathBuf::from(&decoded)
        };
        if !path.is_absolute()
            || decoded.contains("$(")
            || decoded.contains(['`', '\0'])
            || decoded.chars().any(char::is_control)
            || path.as_os_str().len() > 4096
            || path
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        {
            return Err(bad("Invalid XDG user directory"));
        }
        selected = Some(path);
    }
    Ok(selected)
}

/// Read `config/user-dirs.dirs` and resolve `key`, falling back to the English
/// default under `home` when the file or key is absent. `home` itself means the
/// directory is disabled; callers decide what that means for them.
pub fn user_dir(home: &Path, config: &Path, key: &str) -> io::Result<PathBuf> {
    let fallback = KEYS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, name)| home.join(name))
        .ok_or_else(|| bad("Unknown XDG user directory"))?;
    let path = config.join("user-dirs.dirs");
    let text = match std::fs::metadata(&path) {
        Ok(m) if m.len() > MAX_BYTES => return Err(bad("user-dirs.dirs is too large")),
        Ok(_) => std::fs::read(&path)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(fallback),
        Err(e) => return Err(e),
    };
    let text = std::str::from_utf8(&text).map_err(|_| bad("XDG user directory UTF-8"))?;
    Ok(lookup(home, text, key)?.unwrap_or(fallback))
}

/// `user_dir` for this process's HOME and XDG_CONFIG_HOME. A broken file falls
/// back to the English default rather than failing the caller.
pub fn current(key: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())?;
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    let fallback = KEYS.iter().find(|(k, _)| *k == key)?.1;
    Some(user_dir(&home, &config, key).unwrap_or_else(|_| home.join(fallback)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localized_names_escapes_and_refusals() {
        let home = Path::new("/home/u");
        let text = "# comment\nXDG_DOCUMENTS_DIR=\"$HOME/Documentos\"\n\
            XDG_DESKTOP_DIR=\"$HOME/Área de trabalho\"\nXDG_MUSIC_DIR=\"/data/\\\"Música\\\"\"\n";
        assert_eq!(
            lookup(home, text, "DOCUMENTS").unwrap(),
            Some(home.join("Documentos"))
        );
        assert_eq!(
            lookup(home, text, "DESKTOP").unwrap(),
            Some(home.join("Área de trabalho"))
        );
        assert_eq!(
            lookup(home, text, "MUSIC").unwrap(),
            Some(PathBuf::from("/data/\"Música\""))
        );
        assert_eq!(lookup(home, text, "DOWNLOAD").unwrap(), None);
        for bad in [
            "XDG_DOWNLOAD_DIR=\"$(touch /tmp/x)\"",
            "XDG_DOWNLOAD_DIR=\"$HOME/../x\"",
            "XDG_DOWNLOAD_DIR=relative",
            "XDG_DOWNLOAD_DIR=\"\\n\"",
        ] {
            assert!(lookup(home, bad, "DOWNLOAD").is_err(), "{bad}");
        }
    }
}
