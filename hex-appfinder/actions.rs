//! Xfconf action snapshots. The editor preserves list order and IDs, while
//! resolution uses a separate, lazily compiled precedence order.
use super::{Result, search::pattern::Captures};
use crate::xfconf::{XfconfChannel, XfconfValue as V};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

const MAX: usize = 4096;
const MAX_RULES: usize = 256;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rule {
    pub id: i32,
    pub regex: bool,
    pub pattern: String,
    pub command: String,
    pub save: bool,
}
#[derive(Debug)]
pub struct Rules {
    pub list: Vec<Rule>,
    pub invalid: bool,
    custom: bool,
    order: OnceLock<Vec<(usize, Option<Captures>)>>,
}
impl PartialEq for Rules {
    fn eq(&self, other: &Self) -> bool {
        self.custom == other.custom && self.invalid == other.invalid && self.list == other.list
    }
}
impl Eq for Rules {}
impl Default for Rules {
    fn default() -> Self {
        let list = [
            (true, r"^(file|http|https):\/\/(.*)$", r"exo-open \0", false),
            (false, "$", "exo-open --launch TerminalEmulator %s", true),
            (
                false,
                "!w",
                "exo-open --launch WebBrowser http://en.wikipedia.org/wiki/%s",
                false,
            ),
            (
                false,
                "#",
                "exo-open --launch TerminalEmulator man %s",
                false,
            ),
            (false, "/", "exo-open --launch FileManager %S", false),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (regex, p, c, save))| Rule {
            id: i as i32 + 1,
            regex,
            pattern: p.into(),
            command: c.into(),
            save,
        })
        .collect();
        Self {
            list,
            invalid: false,
            custom: false,
            order: OnceLock::new(),
        }
    }
}
fn field(id: i32, key: &str) -> String {
    format!("/actions/action-{id}/{key}")
}

impl Rules {
    pub fn read(values: &BTreeMap<String, V>) -> Self {
        let Some(value) = values.get("/actions") else {
            return Self::default();
        };
        let mut out = Self {
            list: vec![],
            invalid: false,
            custom: true,
            order: OnceLock::new(),
        };
        let V::Array(ids) = value else {
            out.invalid = true;
            return out;
        };
        let mut seen = BTreeSet::new();
        out.invalid = ids.len() > MAX_RULES;
        for id in ids.iter().take(MAX_RULES) {
            let V::I32(id) = *id else {
                out.invalid = true;
                continue;
            };
            if !seen.insert(id) {
                out.invalid = true;
                continue;
            }
            let mut r = Rule {
                id,
                ..Rule::default()
            };
            for key in ["type", "pattern", "command", "save"] {
                match (key, values.get(&field(id, key))) {
                    (_, None) => (),
                    ("type", Some(V::I32(n @ 0..=1))) => r.regex = *n == 1,
                    ("save", Some(V::Bool(v))) => r.save = *v,
                    ("pattern", Some(V::String(v))) if v.len() <= MAX => r.pattern = v.clone(),
                    ("command", Some(V::String(v))) if v.len() <= MAX => r.command = v.clone(),
                    _ => out.invalid = true,
                }
            }
            out.list.push(r);
        }
        out
    }
    // A settings writer may have changed a rule since the last catalog poll.
    // In particular a removed rule must never turn into a raw Run invocation.
    pub fn resolve_for_launch(
        &self,
        text: &str,
        save_history: &mut bool,
    ) -> Result<Option<(String, bool)>> {
        match XfconfChannel::connect_session("xfce4-appfinder") {
            Ok(mut c) => {
                c.refresh()?;
                if Self::read(c.cached_properties()) != *self {
                    return Err("Actions changed. Review the command and retry.".into());
                }
                *save_history &= super::settings::flag(&c, "/save-history");
            }
            Err(e) if self.custom => return Err(e.into()),
            Err(_) => (), // Standalone finder without a session bus.
        }
        self.resolve(text)
    }

    pub fn resolve(&self, text: &str) -> Result<Option<(String, bool)>> {
        if self.invalid {
            return Err("Invalid action settings".into());
        }
        if text.len() > MAX {
            return Err("Action input exceeds 4096 bytes".into());
        }
        if text.trim().is_empty() {
            return Ok(None);
        }
        let ordered = self.order.get_or_init(|| {
            let mut rules: Vec<_> = self
                .list
                .iter()
                .enumerate()
                .filter(|(_, r)| !r.pattern.is_empty() && !r.command.trim().is_empty())
                .collect();
            rules.sort_by(|(_, a), (_, b)| {
                a.regex
                    .cmp(&b.regex)
                    .then_with(|| b.pattern.cmp(&a.pattern))
            });
            rules
                .into_iter()
                .map(|(i, r)| {
                    (
                        i,
                        if r.regex {
                            Captures::compile(&r.pattern)
                        } else {
                            None
                        },
                    )
                })
                .collect()
        });
        let mut budget = 250_000;
        let mut invalid = false;
        for (i, compiled) in ordered {
            let r = &self.list[*i];
            let command = if r.regex {
                let Some(re) = compiled else {
                    invalid = true;
                    continue;
                };
                let Some(groups) = re.find(text, &mut budget)? else {
                    continue;
                };
                expand(&r.command, Some(&groups), text, "")?
            } else {
                let Some(rest) = text.strip_prefix(&r.pattern) else {
                    continue;
                };
                expand(&r.command, None, text, rest.trim_start())?
            };
            if command.trim().is_empty() {
                return Err("Action produced an empty command".into());
            }
            return Ok(Some((command, r.save)));
        }
        if invalid {
            return Err("Invalid regular expression in custom actions".into());
        }
        Ok(None)
    }

