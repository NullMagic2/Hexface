//! Notification policy belongs to the service thread, never a display copy.
use super::*;
use hex_toolkit::xfconf::{XfconfChannel, XfconfValue as V};

const KNOWN: &str = "/applications/known_applications";
const MUTED: &str = "/applications/muted_applications";
const DENIED: &str = "/applications/denied-critical-notifications";

#[derive(Clone, Default)]
pub(super) struct Hints {
    pub desktop: Option<String>,
    pub urgency: u8,
    pub transient: bool,
    pub icon_only: bool,
    pub action_icons: bool,
    pub value: Option<i32>,
    pub image_path: Option<String>,
    pub icon_data: Option<NotificationImageData>,
    pub sound_file: Option<String>,
    pub sound_name: Option<String>,
    pub suppress: bool,
}

pub(super) struct Policy {
    channel: Option<XfconfChannel>,
    next_read: Instant,
    pub appearance: content::Appearance,
    pub quiet: bool,
    pub silent: bool,
    expiry: lifetime::Expiry,
    gauge: bool,
    muted: Vec<String>,
    denied: Vec<String>,
}

fn strings(value: Option<&V>) -> Vec<String> {
    if let Some(V::Array(items)) = value {
        items
            .iter()
            .filter_map(|v| {
                if let V::String(s) = v {
                    Some(s.clone())
                } else {
                    None
                }
            })
            .collect()
    } else {
        vec![]
    }
}

// Xfce matches the words of the sender against prefixes of words in a
// muted entry. Critical permission and registration use exact equality.
fn matches_mute(sender: &str, entry: &str) -> bool {
    let sender = sender.to_lowercase();
    let entry = entry.to_lowercase();
    let words = |c: char| !c.is_alphanumeric();
    let mut search = sender.split(words).filter(|w| !w.is_empty()).peekable();
    if search.peek().is_none() {
        return sender == entry;
    }
    search.all(|word| entry.split(words).any(|token| token.starts_with(word)))
}

impl Policy {
    pub fn new() -> Self {
        Self {
            channel: None,
            next_read: Instant::now(),
            appearance: Default::default(),
            quiet: false,
            silent: false,
            expiry: Default::default(),
            gauge: true,
            muted: vec![],
            denied: vec![],
        }
    }
    pub fn refresh(&mut self, force: bool) {
        if (!force || self.channel.is_none()) && Instant::now() < self.next_read {
            return;
        }
        self.next_read = Instant::now() + Duration::from_millis(150);
        if self.sync().is_err() {
            self.channel = None;
            self.next_read = Instant::now() + Duration::from_secs(2);
        }
    }
    fn sync(&mut self) -> Result<()> {
        if self.channel.is_none() {
            let mut channel = XfconfChannel::connect_session("xfce4-notifyd")?;
            channel.refresh()?;
            super::super::notification_settings::prefs::migrate(&mut channel);
            self.channel = Some(channel);
        }
        let Some(c) = self.channel.as_mut() else {
            return Ok(());
        };
        let mut changed = false;
        for _ in 0..32 {
            if c.poll(Duration::ZERO)?.is_none() {
                break;
            }
            changed = true;
        }
        if changed {
            c.refresh()?;
        }
        let flag = |key, default| match c.cached(key) {
            Some(V::Bool(v)) => *v,
            _ => default,
        };
        self.appearance = content::Appearance::read(c);
        self.quiet = flag("/do-not-disturb", false);
        self.silent = flag("/mute-sounds", false);
        self.expiry = lifetime::Expiry::read(c);
        self.gauge = flag("/gauge-ignores-dnd", true);
        self.muted = strings(c.cached(MUTED));
        self.denied = strings(c.cached(DENIED));
        Ok(())
    }
    fn register(&mut self, name: &str) {
        let Some(c) = self.channel.as_mut() else {
            return;
        };
        let mut known = strings(c.cached(KNOWN));
        if known.iter().any(|n| n == name) {
            return;
        }
        known.insert(0, name.into());
        known.sort_by_cached_key(|s| s.to_ascii_lowercase());
        // A locked or unavailable settings channel must not lose a notice.
        let _ = c.set(KNOWN, V::Array(known.into_iter().map(V::String).collect()));
    }
    pub(super) fn history_channel(&self) -> Option<&XfconfChannel> {
        self.channel.as_ref()
    }
    pub(super) fn is_muted(&self, app: &str) -> bool {
        self.muted.iter().any(|entry| matches_mute(app, entry))
    }
    pub fn route(&mut self, n: &mut Notice) -> bool {
        self.register(&n.app);
        let critical = n.hints.urgency == 2 && !self.denied.contains(&n.app);
        n.timeout = self.expiry.resolve(n.timeout, critical);
        if critical {
            return true;
        }
        if n.hints.urgency == 2 {
            n.hints.urgency = 1;
        }
        let muted = self.is_muted(&n.app);
        !muted && (!self.quiet || (self.gauge && n.hints.value.is_some()))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn word_prefix_mute_is_separate_from_permissions() {
        assert!(matches_mute("my app", "My-Application"));
        assert!(!matches_mute("app", "snapper"));
        assert!(!matches_mute("", "Firefox"));
    }
}
