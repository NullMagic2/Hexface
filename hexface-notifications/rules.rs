//! Module: hexface.notifications.rules
//! Purpose: Tell what each application may show, keep and interrupt with.
//! Created: 2026-12-22
//! Architecture: The xfce4-notifyd channel stores the application lists, which the service and
//! the settings window also use. A snapshot of them holds Do Not Disturb and the silenced
//! products as a HexTk notification policy. Nothing here uses the bus or a widget.
use crate::session_host::notification_settings::prefs::{DENIED, EXCLUDED, MUTED};
use hex_toolkit::desktop_notifications::{NotificationPolicy, NotificationPolicyConfig, ProductId};
use std::{
    collections::BTreeSet,
    hash::{DefaultHasher, Hash, Hasher},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::session_host) enum Treatment {
    Show,
    /// In the list, without a sound.
    Silence,
    /// Not in the list.
    Ignore,
}

/// The product of a sender. Any text may name a sender, so a name that is not a valid product
/// key is represented by its hash.
pub(in crate::session_host) fn product(sender: &str) -> Option<ProductId> {
    ProductId::new(sender).ok().or_else(|| {
        let mut hash = DefaultHasher::new();
        sender.hash(&mut hash);
        ProductId::new(&format!("sender-{:016x}", hash.finish())).ok()
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::session_host) struct Rules {
    policy: NotificationPolicyConfig,
    silenced: BTreeSet<String>,
    unsaved: BTreeSet<String>,
    denied: BTreeSet<String>,
}

impl Rules {
    pub fn new(quiet: bool, [silenced, unsaved, denied]: [Vec<String>; 3]) -> Self {
        let policy = NotificationPolicy::new();
        policy.set_muted(quiet);
        for product in silenced.iter().filter_map(|sender| product(sender)) {
            policy.set_product_muted(&product, true);
        }
        Self {
            policy: policy.config(),
            silenced: silenced.into_iter().collect(),
            unsaved: unsaved.into_iter().collect(),
            denied: denied.into_iter().collect(),
        }
    }

    /// Do Not Disturb.
    pub fn quiet(&self) -> bool {
        self.policy.muted
    }

    pub fn treatment(&self, sender: &str) -> Treatment {
        let muted = &self.policy.muted_products;
        if !product(sender).is_some_and(|product| muted.contains(&product)) {
            Treatment::Show
        } else if self.unsaved.contains(sender) {
            Treatment::Ignore
        } else {
            Treatment::Silence
        }
    }

    /// Whether urgent notifications of this sender are shown and heard in spite of the other rules.
    pub fn urgent(&self, sender: &str) -> bool {
        !self.denied.contains(sender)
    }

    /// The silenced and ignored senders.
    pub fn restricted(&self) -> impl Iterator<Item = &str> {
        self.silenced.iter().map(String::as_str)
    }
}

/// The lists that a sender has to be in, or not, for this treatment.
pub(in crate::session_host) fn lists(
    treatment: Treatment,
    urgent: bool,
) -> [(&'static str, bool); 3] {
    [
        (MUTED, treatment != Treatment::Show),
        (EXCLUDED, treatment == Treatment::Ignore),
        (DENIED, treatment != Treatment::Show && !urgent),
    ]
}
