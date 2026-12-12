//! Ordered XDG search roots. Temporary overrides are local to one resolver.
use std::{
    collections::HashSet,
    env,
    ffi::OsString,
    fs, io,
    ops::{Deref, DerefMut},
    os::unix::fs::DirBuilderExt,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    Data,
    Config,
    Cache,
    Icons,
    Themes,
}

#[derive(Clone, Debug)]
pub struct Resources {
    roots: [Vec<PathBuf>; 5],
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "expected a relative resource path without parent components",
    )
}
fn relative(path: &Path) -> io::Result<()> {
    if path.is_absolute()
        || path.components().any(|c| c == Component::ParentDir)
        || path.as_os_str().as_encoded_bytes().contains(&0)
    {
        return Err(invalid());
    }
    Ok(())
}
fn directory(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().ends_with(b"/")
}
fn unique(paths: &mut Vec<PathBuf>) {
    let mut seen = HashSet::new();
    paths.retain(|p| seen.insert(p.clone()));
}
impl Resources {
    pub fn from_environment() -> io::Result<Self> {
        let home = env::home_dir().ok_or_else(|| io::Error::other("missing home directory"))?;
        Self::from_vars(&home, |key| env::var_os(key))
    }
    pub fn from_vars(home: &Path, var: impl Fn(&str) -> Option<OsString>) -> io::Result<Self> {
        if !home.is_absolute() {
            return Err(invalid());
        }
        let user = |key, fallback: &str| {
            var(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(fallback))
        };
        let system = |key, default: &str| {
            env::split_paths(&var(key).unwrap_or_else(|| default.into()))
                .filter(|p| p.is_absolute())
                .collect::<Vec<_>>()
        };
        let mut data = vec![user("XDG_DATA_HOME", ".local/share")];
        data.extend(system("XDG_DATA_DIRS", "/usr/share:/usr/local/share"));
        data.push("/usr/share".into());
        let mut config = vec![user("XDG_CONFIG_HOME", ".config")];
        config.extend(system("XDG_CONFIG_DIRS", "/etc/xdg:/etc/xfce4"));
        config.push("/etc/xdg".into());
        let cache = vec![user("XDG_CACHE_HOME", ".cache")];
        let mut icons = vec![data[0].join("icons"), home.join(".icons")];
        icons.extend(data.iter().map(|p| p.join("icons")));
        icons.extend(
            [
                "/usr/share/pixmaps",
                "/usr/local/share/pixmaps",
                "/usr/share/share/pixmaps",
            ]
            .map(PathBuf::from),
        );
        let mut themes = vec![home.join(".themes")];
        themes.extend(data.iter().map(|p| p.join("themes")));
        let mut roots = [data, config, cache, icons, themes];
        for paths in &mut roots {
            for path in paths.iter_mut() {
                *path = path.components().collect();
            }
            unique(paths);
        }
        Ok(Self { roots })
    }
    pub fn dirs(&self, kind: Resource) -> &[PathBuf] {
        &self.roots[kind as usize]
    }
    pub fn push_path(
        &mut self,
        kind: Resource,
        path: impl Into<PathBuf>,
    ) -> io::Result<SearchPath<'_>> {
        let path = path.into();
        if !path.is_absolute() {
            return Err(invalid());
        }
        let roots = &mut self.roots[kind as usize];
        let length = roots.len();
        roots.push(path);
        Ok(SearchPath {
            resources: self,
            kind,
            length,
        })
    }
    pub fn lookup(&self, kind: Resource, name: impl AsRef<Path>) -> io::Result<Option<PathBuf>> {
        Ok(self.candidates(kind, name.as_ref())?.next())
    }
    pub fn lookup_all(&self, kind: Resource, name: impl AsRef<Path>) -> io::Result<Vec<PathBuf>> {
        Ok(self.candidates(kind, name.as_ref())?.collect())
    }
    fn candidates<'a>(
        &'a self,
        kind: Resource,
        name: &'a Path,
    ) -> io::Result<impl Iterator<Item = PathBuf> + 'a> {
        relative(name)?;
        if name.as_os_str().is_empty() {
            return Err(invalid());
        }
        let dir = directory(name);
        Ok(self
            .dirs(kind)
            .iter()
            .map(move |base| base.join(name))
            .filter(move |p| if dir { p.is_dir() } else { p.is_file() }))
    }
    pub fn matches(
        &self,
        kind: Resource,
        pattern: &str,
        deduplicate: bool,
    ) -> io::Result<Vec<PathBuf>> {
        self.match_custom(kind, pattern, deduplicate, |_, _| true)
    }
    /// Match each component independently. A final slash selects directories.
    /// The predicate sees the search root and the relative result before deduplication.
    pub fn match_custom(
        &self,
        kind: Resource,
        pattern: &str,
        deduplicate: bool,
        mut accept: impl FnMut(&Path, &Path) -> bool,
    ) -> io::Result<Vec<PathBuf>> {
        relative(Path::new(pattern))?;
        let components: Vec<_> = pattern
            .strip_suffix('/')
            .unwrap_or(pattern)
            .split('/')
            .collect();
        if components.iter().any(|s| s.is_empty() || *s == ".") {
            return Err(invalid());
        }
        let mut results = Vec::new();
        for base in self.dirs(kind) {
            let mut parents = vec![PathBuf::new()];
            for (i, part) in components.iter().enumerate() {
                let last = i + 1 == components.len();
                let mut children = Vec::new();
                for parent in parents {
                    let entries = match fs::read_dir(base.join(&parent)) {
                        Ok(entries) => entries,
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::NotFound
                                    | io::ErrorKind::NotADirectory
                                    | io::ErrorKind::PermissionDenied
                            ) =>
                        {
                            continue;
                        }
                        Err(e) => return Err(e),
                    };
                    for item in entries {
                        let item = item?;
                        let name = item.file_name();
                        if !name.to_str().is_some_and(|s| glob(part, s)) {
                            continue;
                        }
                        let mut path = parent.join(name);
                        if !last {
                            if item.path().is_dir() {
                                children.push(path)
                            }
                            continue;
                        }
                        if pattern.ends_with('/') {
                            if !item.path().is_dir() {
                                continue;
                            }
                            path.push("");
                        } else if !item.path().is_file() {
                            continue;
                        }
                        if accept(base, &path) {
                            results.push(path)
                        }
                    }
                }
                parents = children;
                if parents.is_empty() {
                    break;
                }
            }
        }
        if deduplicate {
            unique(&mut results)
        }
        Ok(results)
    }
    /// Search overrides never change the save root. Creation errors propagate
    /// to the caller without falling back to a system directory.
    pub fn save_location(
        &self,
        kind: Resource,
        name: impl AsRef<Path>,
        create: bool,
    ) -> io::Result<PathBuf> {
        let name = name.as_ref();
        relative(name)?;
        let base = &self.dirs(kind)[0];
        if create {
            ensure_parents(base, name)?
        }
        Ok(base.join(name))
    }
}