    // Reject stale editors, including another client changing a field without
    // changing /actions. Publish new IDs only once their fields are ready.
    pub fn write(&self, c: &mut XfconfChannel, edit: Edit) -> Result<Option<i32>> {
        c.refresh()?;
        if &Self::read(c.cached_properties()) != self {
            return Err("Actions changed. Reload before editing.".into());
        }
        if c.is_locked("/actions")? {
            return Err("Actions locked by policy".into());
        }
        if matches!(edit, Edit::Reset) {
            c.reset("/actions", true)?;
            return Ok(None);
        }
        if self.invalid {
            return Err("Invalid actions. Reset or repair them in Xfconf.".into());
        }
        let mut list = self.list.clone();
        let mut selected = None;
        let mut remove = None;
        match edit {
            Edit::Save(existing, mut r) => {
                if r.pattern.is_empty()
                    || r.command.trim().is_empty()
                    || r.pattern.len() > MAX
                    || r.command.len() > MAX
                {
                    return Err("Enter a pattern and command (up to 4096 bytes).".into());
                }
                if r.regex {
                    let re = Captures::compile(&r.pattern)
                        .ok_or("Invalid or unsupported regular expression")?;
                    expand(&r.command, Some(&vec![""; re.count()]), "", "")?;
                }
                if let Some(id) = existing {
                    r.id = id;
                    *list
                        .iter_mut()
                        .find(|a| a.id == id)
                        .ok_or("Action removed")? = r;
                    selected = Some(id);
                } else {
                    if list.len() >= MAX_RULES {
                        return Err("Action limit reached".into());
                    }
                    let mut used: BTreeSet<i32> = list.iter().map(|r| r.id).collect();
                    used.extend(c.cached_properties().keys().filter_map(|p| {
                        p.strip_prefix("/actions/action-")?
                            .split('/')
                            .next()?
                            .parse::<i32>()
                            .ok()
                    }));
                    r.id = (1..=i32::MAX)
                        .find(|id| !used.contains(id))
                        .ok_or("No free action IDs")?;
                    selected = Some(r.id);
                    list.push(r);
                }
            }
            Edit::Remove(id) => {
                if !list.iter().any(|r| r.id == id) {
                    return Err("Action removed".into());
                }
                list.retain(|r| r.id != id);
                remove = Some(format!("/actions/action-{id}"));
            }
            Edit::Reset => return Ok(None),
        }
        let mut changes = vec![];
        for r in &list {
            if self.custom && selected != Some(r.id) {
                continue;
            }
            for (key, value) in [
                ("type", V::I32(r.regex as i32)),
                ("pattern", V::String(r.pattern.clone())),
                ("command", V::String(r.command.clone())),
                ("save", V::Bool(r.save)),
            ] {
                let path = field(r.id, key);
                if c.cached(&path) != Some(&value) {
                    changes.push((path, value));
                }
            }
        }
        let ids = V::Array(list.iter().map(|r| V::I32(r.id)).collect());
        if c.cached("/actions") != Some(&ids) {
            changes.push(("/actions".into(), ids));
        }
        for (path, _) in &changes {
            if c.is_locked(path)? {
                return Err(format!("Locked setting {path}").into());
            }
        }
        if let Some(path) = &remove {
            for key in ["type", "pattern", "command", "save"] {
                if c.is_locked(&format!("{path}/{key}"))? {
                    return Err("Action locked by policy".into());
                }
            }
        }
        let before = c.cached_properties().clone();
        for (i, (path, v)) in changes.iter().enumerate() {
            if let Err(e) = c.set(path, v.clone()) {
                for (p, applied) in changes[..=i].iter().rev() {
                    if c.get(p).ok().flatten().as_ref() == Some(applied) {
                        let _ = match before.get(p) {
                            Some(old) => c.set(p, old.clone()),
                            None => c.reset(p, false),
                        };
                    }
                }
                return Err(e.into());
            }
        }
        if let Some(path) = remove {
            if self.custom {
                c.reset(&path, true)?;
            }
        }
        Ok(selected)
    }
}
pub enum Edit {
    Save(Option<i32>, Rule),
    Remove(i32),
    Reset,
}

