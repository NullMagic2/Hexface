//! Module: hexface.hex_desktop.transfers
//! Purpose: Qualify clipboard/drop requests and report backend admission or uncertainty.
//! Created: 2026-12-10
//! Architecture: Entry/destination receipts and joined workers feed typed D-Bus clients;
//! the file manager retains confirmation, conflicts, progress and actual filesystem I/O.
use super::{
    dnd::Action,
    file_actions::{self, Target, WireCall},
    icon_metadata::Stamp,
};
use crate::desktop_bus::{BusMessageKind as K, BusValue as B, DesktopBusConnection};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};
pub const MAX_FILES: usize = 512;
const TYPE_MASK: u32 = 0o170000;
const DIRECTORY_TYPE: u32 = 0o040000;
const CALL_TIMEOUT: Duration = Duration::from_millis(750);

fn bad(s: impl ToString) -> io::Error {
    io::Error::other(s.to_string())
}

/// Copy/delete acts on an entry, including a broken symlink, without following its target.
pub fn entry_current(t: &Target, writable: bool) -> io::Result<()> {
    let p = t
        .path
        .as_deref()
        .ok_or_else(|| bad("A local directory entry is required"))?;
    if !p.is_absolute() || p.parent().is_none() || super::policy::file_uri(p).map_err(bad)? != t.uri
    {
        return Err(bad("Entry URI/path mismatch"));
    }
    let old = t
        .stamp
        .as_ref()
        .ok_or_else(|| bad("Entry identity missing"))?;
    let now = Stamp::at(p).ok_or_else(|| bad("Selected entry disappeared"))?;
    let same = if old.3 & TYPE_MASK == DIRECTORY_TYPE {
        (old.0, old.1, old.3) == (now.0, now.1, now.3)
    } else {
        *old == now
    };
    if !same || (writable && !p.parent().is_some_and(super::dnd::writable)) {
        return Err(bad("Selected entry changed or parent is not writable"));
    }
    Ok(())
}
pub fn capture(uri: &str) -> io::Result<Target> {
    let p = super::dnd::local_path(uri)?;
    let stamp = Stamp::at(&p).ok_or_else(|| bad("Clipboard entry disappeared"))?;
    Ok(Target {
        id: 0,
        uri: super::policy::file_uri(&p).map_err(bad)?,
        directory: stamp.3 & TYPE_MASK == DIRECTORY_TYPE,
        path: Some(p),
        stamp: Some(stamp),
        target: None,
    })
}
#[derive(Clone, Debug)]
pub struct Plan {
    pub sources: Vec<Target>,
    pub destination: Target,
    pub action: Action,
}
impl Plan {
    pub fn new(sources: Vec<Target>, destination: Target, action: Action) -> io::Result<Self> {
        let p = Self {
            sources,
            destination,
            action,
        };
        p.current()?;
        Ok(p)
    }
    pub fn current(&self) -> io::Result<()> {
        if self.sources.is_empty()
            || self.sources.len() > MAX_FILES
            || !matches!(self.action, Action::Copy | Action::Move | Action::Link)
        {
            return Err(bad("Transfer action/selection bound"));
        }
        self.destination.current()?;
        let dest = self
            .destination
            .path
            .as_deref()
            .ok_or_else(|| bad("Transfer destination missing"))?;
        if !self.destination.directory || !super::dnd::writable(dest) {
            return Err(bad("Transfer destination is not writable"));
        }
        let canonical = std::fs::canonicalize(dest)?;
        let mut seen = std::collections::BTreeSet::new();
        for t in &self.sources {
            entry_current(t, self.action == Action::Move)?;
            let p = t.path.as_ref().unwrap();
            if !seen.insert(t.uri.clone()) {
                return Err(bad("Duplicate transfer source"));
            }
            // A symlink is transferred as an entry. Do not follow it for recursive-tree checks.
            if t.directory && canonical.starts_with(std::fs::canonicalize(p)?) {
                return Err(bad("Transfer into the source tree"));
            }
            if self.action == Action::Move
                && p.parent()
                    .and_then(|p| std::fs::canonicalize(p).ok())
                    .as_ref()
                    == Some(&canonical)
            {
                return Err(bad("Move source is already in this directory"));
            }
        }
        Ok(())
    }
    pub fn wire(&self, display: &str, time: u32) -> io::Result<WireCall> {
        self.current()?;
        if display.len() > 1024 || display.contains('\0') {
            return Err(bad("Transfer display bound"));
        }
        let dest = self.destination.path.as_ref().unwrap();
        let array = |s: Vec<String>| B::Array {
            element_signature: "s".into(),
            values: s.into_iter().map(B::String).collect(),
        };
        let target = if self.action == Action::Copy {
            array(
                self.sources
                    .iter()
                    .map(|t| {
                        super::policy::file_uri(
                            &dest.join(t.path.as_ref().unwrap().file_name().unwrap()),
                        )
                        .map_err(bad)
                    })
                    .collect::<io::Result<_>>()?,
            )
        } else {
            B::String(self.destination.uri.clone())
        };
        Ok(WireCall {
            service: file_actions::SERVICE,
            path: file_actions::PATH,
            interface: file_actions::SERVICE,
            member: match self.action {
                Action::Copy => "CopyTo",
                Action::Move => "MoveInto",
                _ => "LinkInto",
            },
            body: vec![
                B::String(String::new()),
                array(self.sources.iter().map(|t| t.uri.clone()).collect()),
                target,
                B::String(display.into()),
                B::String(format!("_TIME{time}")),
            ],
            boolean_reply: false,
        })
    }
}
#[derive(Clone, Debug)]
pub struct Report {
    pub state: &'static str,
    pub error: Option<String>,
}
impl Report {
    pub fn admitted(&self) -> bool {
        self.state == "admitted"
    }
    pub fn failed(error: impl ToString) -> Self {
        Self {
            state: "rejected",
            error: Some(error.to_string()),
        }
    }
}
/// A void method return means admission. It never proves all files finished copying/moving.
pub fn dispatch(
    bus: &mut DesktopBusConnection,
    expected: Option<&str>,
    wire: &WireCall,
    guard: impl Fn() -> io::Result<()>,
) -> Report {
    let mut issued = false;
    let result = (|| -> io::Result<()> {
        guard()?;
        let active = file_actions::acquire(bus, wire.service)?
            .ok_or_else(|| bad("Transfer service unavailable"))?;
        if expected.is_some_and(|e| e != active) {
            return Err(bad("Transfer service owner changed"));
        }
        guard()?;
        if file_actions::owner_for(bus, wire.service)?.as_deref() != Some(&active) {
            return Err(bad("Transfer service owner retired before dispatch"));
        }
        issued = true;
        let m = bus
            .call_timeout(
                &active,
                wire.path,
                wire.interface,
                wire.member,
                wire.body.clone(),
                CALL_TIMEOUT,
            )
            .map_err(|e| bad(format!("Transfer outcome uncertain; no retry: {e}")))?;
        if m.kind == K::Error {
            issued = false;
            return Err(bad(format!("Transfer rejected: {:?}", m.error_name)));
        }
        if m.kind != K::MethodReturn || !m.body.is_empty() {
            return Err(bad("Malformed transfer reply; outcome uncertain, no retry"));
        }
        if file_actions::owner_for(bus, wire.service)?.as_deref() != Some(&active) {
            return Err(bad(
                "Transfer owner retired after admission; outcome uncertain",
            ));
        }
        // A backend may already have changed sources; do not recheck their filesystem preimage
        // after the return. Its pinned service owner was checked above.
        Ok(())
    })();
    match result {
        Ok(()) => Report {
            state: "admitted",
            error: None,
        },
        Err(e) => Report {
            state: if issued { "uncertain" } else { "rejected" },
            error: Some(e.to_string()),
        },
    }
}

