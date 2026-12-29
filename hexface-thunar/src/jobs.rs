//! Local file jobs. Work is serialized per window, including history replay.
//! Only the final publish step exposes a staged copy at its requested name.
use super::*;
#[path = "trash.rs"]
pub mod trash;
use crate::exchange::{Destination, DropAction, Files};
use std::{
    collections::BTreeMap,
    ffi::{CString, c_char},
    fs::{File, FileTimes, Permissions},
    io::{Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink},
    },
    sync::{
        Mutex,
        atomic::{AtomicU8, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};
use trash::{Bin, Trashed};

fn error(msg: impl Into<String>) -> io::Error {
    io::Error::other(msg.into())
}
fn changed(p: &Path) -> io::Error {
    error(format!("Changed since selection: {}", p.display()))
}
fn parent(p: &Path) -> io::Result<&Path> {
    p.parent()
        .ok_or_else(|| error("A filesystem root cannot be changed"))
}
pub fn child(dir: &Path, name: &OsStr) -> io::Result<PathBuf> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.as_bytes().iter().any(|&c| c == 0 || c == b'/')
    {
        return Err(error("Enter one valid file name"));
    }
    Ok(dir.join(name))
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mode: u32,
    pub modified: (i64, i64),
    changed: (i64, i64),
}
impl Stamp {
    pub fn read(p: &Path) -> io::Result<Self> {
        Ok(Self::from(&p.symlink_metadata()?))
    }
    pub fn from(m: &fs::Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            size: m.len(),
            mode: m.mode(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        }
    }
    fn matches(&self, p: &Path) -> io::Result<()> {
        if *self != Self::read(p)? {
            return Err(changed(p));
        }
        Ok(())
    }
    fn same_moved(&self, other: &Self) -> bool {
        self.dev == other.dev
            && self.ino == other.ino
            && self.size == other.size
            && self.modified == other.modified
            && self.mode == other.mode
    }
}
#[derive(Clone, Debug)]
pub struct Target {
    pub path: PathBuf,
    pub stamp: Stamp,
}
impl Target {
    pub fn new(p: &Path) -> io::Result<Self> {
        let path = child(
            &parent(p)?.canonicalize()?,
            p.file_name().ok_or_else(|| error("Missing file name"))?,
        )?;
        let stamp = Stamp::read(&path)?;
        Ok(Self { path, stamp })
    }
    pub fn check(&self) -> io::Result<()> {
        self.stamp.matches(&self.path)
    }
}
#[derive(Debug, Clone, Copy, Default)]
pub struct Access {
    pub mask: u32,
    pub bits: u32,
    pub group: Option<u32>,
    pub recursive: bool,
}
#[derive(Debug, Clone)]
pub enum Job {
    Create {
        path: PathBuf,
        folder: bool,
    },
    Template(Target, PathBuf),
    Rename(Target, PathBuf),
    Link(Target, PathBuf),
    Transfer {
        items: Vec<Target>,
        directory: PathBuf,
        moving: bool,
    },
    Permissions(Vec<Target>, Access),
    Paste(Files, Destination, Vec<Target>),
    Drop(Vec<Target>, Destination, DropAction),
    /// Copies each item beside itself under a free name.
    Duplicate(Vec<Target>),
    Batch(crate::bulk::Batch, bool),
    Trash(Vec<Target>, Bin),
    Restore(Trashed, bool),
    Delete(Vec<Target>),
    Empty(Vec<Trashed>),
    Undo,
    Redo,
}
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    Skip,
    Rename,
    Replace,
}
#[derive(Debug, Clone)]
pub struct Conflict {
    pub serial: u64,
    pub path: PathBuf,
    pub replace: bool,
    pub source: Target,
    pub destination: Target,
}
#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub current: PathBuf,
    pub bytes: u64,
    pub items: usize,
    pub conflict: Option<Conflict>,
    /// The operation's size, counted before it starts: its chosen items and, for copies,
    /// the bytes of their files.
    pub total_items: usize,
    pub total_bytes: u64,
    /// The files under the chosen items of a copy.
    pub total_files: usize,
    /// Chosen items begun so far.
    pub started: usize,
}
impl Progress {
    /// How much of the operation is done, from 0 to 1: by bytes for a copy, otherwise by items.
    pub fn fraction(&self) -> f64 {
        let bytes = self.bytes as f64 / self.total_bytes.max(1) as f64;
        let items = self.started.saturating_sub(1) as f64 / self.total_items.max(1) as f64;
        bytes.max(items).min(1.)
    }
}
#[derive(Debug, Default)]
pub struct Outcome {
    pub recovery: Option<crate::bulk::Batch>,
    pub cut: Option<(Files, Files)>,
    pub refresh_bin: bool,
    pub completed: Vec<PathBuf>,
    pub failures: Vec<String>,
    pub skipped: usize,
    pub cancelled: bool,
}
impl Outcome {
    fn fail(&mut self, p: &Path, e: io::Error) {
        self.failures.push(format!("{} — {e}", p.display()))
    }
    pub fn message(&self) -> String {
        let mut s = format!(
            "{} completed · {} skipped",
            self.completed.len(),
            self.skipped
        );
        if self.cancelled {
            s.push_str(" · Cancelled")
        }
        if let Some(first) = self.failures.first() {
            s += &format!(" · {} failed · {first}", self.failures.len())
        }
        s
    }
}
#[derive(Default)]
struct Control {
    state: AtomicU8,
    progress: Mutex<Progress>,
    answer: Mutex<Option<(Choice, bool)>>,
}
impl Control {
    fn lock(&self) -> std::sync::MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Starts on one of the operation's chosen items.
    fn begin(&self, path: &Path) {
        let mut p = self.lock();
        p.current = path.into();
        p.started += 1;
    }
    fn checkpoint(&self) -> io::Result<()> {
        loop {
            match self.state.load(Ordering::Acquire) {
                0 => return Ok(()),
                1 => std::thread::sleep(Duration::from_millis(25)),
                _ => return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled")),
            }
        }
    }
    fn ask(
        &self,
        source: &Target,
        path: &Path,
        stamp: &Stamp,
        replace: bool,
        all: &mut Option<Choice>,
    ) -> io::Result<Choice> {
        if let Some(choice) = *all {
            if choice != Choice::Replace || replace {
                return Ok(choice);
            }
        }
        static CONFLICT: AtomicU64 = AtomicU64::new(1);
        self.lock().conflict = Some(Conflict {
            serial: CONFLICT.fetch_add(1, Ordering::Relaxed),
            path: path.into(),
            source: source.clone(),
            destination: Target {
                path: path.into(),
                stamp: stamp.clone(),
            },
            replace,
        });
        loop {
            self.checkpoint()?;
            if let Some((choice, repeat)) =
                self.answer.lock().unwrap_or_else(|e| e.into_inner()).take()
            {
                self.lock().conflict = None;
                if repeat {
                    *all = Some(choice)
                }
                return Ok(choice);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

// Atomic Linux no-clobber rename or exchange. Never emulate no-clobber with a check then rename.
unsafe extern "C" {
    fn renameat2(
        olddir: i32,
        old: *const c_char,
        newdir: i32,
        new: *const c_char,
        flags: u32,
    ) -> i32;
}
pub(crate) fn rename(a: &Path, b: &Path, exchange: bool) -> io::Result<()> {
    let from = CString::new(a.as_os_str().as_bytes())?;
    let to = CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: both paths are live NUL-terminated strings. AT_FDCWD is ignored for absolute paths.
    if unsafe {
        renameat2(
            -100,
            from.as_ptr(),
            -100,
            to.as_ptr(),
            if exchange { 2 } else { 1 },
        )
    } == 0
    {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
struct Stage(PathBuf);
impl Stage {
    fn new(dir: &Path) -> io::Result<Self> {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let p = dir.join(format!(
            ".hexface-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&p)?;
        Ok(Self(p))
    }
    fn path(&self) -> PathBuf {
        self.0.join("item")
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}
type Tree = BTreeMap<PathBuf, Stamp>;
fn snapshot(root: &Path, c: &Control) -> io::Result<Tree> {
    let mut out = Tree::new();
    let device = root.symlink_metadata()?.dev();
    let mut pending = vec![PathBuf::new()];
    while let Some(rel) = pending.pop() {
        c.checkpoint()?;
        let p = if rel.as_os_str().is_empty() {
            root.into()
        } else {
            root.join(&rel)
        };
        let m = p.symlink_metadata()?;
        if m.dev() != device {
            return Err(error("Cannot traverse a nested filesystem"));
        }
        if m.is_dir() {
            for entry in fs::read_dir(&p)? {
                pending.push(rel.join(entry?.file_name()))
            }
        }
        if out.len() >= ENTRY_LIMIT {
            return Err(error("Operation exceeds 100,000 items"));
        }
        out.insert(rel, Stamp::from(&m));
    }
    Ok(out)
}
fn entry(root: &Path, rel: &Path) -> PathBuf {
    if rel.as_os_str().is_empty() {
        root.into()
    } else {
        root.join(rel)
    }
}
fn check_tree(p: &Path, expected: &Tree, c: &Control) -> io::Result<()> {
    if &snapshot(p, c)? != expected {
        return Err(changed(p));
    }
    Ok(())
}
fn file(p: &Path, stamp: &Stamp) -> io::Result<File> {
    // Linux O_NOFOLLOW | O_NONBLOCK. Reject a link or device substituted after inspection.
    let f = File::options()
        .read(true)
        .custom_flags(0x20000 | 0x800)
        .open(p)?;
    if &Stamp::from(&f.metadata()?) != stamp {
        return Err(changed(p));
    }
    Ok(f)
}
fn copy_tree(source: &Path, dest: &Path, tree: &Tree, c: &Control) -> io::Result<()> {
    let mut buf = vec![0u8; 256 * 1024];
    let mut verify = vec![0u8; buf.len()];
    for (rel, stamp) in tree {
        c.checkpoint()?;
        let src = entry(source, rel);
        let dst = entry(dest, rel);
        let meta = src.symlink_metadata()?;
        if Stamp::from(&meta) != *stamp {
            return Err(changed(&src));
        }
        if meta.is_symlink() {
            symlink(fs::read_link(&src)?, dst)?
        } else if meta.is_dir() {
            fs::DirBuilder::new().mode(0o700).create(dst)?
        } else if meta.is_file() {
            let mut input = file(&src, stamp)?;
            let mut output = File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&dst)?;
            let mut total = 0;
            loop {
                c.checkpoint()?;
                let n = input.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                output.write_all(&buf[..n])?;
                total += n as u64;
                c.lock().bytes += n as u64;
            }
            if total != stamp.size {
                return Err(changed(&src));
            }
            output.sync_all()?;
            use std::io::Seek;
            input.rewind()?;
            output.rewind()?;
            loop {
                c.checkpoint()?;
                let n = input.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                output.read_exact(&mut verify[..n])?;
                if buf[..n] != verify[..n] {
                    return Err(error("Copied bytes differ from source"));
                }
            }
        } else {
            return Err(error(
                "Only folders, regular files and symbolic links can be copied",
            ));
        }
        c.lock().items += 1;
    }
    for (rel, stamp) in tree.iter().rev() {
        c.checkpoint()?;
        let src = entry(source, rel);
        let dst = entry(dest, rel);
        let m = src.symlink_metadata()?;
        if Stamp::from(&m) != *stamp {
            return Err(changed(&src));
        }
        if m.is_symlink() {
            continue;
        }
        let output = File::open(&dst)?;
        output.set_permissions(Permissions::from_mode(m.mode() & 0o777))?;
        output.set_times(
            FileTimes::new()
                .set_accessed(m.accessed()?)
                .set_modified(m.modified()?),
        )?;
    }
    check_tree(source, tree, c)
}
fn discard_private(p: &Path) -> io::Result<()> {
    if p.symlink_metadata()?.is_dir() {
        fs::remove_dir_all(p)
    } else {
        fs::remove_file(p)
    }
}
// Quarantine before removing a verified tree. A changed item is put back whenever possible.
fn remove_verified(p: &Path, expected: &Tree, c: &Control) -> io::Result<()> {
    check_tree(p, expected, c)?;
    let stage = Stage::new(parent(p)?)?;
    let tmp = stage.path();
    rename(p, &tmp, false)?;
    let verified = snapshot(&tmp, c).and_then(|got| {
        if got.len() != expected.len()
            || got.iter().any(|(key, v)| {
                !expected.get(key).is_some_and(|e| {
                    if key.as_os_str().is_empty() {
                        e.same_moved(v)
                    } else {
                        e == v
                    }
                })
            })
        {
            Err(changed(p))
        } else {
            Ok(())
        }
    });
    if let Err(e) = verified {
        rename(&tmp, p, false)
            .map_err(|_| error(format!("Recover changed item at {}", tmp.display())))?;
        return Err(e);
    }
    if let Err(e) = discard_private(&tmp) {
        let _ = rename(&tmp, p, false);
        return Err(error(format!(
            "Removal incomplete: {e}. Check {} and {}",
            p.display(),
            tmp.display()
        )));
    }
    Ok(())
}
fn publish(staged: &Path, dest: &Path, replace: Option<&Stamp>) -> io::Result<()> {
    if let Some(old) = replace {
        old.matches(dest)?;
        rename(staged, dest, true)?;
        if !Stamp::read(staged).is_ok_and(|got| old.same_moved(&got)) {
            rename(staged, dest, true)?;
            return Err(changed(dest));
        }
        fs::remove_file(staged)
    } else {
        rename(staged, dest, false)
    }
}
fn transfer(
    src: &Path,
    dest: &Path,
    moving: bool,
    replace: Option<&Stamp>,
    original: &Tree,
    c: &Control,
) -> io::Result<()> {
    let root = parent(dest)?.canonicalize()?;
    if root.starts_with(src) || src == dest {
        return Err(error("Cannot transfer an item into itself"));
    }
    check_tree(src, original, c)?;
    if moving && replace.is_none() {
        match rename(src, dest, false) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => (),
            Err(e) => return Err(e),
        }
    }
    let stage = Stage::new(&root)?;
    let staged = stage.path();
    if let Err(e) = copy_tree(src, &staged, original, c) {
        let _ = discard_private(&staged);
        return Err(e);
    }
    let staged_id = Stamp::read(&staged)?;
    if let Err(e) = c.checkpoint().and_then(|_| publish(&staged, dest, replace)) {
        // If an exchange failed to roll back, do not discard someone else's item.
        if Stamp::read(&staged).is_ok_and(|s| s.dev == staged_id.dev && s.ino == staged_id.ino) {
            let _ = discard_private(&staged);
        }
        return Err(e);
    }
    if moving {
        if !staged_id.same_moved(&Stamp::read(dest)?) {
            return Err(changed(dest));
        }
        remove_verified(src, original, c)?
    }
    Ok(())
}
#[derive(Debug, Clone)]
enum Recipe {
    Create(bool),
    Link(PathBuf),
    Copy(PathBuf, Tree),
}
#[derive(Debug, Clone)]
enum Step {
    Move {
        from: PathBuf,
        to: PathBuf,
        prior: Tree,
        guard: Tree,
    },
    Remove {
        path: PathBuf,
        guard: Tree,
        recipe: Recipe,
    },
    Restore {
        prior: Tree,
        path: PathBuf,
        recipe: Recipe,
    },
    Trash {
        bin: Bin,
        item: Target,
    },
    Untrash {
        bin: Bin,
        prior: Stamp,
        item: Target,
    },
}
impl Step {
    fn target(&self) -> &Path {
        match self {
            Self::Move { from, .. } => from,
            Self::Trash { item, .. } | Self::Untrash { item, .. } => &item.path,
            Self::Remove { path, .. } | Self::Restore { path, .. } => path,
        }
    }
    fn apply(&self, c: &Control) -> io::Result<(PathBuf, Step)> {
        match self {
            Self::Move {
                from, to, guard, ..
            } => {
                transfer(from, to, true, None, guard, c)?;
                Ok((
                    to.clone(),
                    Step::Move {
                        from: to.clone(),
                        to: from.clone(),
                        prior: guard.clone(),
                        guard: snapshot(to, &Control::default())?,
                    },
                ))
            }
            Self::Remove {
                path,
                guard,
                recipe,
            } => {
                remove_verified(path, guard, c)?;
                Ok((
                    path.clone(),
                    Step::Restore {
                        prior: guard.clone(),
                        path: path.clone(),
                        recipe: recipe.clone(),
                    },
                ))
            }
            Self::Restore { path, recipe, .. } => {
                create(path, recipe, c)?;
                Ok((
                    path.clone(),
                    Step::Remove {
                        path: path.clone(),
                        guard: snapshot(path, &Control::default())?,
                        recipe: recipe.clone(),
                    },
                ))
            }
            Self::Trash { bin, item } => {
                let step = Step::Untrash {
                    bin: bin.clone(),
                    prior: item.stamp.clone(),
                    item: Target::new(&bin.put(item)?)?,
                };
                Ok((item.path.clone(), step))
            }
            Self::Untrash { bin, item, .. } => {
                let path = bin.take(item)?;
                let step = Step::Trash {
                    bin: bin.clone(),
                    item: Target::new(&path)?,
                };
                Ok((path, step))
            }
        }
    }
    /// What the item itself looked like before the step, and what it looks like after it.
    fn change<'a>(&'a self, inverse: &'a Step) -> Option<[&'a Stamp; 2]> {
        let prior = match self {
            Self::Move { prior, .. } | Self::Restore { prior, .. } => prior.get(Path::new(""))?,
            Self::Untrash { prior, .. } => prior,
            _ => return None,
        };
        let current = match inverse {
            Self::Move { guard, .. } | Self::Remove { guard, .. } => guard.get(Path::new(""))?,
            Self::Trash { item, .. } => &item.stamp,
            _ => return None,
        };
        Some([prior, current])
    }
    /// The state of the item itself that this step expects.
    fn expected(&mut self) -> Option<&mut Stamp> {
        match self {
            Self::Move { guard, .. } | Self::Remove { guard, .. } => guard.get_mut(Path::new("")),
            Self::Trash { item, .. } => Some(&mut item.stamp),
            _ => None,
        }
    }
}
fn create(dest: &Path, recipe: &Recipe, c: &Control) -> io::Result<()> {
    c.checkpoint()?;
    match recipe {
        Recipe::Create(true) => fs::create_dir(dest),
        Recipe::Create(false) => File::create_new(dest).map(drop),
        Recipe::Link(src) => symlink(src, dest),
        Recipe::Copy(src, tree) => transfer(src, dest, false, None, tree, c),
    }
}
#[derive(Default)]
struct Journal {
    undo: VecDeque<Vec<Step>>,
    redo: VecDeque<Vec<Step>>,
}
impl Journal {
    /// An item that left the Trash in another way cannot be taken back from it.
    fn forget(&mut self, trashed: &Path) {
        self.undo.retain_mut(|steps| {
            steps.retain(|s| !matches!(s, Step::Untrash { .. }) || s.target() != trashed);
            !steps.is_empty()
        });
    }
    fn replay(&mut self, undo: bool, c: &Control, out: &mut Outcome) {
        let (source, target) = if undo {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        let Some(mut steps) = source.pop_back() else {
            out.failures.push("No reversible steps".into());
            return;
        };
        let mut done = vec![];
        let mut blocked = vec![];
        while let Some(step) = steps.pop() {
            c.lock().current = step.target().into();
            if c.checkpoint().is_err() {
                steps.push(step);
                break;
            }
            match step.apply(c) {
                Ok((path, inverse)) => {
                    // Rename changes ctime, and recreation changes inode. Only rebase
                    // a contiguous history whose old revision matched exactly.
                    if let Step::Move { prior, .. } | Step::Restore { prior, .. } = &step
                        && let Step::Move { guard: current, .. }
                        | Step::Remove { guard: current, .. } = &inverse
                        && let Some(Step::Move { guard, .. } | Step::Remove { guard, .. }) = source
                            .iter_mut()
                            .rev()
                            .flatten()
                            .find(|s| s.target() == path)
                        && guard == prior
                    {
                        guard.clone_from(current);
                    } else if let Some([prior, current]) = step.change(&inverse)
                        && let Some(stamp) = source
                            .iter_mut()
                            .rev()
                            .flatten()
                            .find(|s| s.target() == path)
                            .and_then(Step::expected)
                        && stamp == prior
                    {
                        // Moving to the Trash or back leaves the contents alone.
                        stamp.clone_from(current);
                    }
                    out.refresh_bin |= matches!(step, Step::Trash { .. } | Step::Untrash { .. });
                    out.completed.push(path);
                    done.push(inverse)
                }
                Err(e) => {
                    out.fail(step.target(), e);
                    blocked.push(step)
                }
            }
        }
        steps.extend(blocked.into_iter().rev());
        if !steps.is_empty() {
            source.push_back(steps)
        }
        if !done.is_empty() {
            target.push_back(done)
        }
    }
}
fn permissions(target: &Target, access: Access, c: &Control, out: &mut Outcome) -> io::Result<()> {
    target.check()?;
    let mut pending = vec![(target.path.clone(), None::<Stamp>)];
    while let Some((path, revisit)) = pending.pop() {
        c.checkpoint()?;
        let result = (|| -> io::Result<()> {
            let meta = path.symlink_metadata()?;
            if meta.is_symlink() {
                out.skipped += 1;
                return Ok(());
            }
            if !meta.is_file() && !meta.is_dir() {
                return Err(error("Unsupported special file"));
            }
            if meta.dev() != target.stamp.dev {
                return Err(error("Cannot traverse a nested filesystem"));
            }
            if access.recursive && meta.is_dir() && revisit.is_none() {
                // Apply restrictive directory modes after visiting their children.
                pending.push((path.clone(), Some(Stamp::from(&meta))));
                for item in fs::read_dir(&path)? {
                    match item {
                        Ok(item) => pending.push((item.path(), None)),
                        Err(e) => out.fail(&path, e),
                    }
                }
                return Ok(());
            }
            let descriptor = file(&path, &revisit.unwrap_or_else(|| Stamp::from(&meta)))?;
            c.checkpoint()?;
            if let Some(group) = access.group {
                std::os::unix::fs::fchown(&descriptor, None, Some(group))?;
            }
            if access.mask != 0 {
                let mask = access.mask & 0o777;
                let mode = descriptor.metadata()?.mode() & 0o7777;
                descriptor.set_permissions(Permissions::from_mode(
                    (mode & !mask) | (access.bits & mask),
                ))?;
            }
            c.lock().items += 1;
            out.completed.push(path.clone());
            Ok(())
        })();
        if let Err(e) = result {
            out.fail(&path, e)
        }
    }
    Ok(())
}
fn unique(p: &Path) -> io::Result<PathBuf> {
    for index in 1..=10000 {
        let mut name = p.file_stem().unwrap_or_default().to_owned();
        name.push(format!(" ({index})"));
        if let Some(ext) = p.extension() {
            name.push(".");
            name.push(ext)
        }
        let dest = p.with_file_name(name);
        match dest.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(dest),
            Err(e) => return Err(e),
            _ => (),
        }
    }
    Err(error("No available name"))
}
fn transfer_one(
    src: &Target,
    name: Option<&OsStr>,
    root: &Path,
    moving: bool,
    c: &Control,
    all: &mut Option<Choice>,
    steps: &mut Vec<Step>,
    out: &mut Outcome,
) -> io::Result<()> {
    src.check()?;
    if root.starts_with(&src.path) {
        return Err(error("Destination is inside source"));
    }
    let mut dest = child(
        root,
        name.or_else(|| src.path.file_name())
            .ok_or_else(|| error("Missing name"))?,
    )?;
    let mut replace = None;
    match dest.symlink_metadata() {
        Ok(meta) => {
            let stamp = Stamp::from(&meta);
            let allowed = (meta.is_file() || meta.is_symlink())
                && !src.path.symlink_metadata()?.is_dir()
                && (stamp.dev, stamp.ino) != (src.stamp.dev, src.stamp.ino);
            let choice = c.ask(src, &dest, &stamp, allowed, all)?;
            stamp.matches(&dest)?;
            match choice {
                Choice::Skip => {
                    out.skipped += 1;
                    return Ok(());
                }
                Choice::Rename => dest = unique(&dest)?,
                Choice::Replace if allowed => replace = Some(stamp),
                _ => return Err(error("Cannot replace this target")),
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    src.check()?;
    let guard = snapshot(&src.path, c)?;
    transfer(&src.path, &dest, moving, replace.as_ref(), &guard, c)?;
    if replace.is_none() {
        let after = snapshot(&dest, &Control::default())?;
        steps.push(if moving {
            Step::Move {
                from: dest.clone(),
                to: src.path.clone(),
                prior: guard,
                guard: after,
            }
        } else {
            Step::Remove {
                path: dest.clone(),
                guard: after,
                recipe: Recipe::Copy(src.path.clone(), guard),
            }
        })
    }
    out.completed.push(dest);
    Ok(())
}
fn erase(t: &Target, c: &Control) -> io::Result<()> {
    t.check()?;
    let tree = snapshot(&t.path, c)?;
    t.check()?;
    remove_verified(&t.path, &tree, c)
}
fn execute(job: Job, journal: &mut Journal, c: &Control, out: &mut Outcome) -> io::Result<()> {
    let mut steps = vec![];
    c.checkpoint()?;
    let (items, bytes, files) = job.totals();
    {
        let mut p = c.lock();
        p.total_items = items;
        p.total_bytes = bytes;
        p.total_files = files;
    }
    match job {
        Job::Undo | Job::Redo => {
            journal.replay(matches!(job, Job::Undo), c, out);
            return Ok(());
        }
        Job::Paste(offer, dest, guards) => {
            dest.check(&[])?;
            let mut all = None;
            let mut remaining = offer.clone();
            let mut moved = std::collections::BTreeSet::new();
            for path in &offer.paths {
                if c.checkpoint().is_err() {
                    break;
                }
                c.begin(path);
                let prior = out.completed.len();
                let result = (|| {
                    let src = match guards.iter().find(|g| &g.path == path) {
                        Some(g) => {
                            g.check()?;
                            g.clone()
                        }
                        None => Target::new(path)?,
                    };
                    dest.check(std::slice::from_ref(&src))?;
                    transfer_one(
                        &src, None, &dest.path, offer.cut, c, &mut all, &mut steps, out,
                    )
                })();
                if let Err(e) = result {
                    out.fail(path, e)
                } else if out.completed.len() > prior {
                    moved.insert(path.clone());
                }
            }
            if offer.cut {
                remaining.paths.retain(|p| !moved.contains(p));
                out.cut = Some((offer, remaining))
            }
        }
        Job::Drop(items, dest, action) => {
            dest.check(&items)?;
            if action == DropAction::Ask {
                return Err(error("Choose a drop action"));
            }
            let mut all = None;
            for src in items {
                if c.checkpoint().is_err() {
                    break;
                }
                c.begin(&src.path);
                let result = (|| {
                    dest.check(std::slice::from_ref(&src))?;
                    if action == DropAction::Link {
                        src.check()?;
                        let path = child(
                            &dest.path,
                            src.path.file_name().ok_or_else(|| error("Missing name"))?,
                        )?;
                        let recipe = Recipe::Link(src.path.clone());
                        create(&path, &recipe, c)?;
                        steps.push(Step::Remove {
                            guard: snapshot(&path, &Control::default())?,
                            path: path.clone(),
                            recipe,
                        });
                        out.completed.push(path);
                        Ok(())
                    } else {
                        transfer_one(
                            &src,
                            None,
                            &dest.path,
                            action == DropAction::Move,
                            c,
                            &mut all,
                            &mut steps,
                            out,
                        )
                    }
                })();
                if let Err(e) = result {
                    out.fail(&src.path, e)
                }
            }
        }
        Job::Duplicate(items) => {
            let mut names = Some(Choice::Rename);
            for src in items {
                if c.checkpoint().is_err() {
                    break;
                }
                c.begin(&src.path);
                let result = parent(&src.path).and_then(|folder| {
                    transfer_one(&src, None, folder, false, c, &mut names, &mut steps, out)
                });
                if let Err(e) = result {
                    out.fail(&src.path, e)
                }
            }
        }
        Job::Batch(mut batch, back) => {
            let result = batch.execute(back, |p| {
                c.begin(p.as_ref());
                c.checkpoint()
            });
            for row in &batch.rows {
                if row.original != row.proposed
                    && row.current.path
                        == if back {
                            row.original.clone()
                        } else {
                            row.proposed.clone()
                        }
                {
                    out.completed.push(row.current.path.clone())
                }
            }
            if let Err(e) = result {
                out.failures.push(e.to_string());
                out.recovery = Some(batch);
            }
        }
        Job::Trash(items, bin) => {
            for src in items {
                if c.checkpoint().is_err() {
                    break;
                }
                c.begin(&src.path);
                match bin.put(&src).and_then(|path| Target::new(&path)) {
                    Ok(item) => {
                        out.completed.push(item.path.clone());
                        steps.push(Step::Untrash {
                            bin: bin.clone(),
                            prior: src.stamp,
                            item,
                        });
                    }
                    Err(e) => out.fail(&src.path, e),
                }
            }
        }
        Job::Restore(row, parents) => {
            out.refresh_bin = true;
            row.check()?;
            let dir = parent(&row.original)?;
            if parents {
                // Do not recreate directories through a substituted symlink.
                let mut existing = dir;
                while !existing.try_exists()? {
                    existing = parent(existing)?;
                }
                if existing.canonicalize()? != existing {
                    return Err(error("Original folder now redirects elsewhere"));
                }
                c.checkpoint()?;
                fs::create_dir_all(dir)?
            }
            let root = dir.canonicalize()?;
            if root != dir {
                return Err(error("Original folder now redirects elsewhere"));
            }
            c.begin(&row.item.path);
            transfer_one(
                &row.item,
                row.original.file_name(),
                &root,
                true,
                c,
                &mut None,
                &mut vec![],
                out,
            )?;
            if !out.completed.is_empty() {
                journal.forget(&row.item.path);
                row.finish()?;
            }
        }
        Job::Empty(rows) => {
            out.refresh_bin = true;
            for row in rows {
                if c.checkpoint().is_err() {
                    break;
                }
                let t = &row.item;
                c.begin(&t.path);
                match row
                    .check()
                    .and_then(|_| erase(t, c))
                    .and_then(|_| row.finish())
                {
                    Ok(()) => {
                        journal.forget(&t.path);
                        out.completed.push(t.path.clone())
                    }
                    Err(e) => out.fail(&t.path, e),
                }
            }
        }
        Job::Delete(items) => {
            for t in items {
                if c.checkpoint().is_err() {
                    break;
                }
                c.begin(&t.path);
                match erase(&t, c) {
                    Ok(()) => out.completed.push(t.path.clone()),
                    Err(e) => out.fail(&t.path, e),
                }
            }
        }
        Job::Transfer {
            items,
            directory,
            moving,
        } => {
            let root = directory.canonicalize()?;
            if !root.is_dir() {
                return Err(error("Choose an existing destination folder"));
            }
            let mut all = None;
            for src in items {
                if c.checkpoint().is_err() {
                    break;
                }
                c.begin(&src.path);
                if let Err(e) =
                    transfer_one(&src, None, &root, moving, c, &mut all, &mut steps, out)
                {
                    out.fail(&src.path, e)
                }
            }
        }
        Job::Permissions(items, access) => {
            for src in items {
                if c.checkpoint().is_err() {
                    break;
                }
                c.begin(&src.path);
                if let Err(e) = permissions(&src, access, c, out) {
                    out.fail(&src.path, e)
                }
            }
        }
        Job::Rename(src, dest) => {
            src.check()?;
            if parent(&src.path)? != parent(&dest)? {
                return Err(error("Rename stays in one folder"));
            }
            let guard = snapshot(&src.path, c)?;
            check_tree(&src.path, &guard, c)?;
            rename(&src.path, &dest, false)?;
            steps.push(Step::Move {
                from: dest.clone(),
                to: src.path,
                prior: guard,
                guard: snapshot(&dest, &Control::default())?,
            });
            out.completed.push(dest);
        }
        job => {
            let (dest, recipe) = match job {
                Job::Create { path, folder } => (path, Recipe::Create(folder)),
                Job::Template(src, path) => {
                    src.check()?;
                    if !src.path.symlink_metadata()?.is_file() {
                        return Err(error("Choose a regular template file"));
                    }
                    let guard = snapshot(&src.path, c)?;
                    (path, Recipe::Copy(src.path, guard))
                }
                Job::Link(src, path) => {
                    src.check()?;
                    (path, Recipe::Link(src.path))
                }
                _ => return Err(error("Unsupported job")),
            };
            create(&dest, &recipe, c)?;
            steps.push(Step::Remove {
                path: dest.clone(),
                guard: snapshot(&dest, &Control::default())?,
                recipe,
            });
            out.completed.push(dest);
        }
    }
    if !out.completed.is_empty() {
        journal.redo.clear();
    }
    if !steps.is_empty() {
        journal.undo.push_back(steps);
        if journal.undo.len() > 32 {
            journal.undo.pop_front();
        }
    }
    Ok(())
}

struct Ticket {
    id: u64,
    job: Job,
    paused: bool,
}
#[derive(Clone, Debug)]
pub struct JobRow {
    pub id: u64,
    pub title: String,
    pub summary: Summary,
    pub paused: bool,
    pub running: bool,
    pub progress: Progress,
    pub rate: u64,
    /// Seconds since the job started.
    pub elapsed: f64,
}
/// What kind of operation a job is, for its progress window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Copy,
    Move,
    Trash,
    Delete,
    Other,
}
/// One user command as its progress window names it: the kind, how many items were
/// chosen, and the folders it reads from and writes to.
#[derive(Clone, Debug)]
pub struct Summary {
    pub verb: Verb,
    pub count: usize,
    pub from: Option<PathBuf>,
    pub to: Option<PathBuf>,
}
/// The bytes and the number of files under a path, counted without following links.
fn tree_size(path: &Path) -> (u64, usize) {
    let Ok(meta) = path.symlink_metadata() else {
        return (0, 0);
    };
    if !meta.is_dir() {
        return (meta.len(), 1);
    }
    fs::read_dir(path)
        .map(|entries| {
            entries.flatten().map(|e| tree_size(&e.path())).fold((0, 0), |(b, f), (x, y)| (b + x, f + y))
        })
        .unwrap_or((0, 0))
}
impl Job {
    pub fn summary(&self) -> Summary {
        let folder = |p: &Path| p.parent().map(Path::to_path_buf);
        let first = |items: &[Target]| items.first().and_then(|t| folder(&t.path));
        let (verb, count, from, to) = match self {
            Self::Transfer { items, directory, moving } => (
                if *moving { Verb::Move } else { Verb::Copy },
                items.len(),
                first(items),
                Some(directory.clone()),
            ),
            Self::Paste(files, dest, _) => (
                if files.cut { Verb::Move } else { Verb::Copy },
                files.paths.len(),
                files.paths.first().and_then(|p| folder(p)),
                Some(dest.path.clone()),
            ),
            Self::Drop(items, dest, action) => (
                match action {
                    DropAction::Move => Verb::Move,
                    DropAction::Link => Verb::Other,
                    _ => Verb::Copy,
                },
                items.len(),
                first(items),
                Some(dest.path.clone()),
            ),
            Self::Duplicate(items) => (Verb::Copy, items.len(), first(items), None),
            Self::Trash(items, _) => (Verb::Trash, items.len(), first(items), None),
            Self::Delete(items) => (Verb::Delete, items.len(), first(items), None),
            Self::Empty(items) => (Verb::Delete, items.len(), None, None),
            _ => (Verb::Other, 0, None, None),
        };
        Summary { verb, count, from, to }
    }
    /// The chosen items and, for copies, the bytes and files to copy.
    fn totals(&self) -> (usize, u64, usize) {
        let sum = |paths: &mut dyn Iterator<Item = &Path>| {
            paths.map(tree_size).fold((0, 0), |(b, f), (x, y)| (b + x, f + y))
        };
        match self {
            Self::Transfer { items, moving: false, .. }
            | Self::Duplicate(items)
            | Self::Drop(items, _, DropAction::Copy) => {
                let (bytes, files) = sum(&mut items.iter().map(|t| t.path.as_path()));
                (items.len(), bytes, files)
            }
            Self::Paste(files, ..) if !files.cut => {
                let (bytes, count) = sum(&mut files.paths.iter().map(PathBuf::as_path));
                (files.paths.len(), bytes, count)
            }
            _ => (self.summary().count.max(1), 0, 0),
        }
    }
    fn title(&self) -> String {
        let (label, count) = match self {
            Self::Create { folder, .. } => (
                if *folder {
                    "Create folder"
                } else {
                    "Create file"
                },
                1,
            ),
            Self::Template(..) => ("Create from template", 1),
            Self::Rename(..) => ("Rename", 1),
            Self::Link(..) => ("Create link", 1),
            Self::Transfer { items, moving, .. } => {
                (if *moving { "Move" } else { "Copy" }, items.len())
            }
            Self::Permissions(items, _) => ("Change permissions", items.len()),
            Self::Paste(files, ..) => (if files.cut { "Move" } else { "Copy" }, files.paths.len()),
            Self::Drop(items, _, action) => (
                match action {
                    DropAction::Link => "Create links",
                    DropAction::Move => "Move",
                    _ => "Copy",
                },
                items.len(),
            ),
            Self::Duplicate(items) => ("Duplicate", items.len()),
            Self::Batch(b, _) => ("Bulk rename", b.rows.len()),
            Self::Trash(items, _) => ("Trash", items.len()),
            Self::Restore(..) => ("Restore", 1),
            Self::Delete(items) => ("Delete", items.len()),
            Self::Empty(items) => ("Empty Trash", items.len()),
            Self::Undo => ("Undo", 0),
            Self::Redo => ("Redo", 0),
        };
        if count == 0 {
            label.into()
        } else {
            format!("{label} · {count} selected")
        }
    }
}
#[derive(Default)]
pub struct Queue {
    pending: VecDeque<Ticket>,
    current: Option<(u64, String, std::time::Instant, Summary)>,
    running: Option<(Arc<Control>, mpsc::Receiver<(Journal, Outcome)>)>,
    journal: Journal,
}
impl Queue {
    pub fn submit(&mut self, job: Job) -> io::Result<()> {
        if self.pending.len() >= 64 {
            return Err(error("File queue is full"));
        }
        static IDS: AtomicU64 = AtomicU64::new(1);
        self.pending.push_back(Ticket {
            id: IDS.fetch_add(1, Ordering::Relaxed),
            job,
            paused: false,
        });
        Ok(())
    }
    pub fn active(&self) -> bool {
        self.running.is_some() || !self.pending.is_empty()
    }
    pub fn rows(&self) -> Vec<JobRow> {
        let mut rows = vec![];
        if let Some((id, title, start, summary)) = &self.current {
            let progress = self.progress();
            rows.push(JobRow {
                id: *id,
                title: title.clone(),
                summary: summary.clone(),
                running: true,
                paused: self.paused(),
                rate: (progress.bytes as f64 / start.elapsed().as_secs_f64().max(0.1)) as u64,
                elapsed: start.elapsed().as_secs_f64(),
                progress,
            });
        }
        rows.extend(self.pending.iter().map(|t| JobRow {
            id: t.id,
            title: t.job.title(),
            summary: t.job.summary(),
            paused: t.paused,
            running: false,
            rate: 0,
            elapsed: 0.,
            progress: Progress::default(),
        }));
        rows
    }
    pub fn current_id(&self) -> Option<u64> {
        self.current.as_ref().map(|r| r.0)
    }
    pub fn pause_job(&mut self, id: u64) {
        if self.current_id() == Some(id) {
            self.pause(!self.paused())
        } else if let Some(job) = self.pending.iter_mut().find(|t| t.id == id) {
            job.paused = !job.paused
        }
    }
    pub fn cancel_job(&mut self, id: u64) {
        if self.current_id() == Some(id) {
            self.cancel()
        } else {
            self.pending.retain(|t| t.id != id)
        }
    }
    pub fn queued(&self) -> usize {
        self.pending.len()
    }
    pub fn cancel_queued(&mut self) {
        self.pending.clear()
    }
    pub fn cancel(&self) {
        if let Some((c, _)) = &self.running {
            c.state.store(2, Ordering::Release)
        }
    }
    pub fn paused(&self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|(c, _)| c.state.load(Ordering::Acquire) == 1)
    }
    pub fn pause(&self, paused: bool) {
        if let Some((c, _)) = &self.running {
            let _ = c.state.compare_exchange(
                u8::from(!paused),
                u8::from(paused),
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
    }
    pub fn progress(&self) -> Progress {
        self.running
            .as_ref()
            .map(|(c, _)| c.lock().clone())
            .unwrap_or_default()
    }
    pub fn decide(&self, choice: Choice, all: bool) {
        if let Some((c, _)) = &self.running {
            let mut a = c.answer.lock().unwrap_or_else(|e| e.into_inner());
            if c.lock().conflict.is_some() && a.is_none() {
                *a = Some((choice, all))
            }
        }
    }
    pub fn poll(&mut self) -> io::Result<Option<Outcome>> {
        if let Some((_, rx)) = &self.running {
            match rx.try_recv() {
                Ok((history, out)) => {
                    self.journal = history;
                    self.running = None;
                    self.current = None;
                    return Ok(Some(out));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.running = None;
                    self.current = None;
                    return Err(error("File worker stopped"));
                }
                Err(_) => return Ok(None),
            }
        }
        if let Some(index) = self.pending.iter().position(|t| !t.paused)
            && let Some(Ticket { id, job, .. }) = self.pending.remove(index)
        {
            let title = job.title();
            let summary = job.summary();
            let (tx, rx) = mpsc::channel();
            let ctrl = Arc::new(Control::default());
            let handle = ctrl.clone();
            let mut journal = std::mem::take(&mut self.journal);
            std::thread::Builder::new()
                .name("thunar-operations".into())
                .spawn(move || {
                    let mut out = Outcome::default();
                    if let Err(e) = execute(job, &mut journal, &handle, &mut out) {
                        out.failures.push(e.to_string())
                    }
                    out.cancelled = handle.state.load(Ordering::Acquire) == 2;
                    let _ = tx.send((journal, out));
                })?;
            self.current = Some((id, title, std::time::Instant::now(), summary));
            self.running = Some((ctrl, rx));
        }
        Ok(None)
    }
}
impl Drop for Queue {
    fn drop(&mut self) {
        self.cancel();
        // Wait for staging cleanup before the last native window can exit.
        if let Some((_, rx)) = self.running.take() {
            let _ = rx.recv();
        }
    }
}
