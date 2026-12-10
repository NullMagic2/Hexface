//! Source-selected file-manager calls and executable classification. No display label executes.
use super::{Target, bad};
use crate::{desktop_bus::BusValue as B, uri_launcher::DesktopDirectories};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    Open,
    Reveal,
    Properties,
    OpenWith {
        open: bool,
        preselect_default: bool,
    },
    Rename,
    BulkRename,
    Trash,
    Delete,
    EmptyTrash,
    QueryTrash,
    CreateFile {
        parent: PathBuf,
        content_type: String,
    },
    CreateFromTemplate {
        parent: PathBuf,
        template: PathBuf,
    },
    Preferences,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Classification {
    Directory,
    Desktop { working_directory: String },
    Executable,
    Mime(String),
}
#[derive(Clone, Debug, PartialEq)]
pub struct WireCall {
    pub service: &'static str,
    pub path: &'static str,
    pub interface: &'static str,
    pub member: &'static str,
    pub body: Vec<B>,
    pub boolean_reply: bool,
}
pub const FDO: &str = "org.freedesktop.FileManager1";
pub const FDO_PATH: &str = "/org/freedesktop/FileManager1";
fn array(uris: impl IntoIterator<Item = String>) -> B {
    B::Array {
        element_signature: "s".into(),
        values: uris.into_iter().map(B::String).collect(),
    }
}
fn string(s: impl Into<String>) -> B {
    B::String(s.into())
}
fn text(s: &str) -> io::Result<()> {
    if s.len() > 16384 || s.contains('\0') {
        return Err(bad("File-manager string bound"));
    }
    Ok(())
}
fn uri(path: &Path) -> io::Result<String> {
    if !path.is_absolute() {
        return Err(bad("File-manager path must be absolute"));
    }
    super::super::policy::file_uri(path).map_err(bad)
}
fn cwd(t: &Target) -> io::Result<String> {
    t.path
        .as_deref()
        .and_then(Path::parent)
        .and_then(Path::to_str)
        .map(str::to_owned)
        .ok_or_else(|| bad("File-manager parent encoding"))
}
/// Typed frozen XML signatures. Broader operation UI/persistence remains separately gated.
pub fn wire(
    operation: &Operation,
    targets: &[Target],
    display: &str,
    time: u32,
    fdo: bool,
    classifications: &[Classification],
) -> io::Result<Vec<WireCall>> {
    text(display)?;
    let startup = format!("_TIME{time}");
    let uris = || array(targets.iter().map(|t| t.uri.clone()));
    let base = |member, body| WireCall {
        service: super::SERVICE,
        path: super::PATH,
        interface: super::SERVICE,
        member,
        body,
        boolean_reply: false,
    };
    let fdo_call = |member| WireCall {
        service: FDO,
        path: FDO_PATH,
        interface: FDO,
        member,
        body: vec![uris(), string(&startup)],
        boolean_reply: false,
    };
    let context = || vec![string(display), string(&startup)];
    let single = || {
        targets
            .first()
            .filter(|_| targets.len() == 1)
            .ok_or_else(|| bad("Operation requires one current target"))
    };
    let nonempty = || {
        if targets.is_empty() || targets.len() > 512 {
            Err(bad("File-manager target bound"))
        } else {
            Ok(())
        }
    };
    let mut calls = vec![];
    match operation {
        Operation::Open => {
            nonempty()?;
            if classifications.len() != targets.len() {
                return Err(bad("Missing activation classification"));
            }
            if fdo
                && classifications
                    .iter()
                    .all(|c| *c == Classification::Directory)
            {
                calls.push(fdo_call("ShowFolders"));
                return Ok(calls);
            }
            for (t, c) in targets.iter().zip(classifications) {
                let call = match c {
                    Classification::Directory if fdo => WireCall {
                        service: FDO,
                        path: FDO_PATH,
                        interface: FDO,
                        member: "ShowFolders",
                        body: vec![array([t.uri.clone()]), string(&startup)],
                        boolean_reply: false,
                    },
                    Classification::Directory => base(
                        "DisplayFolder",
                        vec![string(&t.uri), string(display), string(&startup)],
                    ),
                    Classification::Desktop { working_directory } => {
                        text(working_directory)?;
                        base(
                            "Execute",
                            vec![
                                string(working_directory),
                                string(&t.uri),
                                array([]),
                                string(display),
                                string(&startup),
                            ],
                        )
                    }
                    Classification::Executable => base(
                        "Execute",
                        vec![
                            string(""),
                            string(&t.uri),
                            array([]),
                            string(display),
                            string(&startup),
                        ],
                    ),
                    Classification::Mime(_) => base(
                        "LaunchFiles",
                        vec![
                            string(cwd(t)?),
                            array([t.uri.clone()]),
                            string(display),
                            string(&startup),
                        ],
                    ),
                };
                calls.push(call);
            }
        }
        Operation::Reveal => {
            nonempty()?;
            if fdo {
                calls.push(fdo_call("ShowItems"));
            } else {
                for t in targets {
                    let parent = t
                        .path
                        .as_deref()
                        .and_then(Path::parent)
                        .ok_or_else(|| bad("Reveal needs a local parent"))?;
                    let filename = t
                        .path
                        .as_deref()
                        .and_then(Path::file_name)
                        .and_then(|n| n.to_str())
                        .ok_or_else(|| bad("Reveal filename encoding"))?;
                    calls.push(base(
                        "DisplayFolderAndSelect",
                        vec![
                            string(uri(parent)?),
                            string(filename),
                            string(display),
                            string(&startup),
                        ],
                    ));
                }
            }
        }
        Operation::Properties => {
            nonempty()?;
            if fdo && (targets.len() > 1) {
                calls.push(fdo_call("ShowItemProperties"));
            } else if targets.len() == 1 {
                calls.push(base(
                    "DisplayFileProperties",
                    vec![string(&targets[0].uri), string(display), string(&startup)],
                ));
            } else if fdo {
                calls.push(fdo_call("ShowItemProperties"));
            } else {
                return Err(bad("Multiple properties require FileManager1"));
            }
        }
        Operation::OpenWith {
            open,
            preselect_default,
        } => {
            let t = single()?;
            calls.push(base(
                "DisplayApplicationChooserDialog",
                vec![
                    string(&t.uri),
                    B::Bool(*open),
                    B::Bool(*preselect_default),
                    string(display),
                    string(&startup),
                ],
            ));
        }
        Operation::Rename => {
            let t = single()?;
            calls.push(base(
                "RenameFile",
                vec![string(&t.uri), string(display), string(&startup)],
            ));
        }
        Operation::BulkRename => {
            nonempty()?;
            let parent = cwd(&targets[0])?;
            let mut names = vec![];
            for t in targets {
                if cwd(t)? != parent {
                    return Err(bad("Bulk rename requires one parent"));
                }
                names.push(
                    t.path
                        .as_deref()
                        .and_then(Path::file_name)
                        .and_then(|n| n.to_str())
                        .ok_or_else(|| bad("Bulk filename encoding"))?
                        .into(),
                );
            }
            let mut call = base(
                "BulkRename",
                vec![
                    string(parent),
                    array(names),
                    B::Bool(false),
                    string(display),
                    string(&startup),
                ],
            );
            call.interface = "org.xfce.Thunar";
            calls.push(call);
        }
        Operation::Trash | Operation::Delete => {
            nonempty()?;
            let mut call = if *operation == Operation::Trash {
                base(
                    "MoveToTrash",
                    vec![uris(), string(display), string(&startup)],
                )
            } else {
                base(
                    "UnlinkFiles",
                    vec![string(""), uris(), string(display), string(&startup)],
                )
            };
            if *operation == Operation::Trash {
                call.interface = "org.xfce.Trash";
            }
            calls.push(call);
        }
        Operation::EmptyTrash | Operation::QueryTrash => {
            let mut call = base(
                if *operation == Operation::EmptyTrash {
                    "EmptyTrash"
                } else {
                    "QueryTrash"
                },
                if *operation == Operation::EmptyTrash {
                    context()
                } else {
                    vec![]
                },
            );
            call.interface = "org.xfce.Trash";
            call.boolean_reply = *operation == Operation::QueryTrash;
            calls.push(call);
        }
        Operation::CreateFile {
            parent,
            content_type,
        } => {
            text(content_type)?;
            calls.push(base(
                "CreateFile",
                vec![
                    string(uri(parent)?),
                    string(content_type),
                    string(display),
                    string(&startup),
                ],
            ));
        }
        Operation::CreateFromTemplate { parent, template } => calls.push(base(
            "CreateFileFromTemplate",
            vec![
                string(uri(parent)?),
                string(uri(template)?),
                string(display),
                string(&startup),
            ],
        )),
        Operation::Preferences => calls.push(base("DisplayPreferencesDialog", context())),
    }
    Ok(calls)
}
fn unescape(s: &str) -> io::Result<String> {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            out.push(match chars.next() {
                Some('s') => ' ',
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                Some('\\') => '\\',
                _ => return Err(bad("Invalid launcher Path escape")),
            });
        } else {
            out.push(c);
        }
    }
    Ok(out)
}
/// Only inspect Path; launcher Exec/URL, trust prompts and actual execution remain backend-owned.
pub fn desktop_working_directory(bytes: &[u8], desktop: &Path) -> io::Result<String> {
    if bytes.len() > 64 * 1024 {
        return Err(bad("Launcher size bound"));
    }
    let text = std::str::from_utf8(bytes).map_err(bad)?;
    if text.contains('\0') {
        return Err(bad("Launcher NUL"));
    }
    let mut active = false;
    let mut group = false;
    let mut path = None;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            active = line == "[Desktop Entry]";
            if active {
                if group {
                    return Err(bad("Duplicate desktop entry group"));
                }
                group = true;
            }
            continue;
        }
        if active {
            if let Some((key, value)) = line.split_once('=') {
                if key.trim() == "Path" {
                    if path.is_some() {
                        return Err(bad("Duplicate launcher Path"));
                    }
                    path = Some(unescape(value.trim_start())?);
                }
            }
        }
    }
    let value = path
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| desktop.to_string_lossy().into_owned());
    if !group || !Path::new(&value).is_absolute() || value.chars().any(char::is_control) {
        return Err(bad(
            "Launcher requires an absolute, literal working directory",
        ));
    }
    Ok(value)
}
fn is_a(dirs: &DesktopDirectories, mime: &str, parent: &str) -> io::Result<bool> {
    if mime == parent {
        return Ok(true);
    }
    let mut parents = BTreeMap::<String, Vec<String>>::new();
    for dir in &dirs.data {
        let bytes =
            match super::super::icon_metadata::read(&dir.join("mime/subclasses"), 1024 * 1024) {
                Ok(b) => b,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
        let text = std::str::from_utf8(&bytes).map_err(bad)?;
        for line in text.lines().filter(|l| !l.starts_with('#')) {
            let mut fields = line.split_whitespace();
            if let (Some(a), Some(b), None) = (fields.next(), fields.next(), fields.next()) {
                parents.entry(a.into()).or_default().push(b.into());
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut todo = vec![mime.to_owned()];
    while let Some(m) = todo.pop() {
        if m == parent {
            return Ok(true);
        }
        if !seen.insert(m.clone()) {
            continue;
        }
        if seen.len() > 4096 {
            return Err(bad("MIME inheritance bound"));
        }
        todo.extend(parents.get(&m).into_iter().flatten().cloned());
    }
    Ok(false)
}
#[allow(unsafe_code)]
mod access {
    use std::{os::unix::ffi::OsStrExt, path::Path};
    unsafe extern "C" {
        fn faccessat(fd: i32, path: *const std::ffi::c_char, mode: i32, flags: i32) -> i32;
    }
    pub fn executable(path: &Path) -> bool {
        let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: a live NUL-terminated path, effective-user access and Linux X_OK constants.
        unsafe { faccessat(-100, path.as_ptr(), 1, 0x200) == 0 }
    }
}
pub fn classify(
    target: &Target,
    dirs: &DesktopDirectories,
    desktop: &Path,
) -> io::Result<Classification> {
    target.current()?;
    if target.directory {
        return Ok(Classification::Directory);
    }
    let path = target
        .path
        .as_deref()
        .ok_or_else(|| bad("Executable/MIME target needs a local path"))?;
    if !std::fs::metadata(path)?.is_file() {
        return Err(bad("Activation target must be a regular file or directory"));
    }
    let mime = crate::uri_launcher::query_file_content_type(dirs, path)?;
    let result = if mime == "application/x-desktop"
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_none_or(|n| !n.ends_with(".directory"))
    {
        let bytes = super::super::icon_metadata::read(path, 64 * 1024)?;
        Classification::Desktop {
            working_directory: desktop_working_directory(&bytes, desktop)?,
        }
    } else if access::executable(path)
        && (is_a(dirs, &mime, "application/x-executable")?
            || is_a(dirs, &mime, "application/x-shellscript")?)
    {
        Classification::Executable
    } else {
        Classification::Mime(mime)
    };
    target.current()?;
    Ok(result)
}
