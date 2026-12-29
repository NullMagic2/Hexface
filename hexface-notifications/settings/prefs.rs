//! Shared, idempotent upgrade of the xfce4-notifyd channel. Only migrate
//! recognized values. Never use a recursive reset to change a property's type.
use super::*;
pub(in crate::session_host) const KNOWN: &str = "/applications/known_applications";
pub(in crate::session_host) const MUTED: &str = "/applications/muted_applications";
pub(in crate::session_host) const DENIED: &str = "/applications/denied-critical-notifications";
pub(in crate::session_host) const EXCLUDED: &str = "/applications/excluded-from-log";
pub(super) const TIMES: &[&str] = &["locale-default", "relative-times", "iso8601", "custom"];
const LIMIT: &str = "/log-max-size";
const ENABLED: &str = "/log-max-size-enabled";
const TIME: &str = "/date-time-format";

pub(super) fn number(value: Option<&V>) -> Option<u32> {
    match value? {
        V::U32(n) => Some(*n),
        V::I32(n) => u32::try_from(*n).ok(),
        _ => None,
    }
}
pub(super) fn numeric(old: Option<&V>, n: u32) -> V {
    if matches!(old, Some(V::I32(_))) {
        V::I32(n as i32)
    } else {
        V::U32(n)
    }
}
fn time_name(value: &V) -> Option<V> {
    let index = number(Some(value))? as usize;
    Some(V::String(TIMES.get(index)?.to_string()))
}
pub(in crate::session_host) fn migrate(c: &mut Channel) {
    if c.cached(ENABLED).is_none()
        && let Some(n) = number(c.cached(LIMIT))
        && c.set(ENABLED, V::Bool(n != 0)).is_ok()
        && n == 0
    {
        let _ = c.set(LIMIT, numeric(c.cached(LIMIT), 1000));
    }
    if let Some(old) = c.cached(TIME).cloned()
        && let Some(name) = time_name(&old)
        && matches!(c.get(TIME), Ok(Some(ref current)) if *current == old)
    {
        // SetProperty replaces an unbound value directly. A denied write leaves the old number intact.
        let _ = c.set(TIME, name);
    }
}

pub(in crate::session_host) fn names(values: &Values, key: &str) -> Result<Vec<String>> {
    match values.get(key) {
        None => Ok(Vec::new()),
        Some(V::Array(entries)) => entries
            .iter()
            .map(|entry| match entry {
                V::String(s) => Ok(s.clone()),
                _ => Err("Invalid application list".into()),
            })
            .collect(),
        _ => Err("Invalid application list".into()),
    }
}
pub(in crate::session_host) fn membership(
    snapshot: &Values,
    key: &str,
    id: &str,
    present: bool,
) -> Result<Option<V>> {
    let mut old = names(snapshot, key)?;
    if old.iter().any(|v| v == id) == present {
        return Ok(None);
    }
    if present {
        old.push(id.to_owned())
    } else {
        old.retain(|v| v != id)
    }
    Ok(Some(V::Array(old.into_iter().map(V::String).collect())))
}
pub(in crate::session_host) fn write(before: &Values, changes: Vec<(&str, Option<V>)>) -> Result<()> {
    let mut c = Channel::connect_session("xfce4-notifyd")?;
    c.refresh()?;
    for (k, _) in &changes {
        if c.is_locked(k)? {
            return Err(format!("{k} is locked").into());
        }
        if c.cached(k) != before.get(*k) {
            return Err(format!("{k} changed elsewhere. Reload before applying.").into());
        }
    }
    for (k, value) in changes {
        match value {
            Some(V::Array(v)) if v.is_empty() => c.reset(k, false)?,
            Some(v) => c.set(k, v)?,
            None => c.reset(k, false)?,
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_migrations() {
        let new = time_name(&V::U32(3)).unwrap();
        assert_eq!(new, V::String("custom".into()));
        for unknown in [new, V::I32(-1), V::U32(100)] {
            assert!(time_name(&unknown).is_none());
        }
    }
    #[test]
    fn sender_lists_are_independent() {
        let m = Values::from([(
            KNOWN.into(),
            V::Array(vec![V::String("Mail".into()), V::String("Mail 2".into())]),
        )]);
        assert_eq!(
            membership(&m, KNOWN, "Mail", false).unwrap(),
            Some(V::Array(vec![V::String("Mail 2".into())]))
        );
        assert!(membership(&m, MUTED, "Mail", false).unwrap().is_none());
        assert_eq!(
            membership(&m, DENIED, "Mail", true).unwrap(),
            Some(V::Array(vec![V::String("Mail".into())]))
        );
    }
}