/// Resolve a folder target before requesting the clipboard; later publication uses this receipt.
pub fn destination(directory: PathBuf) -> io::Result<Target> {
    Target::directory(directory)
}
pub fn deletable(item: &super::icon_metadata::Item) -> bool {
    matches!(item.kind, super::icon_policy::Kind::File { .. })
        && item.available
        && item
            .path
            .as_deref()
            .is_some_and(|p| p != Path::new("/") && p.parent().is_some_and(super::dnd::writable))
        && item.stamp.is_some()
}

/// One bounded joined paste operation; clipboard retrieval remains on the UI runtime.
#[derive(Default)]
pub struct Worker {
    thread: Option<std::thread::JoinHandle<Report>>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl Worker {
    pub fn submit(
        &mut self,
        job: impl FnOnce(&dyn Fn() -> bool) -> Report + Send + 'static,
    ) -> io::Result<()> {
        if self.thread.is_some() {
            return Err(bad("A paste is already pending"));
        }
        self.cancel = Default::default();
        let cancel = self.cancel.clone();
        self.thread = Some(
            std::thread::Builder::new()
                .name("hex-desktop-paste".into())
                .spawn(move || job(&|| !cancel.load(std::sync::atomic::Ordering::SeqCst)))?,
        );
        Ok(())
    }
    pub fn busy(&self) -> bool {
        self.thread.is_some()
    }
    pub fn cancel(&self) {
        self.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn poll(&mut self) -> Option<Report> {
        if self.thread.as_ref().is_some_and(|t| t.is_finished()) {
            Some(
                self.thread
                    .take()
                    .unwrap()
                    .join()
                    .unwrap_or_else(|_| Report {
                        state: "uncertain",
                        error: Some("Paste worker failed; no retry".into()),
                    }),
            )
        } else {
            None
        }
    }
    pub fn shutdown(&mut self) {
        self.cancel();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}
