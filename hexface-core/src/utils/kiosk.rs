//! Kiosk capabilities use supplementary process groups. Xfconf XML locks
//! use a different membership test and are intentionally independent.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    process::Command,
};
const O_NOFOLLOW: i32 = 0o400000;
const O_NONBLOCK: i32 = 0o4000;
fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
pub const KIOSK_DIRECTORY: &str = "/etc/xdg/xfce4/kiosk";
const MAX_POLICY_BYTES: usize = 64 * 1024;
const MAX_POLICY_ENTRIES: usize = 512;
const MAX_IDENTITY_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PolicyIdentity {
    pub user: String,
    pub groups: BTreeSet<String>,
}

impl PolicyIdentity {
    pub fn current() -> io::Result<Self> {
        Self::resolve(|cmd| {
            let result = cmd.output()?;
            if !result.status.success() {
                return Err(invalid("account lookup failed"));
            }
            String::from_utf8(result.stdout).map_err(io::Error::other)
        })
    }
    /// The session supplies its existing time-limited command runner.
    pub fn resolve(run: impl Fn(&mut Command) -> io::Result<String>) -> io::Result<Self> {
        let query = |option: &str| {
            let output = run(Command::new("/usr/bin/id").arg(option))?;
            if output.len() > MAX_IDENTITY_BYTES {
                return Err(invalid("Session identity exceeds budget"));
            }
            Ok(output.trim_end().to_owned())
        };
        let user = query("-run")?;
        let status = std::fs::read_to_string("/proc/self/status")?;
        let ids = status
            .lines()
            .find_map(|line| line.strip_prefix("Groups:"))
            .ok_or_else(|| invalid("Missing kernel group identity"))?
            .split_whitespace()
            .map(|id| {
                id.parse::<u32>()
                    .map(|id| id.to_string())
                    .map_err(io::Error::other)
            })
            .collect::<io::Result<Vec<_>>>()?;
        if ids.len() > MAX_POLICY_ENTRIES {
            return Err(invalid("Too many supplementary groups"));
        }
        let mut groups = BTreeSet::new();
        if !ids.is_empty() {
            let output = run(Command::new("/usr/bin/getent").arg("group").args(&ids))?;
            if output.len() > MAX_IDENTITY_BYTES {
                return Err(invalid("Group identity byte budget"));
            }
            for line in output.lines() {
                let name = line
                    .split(':')
                    .next()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| invalid("Invalid NSS group record"))?;
                groups.insert(name.into());
            }
        }
        if user.is_empty() || user.chars().any(char::is_control) {
            return Err(invalid("Cannot determine kiosk user identity"));
        }
        Ok(Self { user, groups })
    }
}

fn read_policy(path: &Path) -> io::Result<String> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(e),
    };
    if !file.metadata()?.is_file() {
        return Err(invalid("Kiosk policy must be a regular file"));
    }
    let mut data = String::new();
    file.take((MAX_POLICY_BYTES + 1) as u64)
        .read_to_string(&mut data)?;
    if data.len() > MAX_POLICY_BYTES {
        return Err(invalid("Kiosk policy byte budget"));
    }
    Ok(data)
}

fn entries(text: &str) -> io::Result<BTreeMap<(String, String), String>> {
    let mut result = BTreeMap::new();
    let mut group = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            group = name.into();
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| invalid("Malformed kiosk policy entry"))?;
        if key.trim().is_empty() || result.len() >= MAX_POLICY_ENTRIES {
            return Err(invalid("Invalid or excessive kiosk entries"));
        }
        let key = (group.clone(), key.trim().into());
        if result.insert(key, value.trim().into()).is_some() {
            return Err(invalid("Duplicate kiosk policy entry"));
        }
    }
    Ok(result)
}

/// A single immutable observation. Reload at the point of admission.
pub struct KioskPolicy {
    rules: BTreeMap<String, String>,
    default: String,
}
fn validate_module(module: &str) -> io::Result<()> {
    if matches!(module, "" | "." | ".." | "General")
        || module.contains(['/', '[', ']'])
        || module.chars().any(char::is_control)
    {
        return Err(invalid("invalid kiosk module"));
    }
    Ok(())
}
impl KioskPolicy {
    pub fn load(directory: &Path, module: &str) -> io::Result<Self> {
        validate_module(module)?;
        let common = directory.join("kioskrc");
        let specific = directory.join(format!("{module}.kioskrc"));
        let global = read_policy(&common)?;
        let local = read_policy(&specific)?;
        let policy = Self::parse(module, &global, &local)?;
        if global != read_policy(&common)? || local != read_policy(&specific)? {
            return Err(invalid("kiosk policy changed during observation"));
        }
        Ok(policy)
    }
    pub fn parse(module: &str, global: &str, local: &str) -> io::Result<Self> {
        validate_module(module)?;
        if [global, local]
            .iter()
            .any(|s| s.len() > MAX_POLICY_BYTES || s.contains('\0'))
        {
            return Err(invalid("invalid or oversized kiosk policy"));
        }
        let mut global = entries(global)?;
        let default = global
            .remove(&("General".into(), "Default".into()))
            .unwrap_or_else(|| "ALL".into());
        let mut rules = BTreeMap::new();
        for ((group, key), rule) in global {
            if group == module {
                rules.insert(key, rule);
            }
        }
        for ((group, key), rule) in entries(local)? {
            if group.is_empty() {
                rules.insert(key, rule);
            }
        }
        Ok(Self { rules, default })
    }
    pub fn allows(&self, capability: &str, user: &str, groups: &BTreeSet<String>) -> bool {
        if user.is_empty() || capability.is_empty() {
            return false;
        }
        let rule = self.rules.get(capability).unwrap_or(&self.default);
        match rule.as_str() {
            "ALL" => true,
            "NONE" => false,
            _ => rule.split(',').any(|token| {
                token == user || token.strip_prefix('%').is_some_and(|g| groups.contains(g))
            }),
        }
    }
}