fn expand(template: &str, groups: Option<&[&str]>, text: &str, rest: &str) -> Result<String> {
    let mut chars = template.chars().peekable();
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        match (ch, groups) {
            ('%', None) => match chars.next() {
                Some('s') => out.push_str(rest),
                Some('S') => out.push_str(text),
                Some('%') | None => out.push('%'),
                _ => (),
            },
            ('\\', Some(groups)) => {
                let err = "Invalid capture reference";
                let n = match chars.next().ok_or(err)? {
                    '\\' => {
                        out.push('\\');
                        continue;
                    }
                    'g' => {
                        if chars.next() != Some('<') {
                            return Err(err.into());
                        }
                        let digits: String =
                            std::iter::from_fn(|| chars.next_if(char::is_ascii_digit)).collect();
                        if chars.next() != Some('>') {
                            return Err(err.into());
                        }
                        digits.parse::<usize>().map_err(|_| err)?
                    }
                    c if c.is_ascii_digit() => {
                        let mut n = c as usize - '0' as usize;
                        if let Some(d) = chars.next_if(char::is_ascii_digit) {
                            n = n * 10 + d as usize - '0' as usize;
                        }
                        n
                    }
                    _ => return Err(err.into()),
                };
                out.push_str(groups.get(n).ok_or(err)?);
            }
            _ => out.push(ch),
        }
        if out.len() > 16384 {
            return Err("Expanded command too long".into());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(pattern: &str, command: &str, regex: bool) -> Rules {
        Rules::read(&BTreeMap::from([
            ("/actions".into(), V::Array(vec![V::I32(77)])),
            (field(77, "pattern"), V::String(pattern.into())),
            (field(77, "command"), V::String(command.into())),
            (field(77, "type"), V::I32(regex as i32)),
        ]))
    }
    #[test]
    fn missing_and_explicit_empty_are_distinct() {
        let r = Rules::read(&BTreeMap::new());
        for (s, cmd, save) in [
            ("$  abc", "exo-open --launch TerminalEmulator abc", true),
            ("# df", "exo-open --launch TerminalEmulator man df", false),
            (
                "!w abc",
                "exo-open --launch WebBrowser http://en.wikipedia.org/wiki/abc",
                false,
            ),
            ("/foo", "exo-open --launch FileManager /foo", false),
            ("file:///foo", "exo-open file:///foo", false),
        ] {
            assert_eq!(r.resolve(s).unwrap(), Some((cmd.into(), save)));
        }
        let r = Rules::read(&BTreeMap::from([("/actions".into(), V::Array(vec![]))]));
        assert_eq!(r.resolve("# df").unwrap(), None);
        assert_eq!(one("x", "", false).resolve("x abc").unwrap(), None);
        assert_eq!(one("", "bad", false).resolve("abc").unwrap(), None);
        assert!(
            Rules::read(&BTreeMap::from([("/actions".into(), V::Bool(false))]))
                .resolve("abc")
                .is_err()
        );
    }
    #[test]
    fn prefix_unicode_quotes_and_limits() {
        let r = one("λ", "go %s %S %% %q end%", false);
        assert_eq!(
            r.resolve("λ   'São Paulo'").unwrap(),
            Some(("go 'São Paulo' λ   'São Paulo' %  end%".into(), false))
        );
        assert!(r.resolve(&"λ".repeat(3000)).is_err());
        assert!(
            one("λ", "%S%S%S%S%S", false)
                .resolve(&"λ".repeat(2048))
                .is_err()
        );
    }
    #[test]
    fn captures_follow_greedy_order_and_utf8_boundaries() {
        let r = one(r"((猫|ç)+)-(\d{1,3})(x)?", r"go \0 \1 \2 \g<3> '\4'", true);
        assert_eq!(
            r.resolve("a猫ç-1234").unwrap(),
            Some(("go 猫ç-123 猫ç ç 123 ''".into(), false))
        );
        assert_eq!(
            r.resolve("ç-1x").unwrap(),
            Some(("go ç-1x ç ç 1 'x'".into(), false))
        );
        assert!(r.order.get().is_some());
        assert!(
            one("^(a|ab)c$", r"\1", true)
                .resolve("abc")
                .unwrap()
                .is_some()
        );
        assert_eq!(
            one("^(.+)(.)$", r"\1 \2", true)
                .resolve("abcd")
                .unwrap()
                .unwrap()
                .0,
            "abc d"
        );
    }
    #[test]
    fn invalid_rules_and_resource_limits_do_not_fall_through() {
        for (pattern, cmd) in [
            ("(", "go"),
            ("a", r"\1"),
            ("(a)", r"\g<2>"),
            ("a", r"\g<x>"),
            ("a", r"\"),
            ("(a){128}{3}", "go"),
            ("((a){128}){128}", "go"),
        ] {
            assert!(one(pattern, cmd, true).resolve("a").is_err());
        }
        assert!(
            one("^(a?)*b", "go", true)
                .resolve(&"a".repeat(1200))
                .unwrap()
                .is_none()
        );
    }
}
