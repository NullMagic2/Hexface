//! Resolve selected desktop entries into argv without a shell. A job owns
//! just one output. Losing a visual never changes the service's active state.
use super::*;
use hexface_core::utils::desktop::{Exec, Fields, parse_arguments, unescape_value};
use std::{
    env, fs,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};
use surface::{Surface, Target};

#[derive(Clone, PartialEq, Eq, Debug)]
struct Theme {
    name: String,
    argv: Vec<String>,
    wayland: bool,
}
fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![];
    if let Some(path) = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
    {
        dirs.push(path)
    }
    dirs.extend(env::split_paths(
        &env::var_os("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into()),
    ));
    dirs.into_iter()
        .filter(|p| p.is_absolute())
        .take(32)
        .collect()
}
fn program(value: &str, engines: &[PathBuf]) -> Option<PathBuf> {
    let path = Path::new(value);
    if !path.is_absolute() && path.components().count() != 1 {
        return None;
    }
    for root in engines {
        let Ok(root) = root.canonicalize() else {
            continue;
        };
        let Ok(p) = root.join(path).canonicalize() else {
            continue;
        };
        if p.parent() == Some(&root)
            && p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        {
            return Some(p);
        }
    }
    None
}
fn entry(name: &str, extra: &str, dirs: &[PathBuf], engines: &[PathBuf]) -> Option<Theme> {
    if name.is_empty()
        || name.len() > 200
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return None;
    }
    let file = format!("{name}.desktop");
    let path = dirs
        .iter()
        .flat_map(|dir| {
            let apps = dir.join("applications");
            [
                apps.join(&file),
                apps.join("screensavers").join(&file),
                apps.join("screensavers")
                    .join(file.strip_prefix("screensavers-").unwrap_or(&file)),
            ]
        })
        .find(|path| path.is_file())?;
    if path.metadata().ok()?.len() > 65536 {
        return None;
    }
    let data = fs::read_to_string(path).ok()?;
    let mut props = BTreeMap::new();
    let mut in_entry = false;
    for line in data.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]"
        } else if in_entry {
            if let Some((k, v)) = line.split_once('=') {
                props.insert(k, v);
            }
        }
    }
    if props.get("Type") != Some(&"Application")
        || !props
            .get("Categories")?
            .split(';')
            .any(|c| c == "Screensaver")
    {
        return None;
    }
    if let Some(v) = props.get("TryExec") {
        program(v, engines)?;
    }
    let mut argv = Exec::parse(&unescape_value(props.get("Exec")?))
        .ok()?
        .expand(&Fields::default())
        .ok()?;
    argv[0] = program(argv.first()?, engines)?.to_str()?.into();
    if !extra.is_empty() {
        argv.extend(parse_arguments(extra, None).ok()?)
    }
    Some(Theme {
        name: name.into(),
        argv,
        wayland: props.get("X-Hexface-Wayland") == Some(&"true"),
    })
}
fn resolve(name: &str, extra: &str, wayland: bool) -> Option<Theme> {
    if visual::BUILTINS.contains(&name) {
        return Some(Theme {
            name: name.into(),
            argv: vec![],
            wayland: true,
        });
    }
    let engines = [
        "/usr/libexec/xfce4-screensaver",
        "/usr/lib/xfce4-screensaver",
        "/usr/libexec/xscreensaver",
        "/usr/lib/xscreensaver",
        "/usr/local/libexec/xfce4-screensaver",
    ]
    .map(PathBuf::from);
    entry(name, extra, &data_dirs(), &engines).filter(|theme| !wayland || theme.wayland)
}
struct Job {
    target: Target,
    child: Option<Child>,
}
impl Job {
    fn launch(target: Target, theme: &Theme, options: &visual::Options) -> io::Result<Self> {
        let mut cmd = if theme.argv.is_empty() {
            let mut cmd = Command::new(env::current_exe()?);
            if theme.name == visual::SQUARES {
                cmd.arg("--popsquares");
            } else {
                cmd.arg("--visual").arg(&theme.name);
            }
            cmd.arg(target.id.to_string());
            cmd
        } else {
            let mut cmd = Command::new(&theme.argv[0]);
            cmd.args(&theme.argv[1..]);
            cmd
        };
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HEXFACE_SAVER_OUTPUT", target.id.to_string());
        if theme.argv.is_empty() {
            options.export(&mut cmd, &theme.name)
        }
        for key in [
            "HOME",
            "LANG",
            "LC_ALL",
            "XDG_RUNTIME_DIR",
            "XDG_DATA_HOME",
            "XDG_DATA_DIRS",
            "XDG_CONFIG_HOME",
            "XAUTHORITY",
        ] {
            if let Some(value) = env::var_os(key) {
                cmd.env(key, value);
            }
        }
        if let Some(window) = target.window {
            cmd.env("DISPLAY", env::var("DISPLAY").map_err(other)?)
                .env("XSCREENSAVER_WINDOW", format!("0x{window:X}"));
        } else {
            cmd.env(
                "WAYLAND_DISPLAY",
                env::var("WAYLAND_DISPLAY").map_err(other)?,
            );
        }
        let child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .process_group(0)
            .spawn()?;
        Ok(Self {
            target,
            child: Some(child),
        })
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
#[derive(Default)]
pub struct Jobs {
    selected: Option<Theme>,
    running: BTreeMap<u32, Job>,
    next: Option<Instant>,
    check: Option<Instant>,
}
impl Jobs {
    pub fn name(&self) -> &str {
        self.selected.as_ref().map_or("", |t| t.name.as_str())
    }
    pub fn count(&self) -> u32 {
        self.running.values().filter(|j| j.child.is_some()).count() as u32
    }
    pub fn clear(&mut self, surface: &mut Surface) {
        for (_, job) in std::mem::take(&mut self.running) {
            let target = job.target;
            drop(job);
            let _ = surface.blank(target);
        }
    }
    pub fn sync(
        &mut self,
        surface: &mut Surface,
        targets: &[Target],
        prefs: &Prefs,
        throttle: bool,
        cycle: bool,
    ) {
        let now = Instant::now();
        let advance = cycle || self.next.is_some_and(|t| now >= t);
        if advance || self.check.is_none_or(|t| now >= t) {
            self.check = Some(now + Duration::from_secs(1));
            let native = surface.native();
            let mut choices = if prefs.enabled && prefs.mode != 0 {
                prefs
                    .themes
                    .iter()
                    .take(if prefs.mode == 2 { 1 } else { 64 })
                    .filter_map(|(n, a)| resolve(n, a, native))
                    .collect::<Vec<_>>()
            } else {
                vec![]
            };
            let selected = if !advance && choices.iter().any(|t| Some(t) == self.selected.as_ref())
            {
                self.selected.clone()
            } else {
                if choices.len() > 1 {
                    choices.retain(|t| t.name != self.name())
                }
                let seed = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .subsec_nanos();
                choices.get(seed as usize % choices.len().max(1)).cloned()
            };
            if advance || selected != self.selected {
                self.clear(surface);
                self.selected = selected;
                self.next =
                    (prefs.mode == 1 && self.selected.is_some()).then_some(now + prefs.cycle);
            }
        }
        if throttle || self.selected.is_none() {
            self.clear(surface);
            return;
        }
        self.running.retain(|_, j| targets.contains(&j.target));
        for &target in targets {
            if let Some(job) = self.running.get_mut(&target.id) {
                if let Some(child) = &mut job.child {
                    if matches!(child.try_wait(), Ok(Some(_))) {
                        job.child = None;
                        let _ = surface.blank(target);
                    }
                }
                continue;
            }
            let Some(theme) = &self.selected else {
                continue;
            };
            // Record failed launches too. Retry only on cycle or a new output.
            let job = Job::launch(target, theme, &prefs.options).unwrap_or_else(|e| {
                eprintln!("Saver theme unavailable: {e}");
                Job {
                    target,
                    child: None,
                }
            });
            self.running.insert(target.id, job);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_and_untrusted_theme_fall_back() {
        let root = env::temp_dir().join(format!("hexface-theme-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("applications")).unwrap();
        let file = root.join("applications/a.desktop");
        let executable = root.join("demo");
        fs::write(&executable, "").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let get = || {
            entry(
                "a",
                "--size 3",
                std::slice::from_ref(&root),
                std::slice::from_ref(&root),
            )
        };
        let descriptor = "[Desktop Entry]\nType=Application\nCategories=Screensaver;\nExec=";
        fs::write(&file, format!("{descriptor}/bin/sh")).unwrap();
        assert!(get().is_none());
        fs::write(&file, format!("{descriptor}demo --name \"a b\"")).unwrap();
        assert_eq!(get().unwrap().argv[1..], ["--name", "a b", "--size", "3"]);
        fs::remove_file(file).unwrap();
        assert!(get().is_none());
        fs::remove_dir_all(root).unwrap();
    }
}

pub fn wayland_available(name: &str) -> bool {
    cfg!(feature = "native-wayland") && resolve(name, "", true).is_some()
}

pub fn catalog() -> Vec<String> {
    let mut names = std::collections::BTreeSet::new();
    for dir in data_dirs() {
        let Ok(entries) = fs::read_dir(dir.join("applications/screensavers")) else {
            continue;
        };
        for e in entries.flatten().take(256) {
            let Some(file) = e.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if let Some(stem) = file.strip_suffix(".desktop") {
                let name = format!("screensavers-{stem}");
                if resolve(&name, "", false).is_some() {
                    names.insert(name);
                }
            }
        }
    }
    visual::BUILTINS
        .into_iter()
        .map(str::to_owned)
        .chain(names)
        .collect()
}
// Invoked by the UI in a disposable Xvfb. Give the visual its own child
// drawable. Never send Activate, Cycle or Lock to the running saver.
pub fn preview(name: &str) -> io::Result<()> {
    use super::super::xdisplay::{checked, query, words};
    use crate::native_wire::NativeWire;
    use std::io::Write;
    let theme = resolve(name, "", false).ok_or_else(|| other("Theme unavailable"))?;
    let mut x = NativeWire::connect(&env::var("DISPLAY").map_err(other)?)?;
    let id = x.resource_base | 1;
    let body = words(&[id, x.root, 0, 288 | (144 << 16), 1 << 16, x.visual, 2, 0]);
    let depth = x.depth;
    checked(&mut x, 1, depth, body)?;
    checked(&mut x, 8, 0, words(&[id]))?;
    let mut job = Job::launch(
        Target {
            id: 0,
            window: Some(id),
            width: 288,
            height: 144,
        },
        &theme,
        &visual::Options::environment(),
    )?;
    let mut stdout = io::stdout().lock();
    for _ in 0..24 {
        std::thread::sleep(Duration::from_millis(125));
        if job
            .child
            .as_mut()
            .ok_or_else(|| other("No preview"))?
            .try_wait()?
            .is_some()
        {
            return Err(other("Preview exited"));
        }
        let r = query(&mut x, 73, 2, words(&[id, 0, 288 | (144 << 16), u32::MAX]))?;
        if r.0.len() != 32 + 288 * 144 * 4 {
            return Err(other("Invalid preview buffer"));
        }
        stdout.write_all(&r.0[32..])?;
        stdout.flush()?;
    }
    Ok(())
}
