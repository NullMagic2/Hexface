//! Versioned declarative providers. Never load native ThunarX shared objects.
use super::*;
use crate::jobs::Target;
use serde_json::Value;
use std::{
    io::Read,
    process::{Command, Stdio},
};
fn bad(msg: &str) -> io::Error {
    io::Error::other(msg)
}
#[derive(Debug, Clone)]
pub struct ActionDef {
    pub name: String,
    pub argv: Vec<String>,
    pub pattern: String,
    pub kinds: Vec<String>,
}
impl ActionDef {
    pub fn matches(&self, items: &[Target]) -> bool {
        if items.is_empty() {
            return false;
        }
        let dirs = hextk::uri_launcher::DesktopDirectories::from_environment();
        items.iter().all(|item| {
            let p = &item.path;
            if !p.file_name().is_some_and(|n| {
                self.pattern
                    .split(';')
                    .any(|pat| view::matches_pattern(pat, &n.to_string_lossy()))
            }) {
                return false;
            }
            if self.kinds.is_empty() {
                return true;
            }
            let mime = if p.is_dir() {
                "inode/directory".into()
            } else {
                hextk::uri_launcher::query_file_content_type(&dirs, p).unwrap_or_default()
            };
            let kind = match mime.split('/').next().unwrap_or("") {
                "inode" if p.is_dir() => "directories",
                "text" => "text-files",
                "image" => "image-files",
                "audio" => "audio-files",
                "video" => "video-files",
                _ => "other-files",
            };
            self.kinds.iter().any(|k| {
                k == kind
                    || k == &mime
                    || k.strip_suffix("/*")
                        .is_some_and(|prefix| mime.starts_with(&format!("{prefix}/")))
            })
        })
    }
    pub fn expand(&self, items: &[Target]) -> io::Result<Vec<OsString>> {
        if items.is_empty()
            || self
                .argv
                .first()
                .is_none_or(|v| v.is_empty() || v.contains('%'))
        {
            return Err(bad("Missing command or selection"));
        }
        for item in items {
            item.check()?;
        }
        let mut args = vec![];
        for token in &self.argv {
            let mut part = OsString::new();
            let mut chars = token.chars();
            let mut many = false;
            while let Some(c) = chars.next() {
                if c != '%' {
                    part.push(c.to_string());
                    continue;
                }
                let code = chars.next().ok_or_else(|| bad("Incomplete placeholder"))?;
                if code == '%' {
                    part.push("%");
                    continue;
                }
                many = code.is_ascii_uppercase();
                if many && token.len() != 2 {
                    return Err(bad("List placeholders must be separate arguments"));
                }
                for item in items {
                    let path = &item.path;
                    let value = match code.to_ascii_lowercase() {
                        'f' => path.as_os_str().to_owned(),
                        'n' => path
                            .file_name()
                            .ok_or_else(|| bad("Missing name"))?
                            .to_owned(),
                        'd' => path
                            .parent()
                            .ok_or_else(|| bad("Missing parent"))?
                            .as_os_str()
                            .to_owned(),
                        'u' => uri(path)?.into(),
                        _ => return Err(bad("Unknown placeholder")),
                    };
                    if many {
                        args.push(value)
                    } else {
                        part.push(value);
                        break;
                    }
                }
            }
            if !many {
                args.push(part)
            }
        }
        Ok(args)
    }
    pub fn run(&self, items: &[Target]) -> io::Result<()> {
        if !self.matches(items) {
            return Err(bad("Action no longer matches"));
        }
        let argv = self.expand(items)?;
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]).stdin(Stdio::null());
        if let Some(p) = items[0].path.parent() {
            cmd.current_dir(p);
        }
        let mut child = cmd.spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}
