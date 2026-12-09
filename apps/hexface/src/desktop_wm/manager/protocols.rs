//! Module: hexface.desktop_wm.protocols
//! Purpose: Integrate generation-qualified ping, counter pacing and native hung-client choices.
//! Created: 2026-12-08
//! Architecture: User clients never hold the event loop waiting for a reply. One in-flight resize
//! coalesces newer geometry; loss/deadline disables pacing. Force close always needs explicit input.
use super::protocol_wire::SyncCounters;
use super::*;
use crate::wm_protocols::{PingFlights, ProtocolPreferences, ResizeDecision, ResizeFlight};

const MAX_COUNTERS_PER_TICK: usize = 16;

pub(super) struct ProtocolState {
    pub(super) settings: ProtocolPreferences,
    pub(super) counters: Option<SyncCounters>,
    pub(super) epochs: BTreeMap<u32, u64>,
    pub(super) pings: PingFlights,
    pub(super) resize: BTreeMap<u32, ResizeFlight>,
    flush: BTreeSet<u32>,
    pub(super) dialog: Option<super::hung::HungDialog>,
    start: Instant,
    next_epoch: u64,
    last_token: u32,
    pub(super) dialog_retry: Instant,
}

impl Default for ProtocolState {
    fn default() -> Self {
        Self {
            settings: Default::default(),
            counters: None,
            epochs: BTreeMap::new(),
            pings: Default::default(),
            resize: BTreeMap::new(),
            flush: BTreeSet::new(),
            dialog: None,
            start: Instant::now(),
            next_epoch: 0,
            last_token: 0,
            dialog_retry: Instant::now() - REFRESH_INTERVAL,
        }
    }
}

impl ProtocolState {
    pub(super) fn apply_settings(&mut self, settings: ProtocolPreferences) {
        if self.settings.sync && !settings.sync {
            self.flush.extend(self.resize.keys().copied());
            self.resize.clear();
        }
        self.settings = settings;
    }
    pub(super) fn with_counters(counters: Option<SyncCounters>) -> Self {
        Self {
            counters,
            ..Default::default()
        }
    }
}

