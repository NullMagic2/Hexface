//! Shared property schema for the service, live view, editor and shortcuts.
use super::Result;
use crate::xfconf::{XfconfChannel, XfconfValue as V};

pub const OPTIONS: &[(&str, &str)] = &[
    ("/enable-service", "Keep service running"),
    ("/single-window", "Single window"),
    ("/icon-view", "Icon view"),
    ("/text-beside-icons", "Text beside icons"),
    ("/hide-category-pane", "Hide categories"),
    ("/category-icon-size", "Category icon size"),
    ("/generic-names", "Generic names"),
    ("/item-icon-size", "Item icon size"),
    ("/remember-category", "Remember category"),
    ("/sort-by-frecency", "Rank by usage"),
    ("/single-click-execute", "Single click launch"),
    ("/always-center", "Center window"),
    ("/close-on-focus-lost", "Close on focus loss"),
    ("/hide-window-decorations", "Hide decorations"),
    ("/disable-completion", "Disable completion"),
    ("/save-history", "Save history"),
];

pub fn default_for(key: &str) -> V {
    match key {
        "/item-icon-size" => V::U32(2),
        "/category-icon-size" => V::U32(1),
        "/enable-service"
        | "/single-window"
        | "/hide-category-pane"
        | "/always-center"
        | "/save-history" => V::Bool(true),
        _ => V::Bool(false),
    }
}

pub fn value(key: &str, raw: Option<&V>) -> Option<V> {
    match (default_for(key), raw) {
        (default, None) => Some(default),
        (V::Bool(_), Some(v @ V::Bool(_))) => Some(v.clone()),
        (V::U32(_), Some(v @ V::U32(0..=6))) => Some(v.clone()),
        (V::U32(_), Some(V::I32(n @ 0..=6))) => Some(V::U32(*n as u32)),
        _ => None,
    }
}
pub fn flag(c: &XfconfChannel, key: &str) -> bool {
    matches!(
        value(key, c.cached(key)).unwrap_or_else(|| default_for(key)),
        V::Bool(true)
    )
}
pub fn size(c: &XfconfChannel, key: &str) -> usize {
    match value(key, c.cached(key)).unwrap_or_else(|| default_for(key)) {
        V::U32(n) => n as usize,
        _ => 0,
    }
}
pub fn enabled(c: &XfconfChannel, key: &str) -> bool {
    match key {
        "/single-window" => flag(c, "/enable-service"),
        "/text-beside-icons" => flag(c, "/icon-view"),
        "/category-icon-size" => !flag(c, "/hide-category-pane"),
        _ => true,
    }
}
pub fn change(c: &mut XfconfChannel, key: &str, new: V) -> Result<()> {
    if !OPTIONS.iter().any(|(k, _)| *k == key)
        || !enabled(c, key)
        || value(key, Some(&new)).is_none()
        || value(key, c.cached(key)).is_none()
    {
        return Err("Invalid or inactive preference".into());
    }
    let before = c.cached(key).cloned();
    if c.get(key)? != before {
        return Err("Preference changed".into());
    }
    c.set(key, new)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_preferences_are_not_missing_values() {
        assert_eq!(value("/enable-service", None), Some(V::Bool(true)));
        assert_eq!(value("/enable-service", Some(&V::U32(1))), None);
        assert_eq!(value("/item-icon-size", Some(&V::I32(6))), Some(V::U32(6)));
        assert_eq!(value("/item-icon-size", Some(&V::I32(-1))), None);
        assert_eq!(value("/item-icon-size", Some(&V::U32(7))), None);
    }
}
