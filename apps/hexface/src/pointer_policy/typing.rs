//! Module: hexface.pointer_policy.typing
//! Purpose: Restore temporary Synaptics suppression after typing, idle or owner death.
//! Created: 2026-12-07
//! Architecture: A separate Rust process observes XI2 raw keys and a parent-lifetime pipe.
//! Existing disabled pads remain disabled; only an acknowledged 0→1 transition is restored,
//! with fresh identity and compare-before-restore. Libinput uses its driver-managed DWT property.
use super::*;
use std::io::Read;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
const MARKER: &str = "_HEXFACE_TYPING_RESTORE";
const SIGNATURE: &[u8] = b"Hexface typing restore 0->1 v1";
const TICK: Duration = Duration::from_millis(20);
const REFRESH: Duration = Duration::from_millis(500);
const EXIT_WAIT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypingPreferences {
    pub enabled: bool,
    pub idle: Duration,
}
impl TypingPreferences {
    pub fn from_values(v: &BTreeMap<String, V>) -> io::Result<Self> {
        let enabled = match v.get("/DisableTouchpadWhileTyping") {
            None => false,
            Some(V::Bool(b)) => *b,
            _ => return Err(invalid("Typing policy requires a boolean")),
        };
        let seconds = match v.get("/DisableTouchpadDuration") {
            None => 2.0,
            Some(V::Double(n)) if n.is_finite() && (0.1..=60.0).contains(n) => *n,
            _ => return Err(invalid("Typing idle duration must be 0.1–60 seconds")),
        };
        Ok(Self {
            enabled,
            idle: Duration::from_secs_f64(seconds),
        })
    }
}

pub struct TypingWorker {
    child: Child,
    lifetime: Option<ChildStdin>,
}
impl TypingWorker {
    pub fn start(display: &str) -> io::Result<Self> {
        let mut child = Command::new(std::env::current_exe()?)
            .args(["--pointer-typing-worker", display])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        Ok(Self {
            lifetime: child.stdin.take(),
            child,
        })
    }

    pub fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}
impl Drop for TypingWorker {
    fn drop(&mut self) {
        self.lifetime.take();
        let deadline = Instant::now() + EXIT_WAIT;
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
            std::thread::sleep(TICK);
        }
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

struct Suppression {
    device: InputDevice,
    before: Property,
    after: Property,
    atom: u32,
    marker: u32,
}
pub struct TypingControl {
    control: PointerControl,
    owned: BTreeMap<u16, Suppression>,
    last_key: Option<Instant>,
}
impl TypingControl {
    pub fn connect(display: &str) -> io::Result<Self> {
        let mut control = PointerControl::connect(display)?;
        control.wire.select_typing()?;
        let devices = DeviceInventory::connect(display)
            .map_err(|e| invalid(&e.to_string()))?
            .refresh()
            .map_err(|e| invalid(&e.to_string()))?
            .devices;
        for device in devices
            .iter()
            .filter(|d| d.enabled && !d.ambiguous_identity && d.role == DeviceRole::Pointer)
        {
            control.locked(|control| {
                control.wire.matches(device)?;
                let marker = control.wire.atom(MARKER)?;
                let expected = Property {
                    kind: wire::STRING,
                    format: wire::BYTE_BITS,
                    data: SIGNATURE.to_vec(),
                };
                if control.wire.property(device.id, marker)?.as_ref() == Some(&expected) {
                    let off = control.wire.atom("Synaptics Off")?;
                    if let Some(current) = control.wire.property(device.id, off)? {
                        if current.kind == wire::INTEGER
                            && current.format == wire::BYTE_BITS
                            && current.data == [1]
                        {
                            control.wire.set(
                                device.id,
                                off,
                                &Property {
                                    data: vec![0],
                                    ..current
                                },
                            )?;
                        }
                    }
                    control.wire.delete(device.id, marker)?;
                }
                Ok(())
            })?;
        }

        Ok(Self {
            control,
            owned: BTreeMap::new(),
            last_key: None,
        })
    }

