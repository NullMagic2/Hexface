//! One ordered stream of log requests per viewer. Service signals invalidate
//! in-flight reads. A command captured for a dead provider is never replayed.
use super::*;
use hex_toolkit::desktop_bus::{BusMessageKind, BusValue as B};
use shell::indicator::client::Log;
use std::{
    sync::mpsc::{self, Receiver, SyncSender},
    time::Instant,
};
pub(super) const PAGE: usize = 24;
pub(super) enum Job {
    Save(Values, Vec<(&'static str, Option<V>)>, bool),
    Edit(String, &'static str, Vec<String>),
    Fetch(u64, Page, String, usize),
}
pub(super) enum Event {
    Settings(Option<Values>),
    Status(String),
    Saved,
    Changed(Option<String>),
    Rows(u64, String, Vec<Row>, bool),
    Counts(u64, BTreeMap<String, u32>),
    Failed(u64),
}
pub(super) struct Worker {
    pub tx: SyncSender<Job>,
    pub rx: Receiver<Event>,
}
impl Worker {
    pub fn start() -> Result<Self> {
        let (tx, jobs) = mpsc::sync_channel(8);
        let (events, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("notification-viewer".into())
            .spawn(move || run(jobs, events))?;
        Ok(Self { tx, rx })
    }
}
fn preview(l: &mut Log) -> Result<()> {
    let owner = l
        .owner
        .clone()
        .ok_or("Start the notification service to preview an alert.")?;
    if l.bus.get_name_owner("org.freedesktop.Notifications")? != owner {
        return Err("A different service owns notifications.".into());
    }
    let m = l.bus.call_timeout(
        &owner,
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "Notify",
        vec![
            B::String("Hexface".into()),
            B::U32(0),
            B::String("dialog-information".into()),
            B::String("Notification preview".into()),
            B::String("This is how new alerts will appear.".into()),
            B::Array {
                element_signature: "s".into(),
                values: ["default", "Open", "dismiss", "Dismiss"]
                    .into_iter()
                    .map(|s| B::String(s.into()))
                    .collect(),
            },
            B::Array {
                element_signature: "{sv}".into(),
                values: vec![B::DictEntry(
                    Box::new(B::String("transient".into())),
                    Box::new(B::Variant(Box::new(B::Bool(true)))),
                )],
            },
            B::I32(-1),
        ],
        Duration::from_secs(2),
    )?;
    if m.kind != BusMessageKind::MethodReturn
        || m.sender.as_deref() != Some(&owner)
        || !matches!(m.body.as_slice(), [B::U32(_)])
    {
        return Err("The service rejected the preview.".into());
    }
    Ok(())
}
fn fetch(l: &mut Log, token: u64, page: Page, cursor: String, loaded: usize) -> Result<Event> {
    let owner = l.owner.clone().ok_or("History unavailable")?;
    if page == Page::Apps {
        let result = l.call(&owner, "GetAppIdCounts", vec![])?;
        if l.dirty {
            return Err("History changed".into());
        }
        let [B::Array { values, .. }] = result.as_slice() else {
            return Err("Malformed log reply".into());
        };
        let mut counts = BTreeMap::new();
        for entry in values {
            if let B::DictEntry(k, v) = entry
                && let (B::String(id), B::U32(n)) = (k.as_ref(), v.as_ref())
            {
                counts.insert(id.clone(), *n);
            }
        }
        return Ok(Event::Counts(token, counts));
    }
    // A refresh reconciles every loaded page before publishing one snapshot.
    // Fetching the next page only appends entries after the exact last ID.
    let mut anchor = cursor.clone();
    let goal = if cursor.is_empty() {
        loaded.max(PAGE)
    } else {
        PAGE
    };
    let mut rows = Vec::new();
    loop {
        let result = l.call(
            &owner,
            "List",
            vec![
                B::String(anchor.clone()),
                B::U32((PAGE + 1) as u32),
                B::Bool(false),
            ],
        )?;
        if l.dirty {
            return Err("History changed".into());
        }
        let [B::Array { values, .. }] = result.as_slice() else {
            return Err("Malformed log reply".into());
        };
        for v in values.iter().take(PAGE) {
            rows.push(Row::parse(v).ok_or("Invalid history entry")?);
        }
        if values.len() <= PAGE || rows.len() >= goal {
            return Ok(Event::Rows(token, cursor, rows, values.len() > PAGE));
        }
        let last = &rows.last().ok_or("Missing notification cursor")?.id;
        if *last == anchor {
            return Err("Repeated notification cursor".into());
        }
        anchor.clone_from(last);
    }
}
fn settings(c: &mut Option<Channel>, force: bool) -> Result<Option<Values>> {
    if c.is_none() {
        let mut channel = Channel::connect_session("xfce4-notifyd")?;
        channel.refresh()?;
        prefs::migrate(&mut channel);
        *c = Some(channel);
    }
    let channel = c.as_mut().ok_or("No settings channel")?;
    let mut changed = force;
    for _ in 0..32 {
        if channel.poll(Duration::ZERO)?.is_none() {
            break;
        }
        changed = true;
    }
    if changed {
        channel.refresh()?;
        Ok(Some(channel.cached_properties().clone()))
    } else {
        Ok(None)
    }
}
fn run(jobs: Receiver<Job>, events: mpsc::Sender<Event>) {
    let mut log: Option<Log> = None;
    let mut channel = None;
    let mut retry = Instant::now();
    let mut sync = retry;
    let mut connected = false;
    loop {
        let job = match jobs.recv_timeout(Duration::from_millis(150)) {
            Ok(job) => Some(job),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(_) => break,
        };
        if log.as_mut().is_some_and(|l| l.poll().is_err()) {
            log = None;
            let _ = events.send(Event::Changed(None));
        }
        if log.is_none() && Instant::now() >= retry {
            log = Log::connect().ok();
            retry = Instant::now() + Duration::from_secs(3);
        }
        let notify = |s: String| {
            let _ = events.send(Event::Status(s));
        };
        if let Some(job) = job {
            match job {
                Job::Save(before, changes, show) => {
                    let result = prefs::write(&before, changes);
                    if show && result.is_ok() {
                        notify(
                            match log
                                .as_mut()
                                .ok_or_else(|| {
                                    Box::<dyn std::error::Error>::from("Preview unavailable")
                                })
                                .and_then(preview)
                            {
                                Ok(()) => {
                                    "Preview sent. Quiet mode and application rules still apply."
                                        .into()
                                }
                                Err(e) => format!("Preview unavailable. {e}"),
                            },
                        );
                    } else {
                        notify(match result {
                            Ok(()) => "Preferences saved.".into(),
                            Err(e) => e.to_string(),
                        });
                    }
                    let _ = events.send(Event::Saved);
                    sync = Instant::now();
                }
                Job::Fetch(t, page, cursor, loaded) => {
                    let reply = log
                        .as_mut()
                        .and_then(|l| fetch(l, t, page, cursor, loaded).ok())
                        .unwrap_or(Event::Failed(t));
                    let _ = events.send(reply);
                }
                Job::Edit(owner, method, ids) => {
                    let args = if ids.is_empty() {
                        vec![]
                    } else {
                        vec![B::Array {
                            element_signature: "s".into(),
                            values: ids.into_iter().map(B::String).collect(),
                        }]
                    };
                    if let Some(l) = log.as_mut()
                        && l.call(&owner, method, args).is_ok()
                    {
                        l.dirty = true;
                        notify("History updated.".into());
                    } else {
                        if let Some(l) = log.as_mut() {
                            l.dirty = true;
                        }
                        notify("Could not edit history. Check the notification service.".into())
                    }
                }
            }
        }
        if let Some(l) = log.as_mut()
            && l.dirty
        {
            l.dirty = false;
            if events.send(Event::Changed(l.owner.clone())).is_err() {
                break;
            }
        }
        let force = Instant::now() >= sync;
        if channel.is_some() || force {
            if force {
                sync = Instant::now() + Duration::from_secs(3)
            }
            match settings(&mut channel, force) {
                Ok(Some(map)) => {
                    connected = true;
                    let _ = events.send(Event::Settings(Some(map)));
                }
                Ok(None) => (),
                Err(_) => {
                    channel = None;
                    if connected {
                        let _ = events.send(Event::Settings(None));
                    }
                    connected = false;
                }
            }
        }
    }
}
