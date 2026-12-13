//! MIME dispatch, explicit run prompts and cancellable property inspection.
use super::*;
use crate::jobs::{Stamp, Target};
use hextk::uri_launcher::{DesktopAppRegistry, DesktopDirectories, query_file_content_type};
use std::{
    collections::{BTreeMap, HashSet},
    process::{Command, Stdio},
    time::UNIX_EPOCH,
};

#[derive(Clone, Debug)]
pub struct Handler {
    pub id: String,
    pub name: String,
    pub desktop: Target,
    pub recommended: bool,
    pub default: bool,
}
#[derive(Clone, Debug)]
pub struct Chooser {
    pub mime: String,
    pub handlers: Vec<Handler>,
    pub items: Vec<Target>,
}
#[derive(Clone, Debug)]
pub struct Prompt {
    followed: Stamp,
    pub item: Target,
    pub desktop: bool,
    pub trusted: bool,
    pub executable: bool,
}
#[derive(Default, Debug)]
pub struct Plan {
    pub folders: Vec<PathBuf>,
    pub prompts: Vec<Prompt>,
    pub choices: Vec<Chooser>,
    pub errors: Vec<String>,
    pub opened: usize,
}
fn mime(path: &Path) -> io::Result<String> {
    query_file_content_type(&DesktopDirectories::from_environment(), path)
}
fn desktop_path(dirs: &DesktopDirectories, id: &str) -> Option<PathBuf> {
    if !id.ends_with(".desktop") || id.contains('/') || id.starts_with('-') {
        return None;
    }
    for base in &dirs.data {
        let applications = base.join("applications");
        let flat = applications.join(id);
        if flat.is_file() {
            return Some(flat);
        }
        for (i, _) in id.match_indices('-') {
            let nested = applications.join(&id[..i]).join(&id[i + 1..]);
            if nested.is_file() {
                return Some(nested);
            }
        }
    }
    None
}
pub fn chooser(mime: String, items: Vec<Target>) -> Chooser {
    let dirs = DesktopDirectories::from_environment();
    let registry = DesktopAppRegistry::new(&dirs);
    let mut ids: Vec<_> = registry.default_for_type(&mime).into_iter().collect();
    ids.extend(registry.recommended_for_type(&mime));
    ids.extend(registry.fallback_for_type(&mime));
    let apps = registry.applications();
    let default = registry.default_for_type(&mime);
    let recommended: HashSet<_> = ids.iter().cloned().collect();
    let mut others: Vec<_> = apps
        .iter()
        .filter(|app| app.opens_files && !recommended.contains(&app.id))
        .collect();
    others.sort_by_key(|a| a.name.to_lowercase());
    ids.extend(others.into_iter().map(|a| a.id.clone()));
    let mut seen = HashSet::new();
    let handlers = ids
        .into_iter()
        .filter_map(|id| {
            if !seen.insert(id.clone()) {
                return None;
            }
            let app = apps.iter().find(|a| a.id == id && a.opens_files)?;
            let desktop = Target::new(&desktop_path(&dirs, &id)?).ok()?;
            Some(Handler {
                recommended: recommended.contains(&id),
                default: default.as_ref() == Some(&id),
                id,
                name: app.name.clone(),
                desktop,
            })
        })
        .collect();
    Chooser {
        mime,
        items,
        handlers,
    }
}
fn gio(args: &[&OsStr]) -> io::Result<()> {
    let status = Command::new("/usr/bin/gio")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "Application service returned {status}"
        )))
    }
}
impl Chooser {
    pub fn set_default(&self, index: usize) -> io::Result<()> {
        let h = self
            .handlers
            .get(index)
            .ok_or_else(|| io::Error::other("Application unavailable"))?;
        h.desktop.check()?;
        gio(&[OsStr::new("mime"), self.mime.as_ref(), h.id.as_ref()])
    }
    /// Treat the user's command as argv. Each path is a separate literal argument.
    pub fn once(&self, argv: &[String]) -> io::Result<usize> {
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| io::Error::other("Enter a program"))?;
        for item in &self.items {
            item.check()?;
        }
        let mut child = Command::new(program)
            .args(args)
            .args(self.items.iter().map(|i| &i.path))
            .stdin(Stdio::null())
            .spawn()?;
        std::thread::Builder::new()
            .name("thunar-open".into())
            .spawn(move || {
                let _ = child.wait();
            })?;
        Ok(self.items.len())
    }
    pub fn choose(&self, index: usize, remember: bool) -> io::Result<usize> {
        let handler = self
            .handlers
            .get(index)
            .ok_or_else(|| io::Error::other("No matching application"))?;
        handler.desktop.check()?;
        let mut args = vec![OsStr::new("launch"), handler.desktop.path.as_os_str()];
        for item in &self.items {
            item.check()?;
            args.push(item.path.as_os_str());
        }
        gio(&args)?;
        if remember {
            self.set_default(index)?;
        }
        Ok(self.items.len())
    }
}
fn trusted(path: &Path) -> bool {
    Command::new("/usr/bin/gio")
        .args(["info", "-a", "metadata::trusted"])
        .arg(path)
        .output()
        .is_ok_and(|o| {
            o.status.success()
                && String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .any(|s| s.trim() == "metadata::trusted: true")
        })
}
impl Prompt {
    /// File selection never calls this directly. Only the explicit Run action does.
    pub fn run(&self) -> io::Result<()> {
        self.item.check()?;
        if Stamp::from(&self.item.path.metadata()?) != self.followed {
            return Err(io::Error::other("The selected executable changed"));
        }
        if self.desktop {
            return gio(&["launch".as_ref(), self.item.path.as_os_str()]);
        }
        if !self.executable {
            return Err(io::Error::other("The file is not executable"));
        }
        let mut child = Command::new(&self.item.path)
            .current_dir(self.item.path.parent().unwrap_or(Path::new("/")))
            .stdin(Stdio::null())
            .spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}
pub fn activate(items: Vec<Target>, ask: bool, stop: &AtomicBool) -> io::Result<Plan> {
    let mut plan = Plan::default();
    let mut grouped: BTreeMap<String, Vec<Target>> = BTreeMap::new();
    for item in items {
        check_running(stop)?;
        let path = &item.path;
        let inspect = (|| -> io::Result<()> {
            let m = path.metadata()?;
            // Adding a child changes directory timestamps, not the folder selected for navigation.
            if m.is_dir() && !path.is_symlink() {
                if (m.dev(), m.ino()) != (item.stamp.dev, item.stamp.ino) {
                    return Err(io::Error::other("Folder replaced"));
                }
            } else {
                item.check()?
            }
            if m.is_dir() {
                plan.folders.push(path.clone());
                return Ok(());
            }
            if !m.is_file() {
                return Err(io::Error::other("Unsupported special file"));
            }
            let kind = mime(path)?;
            let desktop =
                path.extension().is_some_and(|x| x == "desktop") || kind == "application/x-desktop";
            let executable = m.mode() & 0o111 != 0;
            if !ask && (desktop || executable) {
                plan.prompts.push(Prompt {
                    item: item.clone(),
                    followed: Stamp::from(&m),
                    desktop,
                    executable,
                    trusted: trusted(path),
                });
            } else {
                grouped.entry(kind).or_default().push(item.clone())
            }
            Ok(())
        })();
        if let Err(e) = inspect {
            plan.errors.push(format!("{} — {e}", path.display()))
        }
    }
    let registry = DesktopAppRegistry::new(&DesktopDirectories::from_environment());
    for (kind, mut files) in grouped {
        check_running(stop)?;
        files.retain(|f| match f.check() {
            Ok(()) => true,
            Err(e) => {
                plan.errors.push(format!("{} — {e}", f.path.display()));
                false
            }
        });
        if files.is_empty() {
            continue;
        }
        let default = registry.default_for_type(&kind);
        let choice = chooser(kind, files);
        if let Some(index) = choice
            .handlers
            .iter()
            .position(|h| Some(&h.id) == default.as_ref())
            .filter(|_| !ask)
        {
            check_running(stop)?;
            match choice.choose(index, false) {
                Ok(n) => plan.opened += n,
                Err(e) => {
                    for t in choice.items {
                        plan.errors.push(format!("{} — {e}", t.path.display()))
                    }
                }
            }
        } else {
            plan.choices.push(choice)
        }
    }
    Ok(plan)
}

#[derive(Default, Debug)]
pub struct Properties {
    pub count: usize,
    pub bytes: u128,
    pub skipped: usize,
    pub mode: u32,
    pub mixed: u32,
    pub provider: Vec<String>,
    pub owner: Option<u32>,
    pub group: Option<u32>,
    pub lines: Vec<String>,
}
pub fn properties(items: &[Target], stop: &AtomicBool) -> io::Result<Properties> {
    let mut data = Properties::default();
    let mut seen = HashSet::new();
    let mut pending = vec![];
    for (i, item) in items.iter().enumerate() {
        check_running(stop)?;
        item.check()?;
        let path = &item.path;
        let m = path.symlink_metadata()?;
        if i == 0 {
            data.owner = Some(m.uid());
            data.group = Some(m.gid());
            data.mode = m.mode() & 0o777
        } else {
            if data.owner != Some(m.uid()) {
                data.owner = None
            }
            if data.group != Some(m.gid()) {
                data.group = None
            }
        }
        data.mixed |= (data.mode ^ m.mode()) & 0o777;
        if items.len() == 1 {
            let kind = if m.is_symlink() {
                format!("Link → {}", display(fs::read_link(path)?.as_os_str()))
            } else {
                mime(path).unwrap_or_else(|_| "Unknown type".into())
            };
            data.lines.push(kind);
            data.lines.push(format!(
                "Owner {} · Group {} · Mode {:04o}",
                m.uid(),
                m.gid(),
                m.mode() & 0o7777
            ));
            for (name, t) in [
                ("Modified", m.modified()),
                ("Accessed", m.accessed()),
                ("Created", m.created()),
            ] {
                if let Some(d) = t.ok().and_then(|v| v.duration_since(UNIX_EPOCH).ok()) {
                    data.lines
                        .push(format!("{name} {} UTC", view::utc(d.as_secs())))
                }
            }
        }
        pending.push((path.clone(), m.dev()));
    }
    while let Some((p, dev)) = pending.pop() {
        check_running(stop)?;
        let Ok(m) = p.symlink_metadata() else {
            data.skipped += 1;
            continue;
        };
        if !seen.insert((m.dev(), m.ino())) {
            continue;
        }
        data.count += 1;
        if m.is_dir() && m.dev() == dev {
            let Ok(children) = fs::read_dir(&p) else {
                data.skipped += 1;
                continue;
            };
            for item in children {
                check_running(stop)?;
                match item {
                    Ok(item) => pending.push((item.path(), dev)),
                    Err(_) => data.skipped += 1,
                }
            }
        } else {
            data.bytes += m.len() as u128
        }
    }
    Ok(data)
}