    pub fn tick(
        &mut self,
        devices: &[InputDevice],
        preferences: TypingPreferences,
    ) -> io::Result<()> {
        if self.control.wire.typing()? {
            self.last_key = Some(Instant::now());
        }
        let active = preferences.enabled
            && self
                .last_key
                .is_some_and(|t| t.elapsed() < preferences.idle);
        let expired: Vec<_> = self
            .owned
            .keys()
            .copied()
            .filter(|id| {
                !active
                    || !devices
                        .iter()
                        .any(|d| d.id == *id && d.enabled && !d.ambiguous_identity)
            })
            .collect();
        for id in expired {
            if devices
                .iter()
                .any(|d| d.id == id && same_device(d, &self.owned[&id].device))
            {
                self.release(id)?;
            } else {
                self.owned.remove(&id);
            }
        }
        if !active {
            return Ok(());
        }
        for device in devices
            .iter()
            .filter(|d| d.enabled && !d.ambiguous_identity && d.role == DeviceRole::Pointer)
        {
            if let Some(old) = self.owned.get(&device.id) {
                if same_device(&old.device, device) {
                    continue;
                }
                self.owned.remove(&device.id);
            }
            let atom = self.control.wire.atom("Synaptics Off")?;
            self.control.locked(|control| {
                control.wire.matches(device)?;
                let Some(before) = control.wire.property(device.id, atom)? else {
                    return Ok(());
                };
                if before.kind != wire::INTEGER
                    || before.format != wire::BYTE_BITS
                    || before.data != [0]
                {
                    return Ok(());
                }
                let after = Property {
                    data: vec![1],
                    ..before.clone()
                };
                let marker = control.wire.create_atom(MARKER)?;
                if control.wire.property(device.id, marker)?.is_some() {
                    return Err(invalid("Touchpad typing marker already exists"));
                }
                control.wire.set(
                    device.id,
                    marker,
                    &Property {
                        kind: wire::STRING,
                        format: wire::BYTE_BITS,
                        data: SIGNATURE.to_vec(),
                    },
                )?;
                control.wire.set(device.id, atom, &after)?;
                self.owned.insert(
                    device.id,
                    Suppression {
                        device: device.clone(),
                        before,
                        after,
                        atom,
                        marker,
                    },
                );
                Ok(())
            })?;
        }
        Ok(())
    }

    fn release(&mut self, id: u16) -> io::Result<()> {
        if let Some(suppression) = self.owned.remove(&id) {
            self.control.locked(|control| {
                // A vanished device is deliberately forgotten; never recreate its property.
                if control.wire.matches(&suppression.device).is_err() {
                    return Ok(());
                }
                if control.wire.property(id, suppression.atom)?.as_ref() == Some(&suppression.after)
                {
                    control
                        .wire
                        .set(id, suppression.atom, &suppression.before)?;
                }
                control.wire.delete(id, suppression.marker)?;
                Ok(())
            })?;
        }
        Ok(())
    }

    pub fn restore(&mut self) -> io::Result<()> {
        let ids: Vec<_> = self.owned.keys().copied().collect();
        let mut error = None;
        for id in ids {
            if let Err(e) = self.release(id) {
                error = Some(e);
                // A vanished device can close the checked wire. Reconnect so cleanup of
                // other surviving pads still runs; their markers remain a recovery fallback.
                if let Ok(wire) = wire::Wire::connect(&self.control.display) {
                    self.control.wire = wire;
                }
            }
        }
        error.map_or(Ok(()), Err)
    }
}
impl Drop for TypingControl {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

pub fn run(display: &str) -> io::Result<()> {
    let alive = Arc::new(AtomicBool::new(true));
    let owner = alive.clone();
    std::thread::Builder::new()
        .name("hexface-typing-lifetime".into())
        .spawn(move || {
            let mut byte = [0];
            while matches!(std::io::stdin().read(&mut byte), Ok(1)) {}
            owner.store(false, Ordering::Relaxed);
        })?;
    let mut lease =
        crate::desktop_bus::DesktopBusConnection::connect_session().map_err(io::Error::other)?;
    if lease
        .request_name("org.hextk.DesktopTypingPolicy", 4)
        .map_err(io::Error::other)?
        != 1
    {
        return Err(invalid("Another native typing policy is active"));
    }
    let mut control = TypingControl::connect(display)?;
    let mut inventory = DeviceInventory::connect(display).map_err(|e| invalid(&e.to_string()))?;
    let mut channel = XfconfChannel::connect_session("pointers").map_err(io::Error::other)?;
    let mut devices = Vec::new();
    let mut preferences = TypingPreferences {
        enabled: false,
        idle: Duration::from_secs(2),
    };
    let mut refreshed = Instant::now() - REFRESH;
    let result = (|| {
        while alive.load(Ordering::Relaxed) {
            if refreshed.elapsed() >= REFRESH {
                channel.refresh().map_err(io::Error::other)?;
                preferences = TypingPreferences::from_values(channel.cached_properties())?;
                devices = inventory
                    .refresh()
                    .map_err(|e| invalid(&e.to_string()))?
                    .devices;
                refreshed = Instant::now();
            }
            control.tick(&devices, preferences)?;
            std::thread::sleep(TICK);
        }
        Ok(())
    })();
    let restored = control.restore();
    result.and(restored)
}
