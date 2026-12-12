//! Shared, idempotent upgrade of the xfce4-notifyd channel. Only migrate
//! recognized values. Never use a recursive reset to change a property's type.
use super::*;
pub(super) const KNOWN: &str = "/applications/known_applications";
pub(super) const MUTED: &str = "/applications/muted_applications";
pub(super) const DENIED: &str = "/applications/denied-critical-notifications";
pub(super) const EXCLUDED: &str = "/applications/excluded-from-log";
pub(super) const TIMES: &[&str] = &["locale-default", "relative-times", "iso8601", "custom"];
pub(super) const LEVEL: &[&str] = &["not-fully-shown", "always"];
pub(super) const APPS: &[&str] = &["all", "except-blocked", "only-blocked"];
pub(super) const POSITION: &[&str] = &[
    "top-left",
    "bottom-left",
    "top-right",
    "bottom-right",
    "top-center",
    "bottom-center",
];
pub(super) const OUTPUT: &[&str] = &["active-monitor", "primary-monitor", "all-monitors"];
pub(super) const FIELDS: &[&str] = &["full", "icon-summary", "icon-appname"];
const LEGACY: &str = "/primary-monitor";
const MONITOR: &str = "/show-notifications-on";
const LIMIT: &str = "/log-max-size";
const ENABLED: &str = "/log-max-size-enabled";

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
fn legacy_enum(key: &str, v: &V) -> Option<V> {
    let names = match key {
        "/date-time-format" => TIMES,
        "/log-level" => LEVEL,
        "/log-level-apps" => APPS,
        "/notify-location" => POSITION,
        MONITOR => OUTPUT,
        "/notification-display-fields" => FIELDS,
        _ => return None,
    };
    Some(V::String(names.get(number(Some(v))? as usize)?.to_string()))
}
pub(in crate::session_host) fn migrate(c: &mut Channel) {
    if c.cached(MONITOR).is_none()
        && let Some(n @ 0..=1) = number(c.cached(LEGACY))
        && c.set(MONITOR, V::String(OUTPUT[n as usize].into())).is_ok()
        && matches!(c.cached(MONITOR),Some(V::String(v)) if v==OUTPUT[n as usize])
    {
        let _ = c.reset(LEGACY, false);
    }
    if c.cached(ENABLED).is_none()
        && let Some(n) = number(c.cached(LIMIT))
        && c.set(ENABLED, V::Bool(n != 0)).is_ok()
        && n == 0
    {
        let _ = c.set(LIMIT, numeric(c.cached(LIMIT), 1000));
    }
    for key in [
        "/date-time-format",
        "/log-level",
        "/log-level-apps",
        "/notify-location",
        MONITOR,
        "/notification-display-fields",
    ] {
        if let Some(old) = c.cached(key).cloned()
            && let Some(v) = legacy_enum(key, &old)
            && matches!(c.get(key),Ok(Some(ref current)) if *current==old)
        {
            // SetProperty replaces an unbound value directly. A denied write leaves the old number intact.
            let _ = c.set(key, v);
        }
    }
}

pub(super) fn names(values: &Values, key: &str) -> Result<Vec<String>> {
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
pub(super) fn membership(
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
pub(super) fn write(before: &Values, changes: Vec<(&str, Option<V>)>) -> Result<()> {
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
        for (key, i, name) in [
            ("/notify-location", 5, "bottom-center"),
            ("/log-level", 1, "always"),
            ("/date-time-format", 3, "custom"),
            ("/log-level-apps", 2, "only-blocked"),
        ] {
            let new = legacy_enum(key, &V::U32(i)).unwrap();
            assert_eq!(new, V::String(name.into()));
            assert!(legacy_enum(key, &new).is_none());
            assert!(legacy_enum(key, &V::I32(-1)).is_none());
            assert!(legacy_enum(key, &V::U32(100)).is_none());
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