#[derive(Default, Debug)]
pub struct Providers {
    pub actions: Vec<ActionDef>,
    pub properties: Vec<String>,
    pub preferences: Vec<String>,
    pub rules: Vec<(String, String)>,
    pub issues: Vec<String>,
}
fn read(p: &Path) -> io::Result<String> {
    let m = p.symlink_metadata()?;
    if !m.is_file() || m.len() > 262144 {
        return Err(bad("Expected a small regular file"));
    }
    let mut s = String::new();
    fs::File::open(p)?.take(262145).read_to_string(&mut s)?;
    if s.len() > 262144 {
        return Err(bad("Provider too large"));
    }
    Ok(s)
}
fn strings(v: &Value) -> io::Result<Vec<String>> {
    v.as_array()
        .ok_or_else(|| bad("Expected string list"))?
        .iter()
        .map(|s| {
            s.as_str()
                .map(str::to_owned)
                .ok_or_else(|| bad("Invalid string"))
        })
        .collect()
}
impl Providers {
    fn load(&mut self, path: &Path) -> io::Result<()> {
        if path.extension() != Some(OsStr::new("json")) {
            return Err(bad("Unsupported native ThunarX or unknown provider"));
        }
        let v: Value = serde_json::from_str(&read(path)?)?;
        if v["version"] != 1 {
            return Err(bad("Unsupported provider version"));
        }
        let name = v["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .ok_or_else(|| bad("Missing provider name"))?;
        let value = || {
            v["value"]
                .as_str()
                .ok_or_else(|| bad("Missing provider value"))
        };
        match v["kind"].as_str() {
            Some("menu") => {
                let argv = strings(&v["argv"])?;
                if argv.is_empty() {
                    return Err(bad("Missing provider command"));
                }
                self.actions.push(ActionDef {
                    name: name.into(),
                    argv,
                    pattern: v["pattern"].as_str().unwrap_or("*").into(),
                    kinds: if v["types"].is_null() {
                        vec![]
                    } else {
                        strings(&v["types"])?
                    },
                })
            }
            Some("property") => self.properties.push(format!("{name} · {}", value()?)),
            Some("preference") => self.preferences.push(format!("{name} · {}", value()?)),
            Some("rename") => self.rules.push((name.into(), value()?.into())),
            _ => return Err(bad("Unsupported capability")),
        }
        Ok(())
    }
    pub fn discover(dir: &Path) -> Self {
        let mut p = Self::default();
        if let Ok(entries) = fs::read_dir(dir) {
            let mut paths = entries
                .flatten()
                .take(128)
                .map(|e| e.path())
                .collect::<Vec<_>>();
            paths.sort();
            for path in paths {
                if let Err(e) = p.load(&path) {
                    p.issues.push(format!("{} — {e}", path.display()))
                }
            }
        }
        p
    }
    pub fn uca(&mut self, file: &Path, parse: impl Fn(&str) -> io::Result<Vec<String>>) {
        if !file.exists() {
            return;
        }
        let xml = match read(file) {
            Ok(v) => v,
            Err(e) => {
                self.issues.push(e.to_string());
                return;
            }
        };
        for raw in xml.split("<action>").skip(1).take(128) {
            let Some((body, _)) = raw.split_once("</action>") else {
                self.issues.push("Incomplete UCA entry".into());
                continue;
            };
            let field = |tag: &str| -> Option<String> {
                let s = body
                    .split_once(&format!("<{tag}>"))?
                    .1
                    .split_once(&format!("</{tag}>"))?
                    .0;
                Some(
                    s.replace("&quot;", "\"")
                        .replace("&apos;", "'")
                        .replace("&lt;", "<")
                        .replace("&gt;", ">")
                        .replace("&amp;", "&"),
                )
            };
            let (Some(name), Some(command)) = (field("name"), field("command")) else {
                self.issues.push("Missing UCA name or command".into());
                continue;
            };
            let kinds = [
                "directories",
                "audio-files",
                "image-files",
                "text-files",
                "video-files",
                "other-files",
            ]
            .into_iter()
            .filter(|k| body.contains(&format!("<{k}/>")) || body.contains(&format!("<{k} />")))
            .map(String::from)
            .collect();
            match parse(&command) {
                Ok(argv) => self.actions.push(ActionDef {
                    name,
                    argv,
                    pattern: field("patterns").unwrap_or("*".into()),
                    kinds,
                }),
                Err(e) => self.issues.push(format!("{name} — {e}")),
            }
        }
    }
}
pub fn wallpaper_key(output: &str, workspace: u32) -> io::Result<String> {
    if output.is_empty()
        || !output
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return Err(bad("Invalid monitor name"));
    }
    Ok(format!(
        "/backdrop/screen0/monitor{output}/workspace{workspace}/last-image"
    ))
}
pub fn extra_properties(item: &Target) -> io::Result<Vec<String>> {
    item.check()?;
    let mut lines = vec![];
    if item.path.extension() == Some(OsStr::new("desktop")) {
        for line in read(&item.path)?
            .lines()
            .filter(|l| {
                ["Name=", "Type=", "Exec=", "URL=", "Icon=", "Terminal="]
                    .iter()
                    .any(|k| l.starts_with(k))
            })
            .take(12)
        {
            lines.push(format!("Launcher · {}", display(line.as_ref())))
        }
    } else if let Some(key) = crate::preview::Key::for_row(
        item.path.parent().unwrap_or(Path::new("/")),
        &Entry {
            name: item.path.file_name().unwrap_or_default().into(),
            identity: Some((item.stamp.dev, item.stamp.ino)),
            directory: false,
            link: false,
            size: Some(item.stamp.size),
            modified: item.path.symlink_metadata()?.modified().ok(),
            hidden: false,
        },
        128,
    ) {
        if let Some((w, h)) = key.dimensions() {
            lines.push(format!("Image · {w} × {h} pixels"))
        }
    }
    Ok(lines)
}
