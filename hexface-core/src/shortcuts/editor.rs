//! Preview conflicts first. No channel changes are made while a prompt is open.
use super::*;
use crate::ui::dialogs::Prompt;

#[derive(Default)]
pub struct OverlapGroups(Vec<BTreeSet<String>>);
impl OverlapGroups {
    /// Only sections explicitly declared mutually exclusive may share a key.
    pub fn allow(&mut self, sections: &[&str]) {
        self.0
            .push(sections.iter().map(|s| s.to_string()).collect())
    }
    pub fn permits(&self, a: &str, b: &str) -> bool {
        a != b
            && self
                .0
                .iter()
                .any(|group| group.contains(a) && group.contains(b))
    }
}
#[derive(Debug, PartialEq, Eq)]
pub struct Conflict {
    pub provider: String,
    pub previous: Binding,
    pub replacement: Binding,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Cancel,
    Apply,
    Replace,
}
pub struct Proposal {
    before: Properties,
    after: Properties,
    conflicts: Vec<Conflict>,
}
impl Proposal {
    pub fn conflicts(&self) -> &[Conflict] {
        &self.conflicts
    }
    pub fn prompt(&self, parent: &hextk::Window) -> crate::ui::Result<Option<Prompt>> {
        if self.conflicts.is_empty() {
            return Ok(None);
        }
        let details = self
            .conflicts
            .iter()
            .map(|c| {
                format!(
                    "{} is used by {} ({}). Assign it to {}?",
                    c.previous.accelerator,
                    c.previous.label(&c.provider),
                    c.provider,
                    c.replacement.action
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        Ok(Some(Prompt::confirm(
            Some(parent),
            "Keyboard shortcuts",
            "Replace existing shortcuts?",
            &details,
            "Replace",
        )?))
    }
}
fn clone_defaults(values: &mut Properties, name: &str) {
    let base = format!("/{name}/custom/");
    let defaults = format!("/{name}/default/");
    values.retain(|k, _| !k.starts_with(&base));
    let copy = values
        .iter()
        .filter_map(|(k, v)| {
            k.strip_prefix(&defaults)
                .map(|suffix| (format!("{base}{suffix}"), v.clone()))
        })
        .collect::<Vec<_>>();
    values.extend(copy);
    values.insert(format!("{base}override"), V::Bool(true));
}
fn ensure_custom(values: &mut Properties, name: &str) -> io::Result<()> {
    if !Provider::read(values, name)?.custom {
        clone_defaults(values, name);
    }
    values.insert(format!("/{name}/custom/override"), V::Bool(true));
    Ok(())
}
fn remove(values: &mut Properties, name: &str, b: &Binding) {
    let path = format!("/{name}/custom/{}", b.accelerator);
    values.remove(&path);
    values.remove(&format!("{path}/startup-notify"));
}
impl Registry {
    pub fn register(&mut self, name: &str) -> io::Result<Vec<Change>> {
        provider_name(name)?;
        self.refresh()?;
        let before = self.channel.cached_properties().clone();
        let mut after = before.clone();
        let mut names = providers(&before)?;
        if !names.iter().any(|n| n == name) {
            names.push(name.to_owned())
        }
        after.insert(PROVIDERS.into(), names.encode().map_err(bad)?);
        ensure_custom(&mut after, name)?;
        self.commit(before, after)
    }
    pub fn unregister(&mut self, name: &str) -> io::Result<Vec<Change>> {
        self.refresh()?;
        let before = self.channel.cached_properties().clone();
        let mut names = providers(&before)?;
        names.retain(|p| p != name);
        let mut after = before.clone();
        after.insert(PROVIDERS.into(), names.encode().map_err(bad)?);
        self.commit(before, after)
    }
    /// Passing the old accelerator moves a single binding. Other keys for the
    /// same command remain assigned. None as replacement clears the old key.
    pub fn edit(
        &mut self,
        name: &str,
        old: Option<&str>,
        replacement: Option<Binding>,
        groups: &OverlapGroups,
    ) -> io::Result<Proposal> {
        self.prepare(name, Some((old, replacement)), groups)
    }
    pub fn reset(&mut self, name: &str, groups: &OverlapGroups) -> io::Result<Proposal> {
        self.prepare(name, None, groups)
    }
    fn prepare(
        &mut self,
        name: &str,
        edit: Option<(Option<&str>, Option<Binding>)>,
        groups: &OverlapGroups,
    ) -> io::Result<Proposal> {
        self.refresh()?;
        let current = self
            .snapshot
            .providers
            .get(name)
            .ok_or_else(|| bad("Provider not registered"))?;
        let before = self.channel.cached_properties().clone();
        let mut after = before.clone();
        let mut conflicts = vec![];
        let candidates = if let Some((old, replacement)) = edit {
            ensure_custom(&mut after, name)?;
            if let Some(old) = old {
                let existing = current
                    .bindings
                    .get(&canonical(old)?)
                    .ok_or_else(|| bad("Shortcut no longer exists"))?;
                remove(&mut after, name, existing);
            }
            if let Some(b) = replacement {
                let key = canonical(&b.accelerator)?;
                if b.action.trim().is_empty() {
                    return Err(bad("Expected an action"));
                }
                if name == WM
                    && !WM_FEATURES.iter().any(|(id, _)| *id == b.action)
                    && !matches!(
                        b.action.as_str(),
                        "layout_picker_key"
                            | "below_key"
                            | "cycle_reverse_apps_key"
                            | "cycle_reverse_app_windows_key"
                    )
                {
                    return Err(bad("Unknown window action"));
                }
                if let Some(previous) = Provider::read(&after, name)?.bindings.get(&key) {
                    if previous.action != b.action {
                        conflicts.push(Conflict {
                            provider: name.into(),
                            previous: previous.clone(),
                            replacement: b.clone(),
                        });
                    }
                    remove(&mut after, name, previous);
                }
                let path = format!("/{name}/custom/{}", b.accelerator);
                after.insert(path.clone(), V::String(b.action.clone()));
                if b.startup_notify {
                    after.insert(format!("{path}/startup-notify"), V::Bool(true));
                }
                vec![(key, b)]
            } else {
                vec![]
            }
        } else {
            clone_defaults(&mut after, name);
            Provider::read(&after, name)?.bindings.into_iter().collect()
        };
        for (other, provider) in &self.snapshot.providers {
            if other == name || groups.permits(other, name) {
                continue;
            }
            for (key, b) in &candidates {
                if let Some(previous) = provider.bindings.get(key) {
                    conflicts.push(Conflict {
                        provider: other.clone(),
                        previous: previous.clone(),
                        replacement: b.clone(),
                    });
                    ensure_custom(&mut after, other)?;
                    remove(&mut after, other, previous);
                }
            }
        }
        Snapshot::default().update(&after)?;
        Ok(Proposal {
            before,
            after,
            conflicts,
        })
    }
    pub fn apply(&mut self, proposal: Proposal, decision: Decision) -> io::Result<Vec<Change>> {
        if decision == Decision::Cancel {
            return Ok(vec![]);
        }
        if !proposal.conflicts.is_empty() && decision != Decision::Replace {
            return Err(bad("Reassignment requires confirmation"));
        }
        self.commit(proposal.before, proposal.after)
    }
    fn write(&mut self, path: &str, value: Option<&V>) -> io::Result<()> {
        match value {
            Some(v) => self.channel.set(path, v.clone()),
            None => self.channel.reset(path, false),
        }
        .map_err(bad)
    }
    fn commit(&mut self, before: Properties, after: Properties) -> io::Result<Vec<Change>> {
        Snapshot::default().update(&after)?;
        let mut paths = before
            .keys()
            .chain(after.keys())
            .filter(|k| before.get(*k) != after.get(*k))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        // Publish registration and override flags after the provider data.
        paths.sort_by_key(|k| {
            if k.as_str() == PROVIDERS {
                4
            } else if k.ends_with("/override") {
                3
            } else if k.ends_with("/startup-notify") {
                0
            } else if after.contains_key(*k) {
                1
            } else {
                2
            }
        });
        for &path in &paths {
            Key::new(CHANNEL, path, Scope::Property)
                .map_err(|_| bad("Invalid shortcut property"))?;
            if self.channel.is_locked(path).map_err(bad)? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    path.clone(),
                ));
            }
        }
        self.channel.refresh().map_err(bad)?;
        if self.channel.cached_properties() != &before {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Shortcut settings changed. Review again.",
            ));
        }
        for (i, &path) in paths.iter().enumerate() {
            let result = if i % 8 == 0 { self.drain() } else { Ok(()) };
            if let Err(error) = result.and_then(|()| self.write(path, after.get(path))) {
                // Xfconf has no multi-key transaction. Only roll back our own writes.
                for &previous in paths[..i].iter().rev() {
                    if self
                        .channel
                        .get(previous)
                        .is_ok_and(|v| v.as_ref() == after.get(previous))
                    {
                        self.write(previous, before.get(previous))?;
                    }
                }
                return Err(error);
            }
        }
        self.refresh()
    }
}
