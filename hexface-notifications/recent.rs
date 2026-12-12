//! Typed log rows and local calendar formatting shared by notification clients.
use hex_toolkit::{desktop_bus::BusValue as B, panel_plugins::ClockSettings};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::session_host) struct Row {
    pub id: String,
    pub seconds: i64,
    pub app: String,
    pub icon: String,
    pub summary: String,
    pub body: String,
    pub unread: bool,
}
pub(in crate::session_host) fn plain(text: &str, limit: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = text.chars();
    let mut out: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}
impl Row {
    pub fn parse(v: &B) -> Option<Self> {
        let B::Struct(fields) = v else { return None };
        let [
            B::String(id),
            B::I64(us),
            B::String(_),
            B::String(app_id),
            B::String(name),
            B::String(icon),
            B::String(summary),
            B::String(body),
            B::Array { .. },
            B::I32(_),
            B::Bool(read),
        ] = fields.as_slice()
        else {
            return None;
        };
        if id.is_empty() {
            return None;
        }
        Some(Self {
            id: id.clone(),
            seconds: us.div_euclid(1_000_000),
            app: plain(if name.is_empty() { app_id } else { name }, 64),
            icon: icon.clone(),
            summary: plain(summary, 128),
            body: plain(body, 320),
            unread: !*read,
        })
    }
}
pub(in crate::session_host) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
fn format(seconds: i64, pattern: &str) -> Option<String> {
    let clock = ClockSettings {
        format: pattern.into(),
        ..Default::default()
    };
    clock
        .format_at(seconds)
        .ok()
        .filter(|s| !s.trim().is_empty())
}
pub(in crate::session_host) fn day(seconds: i64) -> Option<String> {
    format(seconds, "%F")
}
pub(in crate::session_host) fn stamp(seconds: i64, now: i64, mode: &str, custom: &str) -> String {
    let fallback = || format(seconds, "%x %R").unwrap_or_else(|| "Unknown time".into());
    match mode {
        "relative-times" if seconds <= now => match now.saturating_sub(seconds) {
            0..60 => "Just now".into(),
            s @ 60..3600 => format!("{} min ago", s / 60),
            s @ 3600..86400 => format!("{} h ago", s / 3600),
            _ => fallback(),
        },
        "iso8601" => format(seconds, "%FT%T%z").unwrap_or_else(fallback),
        "custom" => format(seconds, custom)
            .map(|s| plain(&s, 48))
            .unwrap_or_else(fallback),
        _ => fallback(),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_days_relative_times_and_invalid_custom() {
        assert_ne!(day(1_700_000_000), day(1_700_086_400));
        assert_eq!(stamp(0, 70, "relative-times", ""), "1 min ago");
        assert_eq!(
            stamp(0, 0, "custom", "%Q"),
            stamp(0, 0, "locale-default", "")
        );
        assert_eq!(plain("  hello\nworld", 6), "hello …");
    }
}