impl DesktopWindowManager {
    pub(super) fn protocol_now(&self) -> u64 {
        self.protocols
            .start
            .elapsed()
            .as_millis()
            .min(u128::from(u64::MAX)) as u64
    }
    pub(super) fn register_protocol_client(&mut self, id: u32) -> DesktopWmResult<()> {
        self.protocols.next_epoch = self
            .protocols
            .next_epoch
            .checked_add(1)
            .ok_or("Client epoch exhausted")?;
        self.protocols.epochs.insert(id, self.protocols.next_epoch);
        self.set_words(
            self.clients[&id].window,
            crate::wm_protocols::CLIENT_EPOCH,
            b"CARDINAL",
            &[
                self.check.id(),
                self.protocols.next_epoch as u32,
                (self.protocols.next_epoch >> 32) as u32,
            ],
        )?;
        Ok(())
    }
    pub(super) fn retire_protocol_client(&mut self, id: u32) -> DesktopWmResult<()> {
        self.protocols.epochs.remove(&id);
        self.protocols.pings.remove(id);
        self.protocols.resize.remove(&id);
        if self
            .protocols
            .dialog
            .as_ref()
            .is_some_and(|d| d.client == id)
        {
            self.close_hung_dialog()?;
        }
        Ok(())
    }
    pub(super) fn begin_client_ping(&mut self, id: u32) -> DesktopWmResult<()> {
        let ping = self.atom(b"_NET_WM_PING")?.id();
        let window = self.clients[&id].window;
        if !self
            .words(window, b"WM_PROTOCOLS", b"ATOM")?
            .contains(&ping)
        {
            return Ok(());
        }
        let now = self.protocol_now();
        let stamp = self.server_time()?;
        let token = if stamp == self.protocols.last_token {
            stamp.wrapping_add(1).max(1)
        } else {
            stamp.max(1)
        };
        let saved = self
            .words(self.root, b"_HEXFACE_WM_PING_TOKEN", b"CARDINAL")?
            .first()
            .copied()
            .unwrap_or(0);
        let token = if saved == 0
            || crate::wm_preferences::timestamp_at_least(token, saved.wrapping_add(1))
        {
            token
        } else {
            saved.wrapping_add(1).max(1)
        };
        self.protocols.last_token = token;
        let Some(epoch) = self.protocols.epochs.get(&id).copied() else {
            return Ok(());
        };
        if self
            .protocols
            .pings
            .begin(id, epoch, token, now, self.protocols.settings.ping_timeout)
        {
            self.set_words(self.root, b"_HEXFACE_WM_PING_TOKEN", b"CARDINAL", &[token])?;
            self.send(window, b"WM_PROTOCOLS", [ping, token, id, 0, 0])?;
        }
        Ok(())
    }
    pub(super) fn pong(&mut self, window: u32, words: [u32; 5]) -> DesktopWmResult<bool> {
        let ping = self.atom(b"_NET_WM_PING")?.id();
        if words[0] != ping {
            return Ok(false);
        }
        if window != self.root.id() {
            return Ok(true);
        }
        let id = words[2];
        let Some(epoch) = self.protocols.epochs.get(&id).copied() else {
            return Ok(true);
        };
        if self.protocols.pings.reply(id, epoch, words[1])
            && self
                .protocols
                .dialog
                .as_ref()
                .is_some_and(|d| d.client == id)
        {
            self.close_hung_dialog()?;
        }
        Ok(true)
    }
    pub(super) fn protocol_properties_changed(
        &mut self,
        id: u32,
        atom: u32,
    ) -> DesktopWmResult<()> {
        if atom == self.atom(b"WM_PROTOCOLS")?.id()
            || atom == self.atom(b"_NET_WM_SYNC_REQUEST_COUNTER")?.id()
        {
            let pending = self.protocols.resize.remove(&id);
            if pending.is_some_and(|p| p.queued) {
                self.arrange(id)?;
            }
        }
        if atom == self.atom(b"WM_PROTOCOLS")?.id() {
            let ping = self.atom(b"_NET_WM_PING")?.id();
            if !self
                .words(self.clients[&id].window, b"WM_PROTOCOLS", b"ATOM")?
                .contains(&ping)
            {
                self.protocols.pings.remove(id);
                if self
                    .protocols
                    .dialog
                    .as_ref()
                    .is_some_and(|d| d.client == id)
                {
                    self.close_hung_dialog()?;
                }
            }
        }
        Ok(())
    }
    pub(super) fn resize_permit(
        &mut self,
        id: u32,
        client: &Client,
        size: (u16, u16),
    ) -> DesktopWmResult<bool> {
        let interactive = self.drag.is_some_and(|d| d.client == id && d.edges != 0);
        if !self.protocols.settings.sync || self.protocols.counters.is_none() {
            return Ok(true);
        }
        let Some(epoch) = self.protocols.epochs.get(&id).copied() else {
            return Ok(true);
        };
        if !self.protocols.resize.contains_key(&id) {
            if !interactive {
                return Ok(true);
            }
            let request = self.atom(b"_NET_WM_SYNC_REQUEST")?.id();
            if !self
                .words(client.window, b"WM_PROTOCOLS", b"ATOM")?
                .contains(&request)
            {
                return Ok(true);
            }
            let counters =
                self.words(client.window, b"_NET_WM_SYNC_REQUEST_COUNTER", b"CARDINAL")?;
            if counters.is_empty() || counters.len() > 2 {
                return Ok(true);
            }
            let extended = counters.len() == 2;
            let counter = counters[usize::from(extended)];
            let value = match self.protocols.counters.as_mut().unwrap().query(counter) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("Hexface resize synchronization retired: {e}");
                    self.protocols.counters = None;
                    None
                }
            };
            let Some(current) = value else {
                return Ok(true);
            };
            let serial = self.words(self.root, b"_HEXFACE_WM_SYNC_SERIAL", b"CARDINAL")?;
            let previous = if serial.len() == 2 {
                i64::try_from(u64::from(serial[0]) | u64::from(serial[1]) << 32).unwrap_or(i64::MAX)
            } else {
                0
            };
            let base = current.max(previous);
            let Some(mut flight) = ResizeFlight::new(epoch, counter, extended, base) else {
                return Ok(true);
            };
            let actual = self
                .connection
                .query_window_geometry(client.window)?
                .geometry;
            flight.applied = Some((actual.width, actual.height));
            self.protocols.resize.insert(id, flight);
        }
        let now = self.protocol_now();
        let decision = self.protocols.resize.get_mut(&id).unwrap().resize(
            size,
            now,
            self.protocols.settings.sync_timeout,
            interactive,
        );
        if let ResizeDecision::Request(value) = decision {
            self.set_words(
                self.root,
                b"_HEXFACE_WM_SYNC_SERIAL",
                b"CARDINAL",
                &[value as u32, (value >> 32) as u32],
            )?;
            let request = self.atom(b"_NET_WM_SYNC_REQUEST")?.id();
            let time = self.server_timestamp.max(1);
            let extended = self.protocols.resize[&id].extended;
            self.send(
                client.window,
                b"WM_PROTOCOLS",
                [
                    request,
                    time,
                    value as u32,
                    (value >> 32) as u32,
                    u32::from(extended),
                ],
            )?;
        }
        Ok(decision != ResizeDecision::Wait)
    }
    pub(super) fn cancel_resize_sync(&mut self, id: u32) {
        self.protocols.resize.remove(&id);
    }
    pub(super) fn poll_protocols(&mut self) -> DesktopWmResult<()> {
        let now = self.protocol_now();
        self.protocols.pings.expire(now);
        let pending = self
            .protocols
            .resize
            .iter()
            .filter(|(_, r)| r.deadline.is_some())
            .map(|(id, r)| (*id, r.counter))
            .take(MAX_COUNTERS_PER_TICK)
            .collect::<Vec<_>>();
        let mut ready = std::mem::take(&mut self.protocols.flush)
            .into_iter()
            .collect::<Vec<_>>();
        for (id, counter) in pending {
            let value = match self.protocols.counters.as_mut() {
                Some(c) => match c.query(counter) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("Hexface sync query fallback: {e}");
                        None
                    }
                },
                None => None,
            };
            if self
                .protocols
                .resize
                .get_mut(&id)
                .is_some_and(|r| r.observe(value, now))
            {
                ready.push(id);
            }
        }
        for id in ready {
            if self.clients.contains_key(&id) {
                self.arrange(id)?;
            }
        }
        if let Some(dialog) = &self.protocols.dialog {
            if self.protocols.epochs.get(&dialog.client) != Some(&dialog.epoch)
                || !self.protocols.pings.entries.contains_key(&dialog.client)
            {
                self.close_hung_dialog()?;
            }
        }
        if self.protocols.dialog.is_none()
            && self.drag.is_none()
            && self.cycle.is_none()
            && self.window_menu.is_none()
            && self.picker.is_none()
            && self.protocols.dialog_retry.elapsed() >= REFRESH_INTERVAL
        {
            self.protocols.dialog_retry = Instant::now();
            if let Some(id) = self
                .protocols
                .pings
                .entries
                .iter()
                .find(|(_, p)| p.expired && !p.shown)
                .map(|(id, _)| *id)
            {
                if let Err(error) = self.open_hung_dialog(id) {
                    eprintln!("Hexface hung-client choices unavailable: {error}");
                    if let Some(p) = self.protocols.pings.entries.get_mut(&id) {
                        p.shown = true;
                    }
                }
            }
        }
        let mut words = vec![1, self.protocols.epochs.len() as u32];
        for (id, epoch) in &self.protocols.epochs {
            let p = self.protocols.pings.entries.get(id);
            let r = self.protocols.resize.get(id);
            words.extend([
                *id,
                *epoch as u32,
                p.map_or(0, |p| p.token),
                p.map_or(0, |p| if p.expired { 2 } else { 1 }),
                r.map_or(0, |r| r.counter),
                r.map_or(0, |r| r.target as u32),
                r.map_or(0, |r| (r.target >> 32) as u32),
                r.map_or(0, |r| {
                    if r.disabled {
                        2
                    } else {
                        u32::from(r.deadline.is_some())
                    }
                }),
            ]);
        }
        self.root_words(crate::wm_protocols::PROTOCOL_STATUS, b"CARDINAL", words)?;
        Ok(())
    }
}
