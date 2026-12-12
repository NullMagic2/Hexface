//! Resolve the process account once, separately from interpreting XML policy.
use std::{collections::BTreeSet, io, process::Command};

pub struct Identity {
    name: String,
    groups: BTreeSet<String>,
}

impl Identity {
    pub fn new(name: &str, groups: &[&str]) -> Self {
        Self {
            name: name.to_owned(),
            groups: groups.iter().map(|g| g.to_string()).collect(),
        }
    }

    pub fn current() -> io::Result<Self> {
        fn query(program: &str, arg: &str) -> io::Result<String> {
            let out = Command::new(program).arg(arg).output()?;
            if !out.status.success() {
                return Err(io::Error::other("account lookup failed"));
            }
            String::from_utf8(out.stdout).map_err(io::Error::other)
        }
        let name = query("/usr/bin/id", "-un")?.trim_end().to_string();
        if name.is_empty() {
            return Err(io::Error::other("missing account name"));
        }
        // Like xfconfd's getgrent loop, match explicit members, not primary GIDs.
        let groups = query("/usr/bin/getent", "group")?
            .lines()
            .filter_map(|line| {
                let mut fields = line.splitn(4, ':');
                let group = fields.next()?;
                let members = fields.nth(2)?;
                members
                    .split(',')
                    .any(|member| member == name)
                    .then(|| group.to_owned())
            })
            .collect();
        Ok(Self { name, groups })
    }

    fn matches(&self, list: &str) -> bool {
        list.split(';')
            .filter(|s| !s.is_empty())
            .any(|token| match token.strip_prefix('@') {
                Some(group) => self.groups.contains(group),
                None => token == self.name,
            })
    }

    pub(super) fn policy(&self, locked: &str, unlocked: &str) -> Option<bool> {
        if !unlocked.is_empty() {
            Some(!self.matches(unlocked))
        } else if !locked.is_empty() {
            Some(self.matches(locked))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_lists_match_exact_tokens_and_unlock_wins() {
        let user = Identity::new("alice", &["staff", "users"]);
        for (lock, unlock, expected) in [
            ("", "", None),
            (";alice;bob;", "", Some(true)),
            ("bob; alice;al", "", Some(false)),
            ("*", "", Some(false)),
            ("@staff", "", Some(true)),
            ("@staffers;@root", "", Some(false)),
            ("@staff", "alice", Some(false)),
            ("alice", "@users", Some(false)),
            ("bob", "@other", Some(true)),
            ("", "*", Some(true)),
        ] {
            assert_eq!(user.policy(lock, unlock), expected, "{lock} / {unlock}");
        }
    }
}
