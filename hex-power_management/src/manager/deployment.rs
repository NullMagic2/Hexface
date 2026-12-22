//! Opt-in, per-user managed session selection. Only the final rename changes
//! the active pair. Unmanaged XDG entries and Xfconf profiles stay untouched.
use super::*;
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        io::AsRawFd,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

const ROLES: [&str; 2] = ["hex-screensaver", "hex-power-manager"];
const RETAINED: &str = "retained";

fn directory(prefix: &Path) -> io::Result<PathBuf> {
    if !prefix.is_absolute() || prefix.canonicalize()? != prefix || !prefix.is_dir() {
        return Err(invalid("expected an existing absolute managed prefix"));
    }
    Ok(prefix.join(".hexface-power"))
}
fn private(dir: &Path) -> io::Result<()> {
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.mode() & 0o077 != 0 || meta.uid() != fs::metadata("/proc/self")?.uid()
    {
        return Err(invalid(
            "expected a private user-owned deployment directory",
        ));
    }
    Ok(())
}

fn digest(path: &Path) -> io::Result<String> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.mode() & 0o100 == 0 || meta.mode() & 0o6002 != 0 {
        return Err(invalid("invalid service executable"));
    }
    let output = Command::new("/usr/bin/sha256sum")
        .stdin(File::open(path)?)
        .output()?;
    let sum = String::from_utf8(output.stdout).map_err(other)?;
    let sum = sum.split_whitespace().next().unwrap_or("");
    if !output.status.success() || sum.len() != 64 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(other("cannot verify service image"));
    }
    Ok(sum.into())
}
fn selection(root: &Path) -> io::Result<[String; 2]> {
    let path = root.join("selection");
    if !path.try_exists()? {
        return Ok([RETAINED.into(), RETAINED.into()]);
    }
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.len() > 512 {
        return Err(invalid("invalid power selection"));
    }
    let value = fs::read_to_string(path)?;
    let lines: Vec<_> = value.lines().collect();
    let ["hexface-power-v1", current, previous] = lines.as_slice() else {
        return Err(invalid("unknown power selection"));
    };
    Ok([current.to_string(), previous.to_string()])
}
fn resolve(root: &Path, record: &str) -> io::Result<Option<PathBuf>> {
    if record == RETAINED {
        return Ok(None);
    }
    let fields: Vec<_> = record.split(' ').collect();
    let [id, first, second] = fields.as_slice() else {
        return Err(invalid("invalid power generation"));
    };
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid("invalid generation name"));
    }
    let dir = root.join(id);
    private(&dir)?;
    for (role, expected) in ROLES.into_iter().zip([first, second]) {
        let path = dir.join(role);
        if digest(&path)? != *expected || path.metadata()?.mode() & 0o777 != 0o700 {
            return Err(other("power image changed"));
        }
    }
    Ok(Some(dir))
}
fn stage(root: &Path, id: &str) -> io::Result<String> {
    let path = std::env::current_exe()?;
    let src = path
        .parent()
        .ok_or_else(|| invalid("no binary directory"))?;
    let dir = root.join(id);
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    let mut record = id.to_owned();
    for role in ROLES {
        let input = src.join(role);
        let target = dir.join(role);
        let hash = digest(&input)?;
        fs::copy(input, &target)?;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o700))?;
        File::open(&target)?.sync_all()?;
        record.push(' ');
        record.push_str(&hash);
    }
    File::open(&dir)?.sync_all()?;
    resolve(root, &record)?;
    Ok(record)
}
pub fn select(prefix: &Path, action: &str) -> io::Result<()> {
    let root = directory(prefix)?;
    if !root.try_exists()? {
        if action != "--stage" {
            return Err(other("no managed power selection"));
        }
        fs::DirBuilder::new().mode(0o700).create(&root)?;
    }
    private(&root)?;
    let lock = File::open(&root)?;
    unsafe extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    // SAFETY: the directory descriptor stays open until after publication.
    if unsafe { flock(lock.as_raw_fd(), 2 | 4) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let [current, previous] = selection(&root)?;
    let id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(other)?
        .as_nanos()
        .to_string();
    let next = match action {
        "--stage" => stage(&root, &id)?,
        "--rollback" => {
            resolve(&root, &previous)?;
            previous.clone()
        }
        "--remove" => RETAINED.into(),
        _ => return Err(invalid("unknown selection operation")),
    };
    if next == current {
        return Ok(());
    }
    let prior = if resolve(&root, &current).is_ok() {
        current
    } else {
        previous
    };
    let temp = root.join(format!(".selection-{id}"));
    let mut f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temp)?;
    writeln!(f, "hexface-power-v1\n{next}\n{prior}")?;
    f.sync_all()?;
    fs::rename(temp, root.join("selection"))?;
    lock.sync_all()
}