pub(super) fn ensure_parents(base: &Path, name: &Path) -> io::Result<()> {
    let mut path = base.to_owned();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(base)?;
    let mut parts = name.components().peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let dir = parts.peek().is_some() || directory(name);
        match fs::symlink_metadata(&path) {
            Ok(m) if m.is_symlink() => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "resource cannot redirect a save through a symlink",
                ));
            }
            Ok(m) if (dir && !m.is_dir()) || (!dir && !m.is_file()) => return Err(invalid()),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if dir {
                    fs::DirBuilder::new().mode(0o700).create(&path)?;
                }
            }
            Err(e) => return Err(e),
        }
    }
    let target = if name.as_os_str().is_empty() || directory(name) {
        path.as_path()
    } else {
        path.parent().ok_or_else(invalid)?
    };
    if fs::metadata(target)?.permissions().readonly() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "read-only resource directory",
        ));
    }
    Ok(())
}

/// Dropping this guard restores exactly the paths present at entry.
pub struct SearchPath<'a> {
    resources: &'a mut Resources,
    kind: Resource,
    length: usize,
}
impl SearchPath<'_> {
    pub fn pop(self) {}
}
impl Deref for SearchPath<'_> {
    type Target = Resources;
    fn deref(&self) -> &Resources {
        self.resources
    }
}
impl DerefMut for SearchPath<'_> {
    fn deref_mut(&mut self) -> &mut Resources {
        self.resources
    }
}
impl Drop for SearchPath<'_> {
    fn drop(&mut self) {
        self.resources.roots[self.kind as usize].truncate(self.length)
    }
}

fn glob(pattern: &str, name: &str) -> bool {
    let mut p = pattern.chars().peekable();
    let mut n = name.chars().peekable();
    let mut star = None;
    while let Some(&ch) = n.peek() {
        match p.peek() {
            Some('*') => {
                p.next();
                star = Some((p.clone(), n.clone()));
            }
            Some(&v) if v == '?' || v == ch => {
                p.next();
                n.next();
            }
            _ => {
                let Some((tail, remaining)) = star.as_mut() else {
                    return false;
                };
                if remaining.next().is_none() {
                    return false;
                }
                p = tail.clone();
                n = remaining.clone();
            }
        }
    }
    p.all(|c| c == '*')
}
