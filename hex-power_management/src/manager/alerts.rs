//! One warning per discharge episode. Pending critical actions are cancellable
//! until the session manager accepts them.
use super::*;
use hexface_core::services::power::Operation as Op;

#[derive(Clone)]
struct Notice {
    owner: String,
    id: u32,
}
impl Notice {
    fn close(&self, bus: &mut Bus) {
        if check(bus, NOTIFY.service, &self.owner).is_ok() {
            let _ = call(
                bus,
                &self.owner,
                NOTIFY.path,
                NOTIFY.interface,
                "CloseNotification",
                vec![B::U32(self.id)],
            );
        }
    }
    fn show(
        bus: &mut Bus,
        critical: bool,
        body: &str,
        icon: &str,
        previous: Option<&Self>,
    ) -> io::Result<Self> {
        let owner = require(bus, NOTIFY.service)?;
        let replaces = previous.filter(|n| n.owner == owner).map_or(0, |n| n.id);
        let summary = if critical {
            "Battery critically low"
        } else {
            "Low battery"
        };
        let actions = if critical {
            vec![
                text("suspend"),
                text(translated("Suspend")),
                text("hibernate"),
                text(translated("Hibernate")),
                text("shutdown"),
                text(translated("Shutdown")),
            ]
        } else {
            vec![]
        };
        let body = body
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let args = vec![
            text("Hexface Power Manager"),
            B::U32(replaces),
            text(icon),
            text(translated(summary)),
            text(&body),
            list("s", actions),
            fields([
                ("urgency", B::Byte(if critical { 2 } else { 1 })),
                ("category", text("device.battery")),
            ]),
            B::I32(if critical { 0 } else { -1 }),
        ];
        let reply = call(bus, &owner, NOTIFY.path, NOTIFY.interface, "Notify", args)?;
        let [B::U32(id)] = reply.as_slice() else {
            return Err(invalid("notification ID"));
        };
        check(bus, NOTIFY.service, &owner)?;
        Ok(Self { owner, id: *id })
    }
}
#[derive(Default)]
pub struct Alerts {
    system: Option<Notice>,
    peripherals: BTreeMap<String, Option<Notice>>,
    episode: Option<Level>,
    pending: Option<(Instant, Op)>,
    executed: bool,
}
impl Alerts {
    pub fn reset(&mut self, bus: &mut Bus) {
        if let Some(n) = self.system.take() {
            n.close(bus)
        }
        for n in std::mem::take(&mut self.peripherals)
            .into_values()
            .flatten()
        {
            n.close(bus)
        }
        *self = Self::default()
    }
    pub fn cancel_pending(&mut self) {
        self.pending = None;
    }
    pub fn notify_replaced(&mut self) {
        self.system = None;
        self.peripherals.clear();
        self.episode = None;
    }
    pub fn update(&mut self, bus: &mut Bus, inv: &Inventory, policy: &Policy, enabled: bool) {
        let level = inv.level(policy.threshold);
        if level != Level::Critical {
            self.pending = None;
            if self.episode == Some(Level::Critical) {
                self.executed = false
            }
        }
        if self.episode != Some(level) {
            let old = self.system.take();
            let warn = level == Level::Critical
                || (level == Level::Low && policy.notify && self.episode != Some(Level::Critical));
            if warn {
                if let Some(d) = inv
                    .devices
                    .values()
                    .filter(|d| d.system())
                    .max_by_key(|d| d.percent)
                {
                    self.system = Notice::show(
                        bus,
                        level == Level::Critical,
                        &d.description(),
                        &d.icon,
                        old.as_ref(),
                    )
                    .map_err(|e| eprintln!("Battery alert: {e}"))
                    .ok();
                }
            }
            if self.system.is_none() {
                if let Some(n) = old {
                    n.close(bus)
                }
            }
            self.episode = Some(level);
        }
        if level == Level::Critical && !self.executed {
            if enabled {
                if self.pending.map(|(_, op)| op) != policy.action {
                    self.pending = policy
                        .action
                        .map(|op| (Instant::now() + Duration::from_secs(2), op));
                }
            } else {
                self.pending = None
            }
        }
        let mut next = BTreeMap::new();
        for d in inv
            .devices
            .values()
            .filter(|d| d.present && !d.system() && d.kind > 1 && !matches!(d.state, 1 | 4 | 5))
        {
            if hardware::level(d.percent, policy.threshold) == Level::Normal {
                continue;
            }
            let existing = self.peripherals.remove(&d.path);
            let notice = existing.unwrap_or_else(|| {
                if policy.notify {
                    Notice::show(bus, false, &d.description(), &d.icon, None).ok()
                } else {
                    None
                }
            });
            next.insert(d.path.clone(), notice);
        }
        for n in std::mem::replace(&mut self.peripherals, next)
            .into_values()
            .flatten()
        {
            n.close(bus)
        }
    }
    pub fn due(&mut self) -> Option<Op> {
        if let Some((deadline, op)) = self.pending {
            if deadline <= Instant::now() {
                self.pending = None;
                self.executed = true;
                return Some(op);
            }
        }
        None
    }
    pub fn action(&mut self, msg: &BusMessage) -> Option<Op> {
        let n = self.system.as_ref()?;
        if self.episode != Some(Level::Critical)
            || msg.sender.as_deref() != Some(&n.owner)
            || msg.path.as_deref() != Some(NOTIFY.path)
            || msg.interface.as_deref() != Some(NOTIFY.interface)
        {
            return None;
        }
        if msg.member.as_deref() == Some("NotificationClosed") {
            if matches!(msg.body.as_slice(), [B::U32(id), B::U32(_)] if *id == n.id) {
                self.system = None;
            }
            return None;
        }
        let [B::U32(id), B::String(action)] = msg.body.as_slice() else {
            return None;
        };
        if *id != n.id || msg.member.as_deref() != Some("ActionInvoked") {
            return None;
        }
        let op = match action.as_str() {
            "suspend" => Op::Suspend,
            "hibernate" => Op::Hibernate,
            "shutdown" => Op::Shutdown,
            _ => return None,
        };
        self.pending = None;
        self.executed = true;
        self.system = None;
        Some(op)
    }
    pub fn failed(&mut self, bus: &mut Bus) {
        self.system = Notice::show(
            bus,
            true,
            "The power action was unavailable. Connect AC power or choose another action.",
            "battery-caution-symbolic",
            self.system.as_ref(),
        )
        .ok();
    }
}