struct Role {
    child: Option<Child>,
    retry: Instant,
    failures: u32,
    started: Instant,
}
impl Role {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            child: None,
            retry: now,
            failures: 0,
            started: now,
        }
    }
    fn poll(
        &mut self,
        program: &Path,
        services: &[Endpoint],
        bus: &mut Bus,
        apply: &impl Fn(&mut Command),
    ) -> io::Result<()> {
        if let Some(child) = &mut self.child {
            if child.try_wait()?.is_none() {
                return Ok(());
            }
            self.child = None;
            if self.started.elapsed() > Duration::from_secs(30) {
                self.failures = 0
            }
        }
        if Instant::now() < self.retry {
            return Ok(());
        }
        for ep in services {
            if owner(bus, ep.service)?.is_some() {
                return Ok(());
            }
        }
        self.started = Instant::now();
        self.retry = self.started + Duration::from_secs(1 << self.failures.min(5));
        self.failures = self.failures.saturating_add(1);
        let mut cmd = Command::new(program);
        apply(&mut cmd);
        self.child = Some(cmd.arg("--daemon").stdin(Stdio::null()).spawn()?);
        Ok(())
    }
}
impl Drop for Role {
    fn drop(&mut self) {
        let Some(child) = &mut self.child else { return };
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        unsafe extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        // SAFETY: the unreaped child belongs to this process. Use SIGTERM
        // so brightness and display state are restored during normal exit.
        unsafe {
            kill(child.id() as i32, 15);
        }
        for _ in 0..50 {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20))
        }
    }
}

pub struct Supervisor {
    dir: PathBuf,
    bus: Bus,
    roles: [Role; 2],
    next: Instant,
}
fn default_dir(prefix: &Path) -> Option<PathBuf> {
    let candidates = [
        Some(prefix.join("bin")),
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf)),
    ];
    candidates.into_iter().flatten().find(|dir| {
        ROLES.iter().all(|role| {
            dir.join(role)
                .metadata()
                .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
        })
    })
}

impl Supervisor {
    pub fn open(prefix: &Path, address: &str) -> io::Result<Option<Self>> {
        let root = directory(prefix)?;
        let dir = if !root.try_exists()? {
            let Some(fallback) = default_dir(prefix) else {
                return Ok(None);
            };
            fallback
        } else {
            private(&root)?;
            let [current, previous] = selection(&root)?;
            let active = resolve(&root, &current).or_else(|e| {
                eprintln!("Incomplete managed power pair, using previous selection: {e}");
                resolve(&root, &previous)
            })?;
            let Some(dir) = active else { return Ok(None) };
            dir
        };
        Ok(Some(Self {
            dir,
            bus: Bus::connect_address(address).map_err(other)?,
            roles: [Role::new(), Role::new()],
            next: Instant::now(),
        }))
    }
    pub fn poll(&mut self, apply: impl Fn(&mut Command)) {
        if Instant::now() < self.next {
            return;
        }
        self.next = Instant::now() + Duration::from_millis(400);
        for (index, services) in [SCREENSAVER.endpoints, &POWER.endpoints[..2]]
            .into_iter()
            .enumerate()
        {
            if let Err(e) = self.roles[index].poll(
                &self.dir.join(ROLES[index]),
                services,
                &mut self.bus,
                &apply,
            ) {
                eprintln!("Managed {}: {e}", ROLES[index])
            }
        }
    }
}
