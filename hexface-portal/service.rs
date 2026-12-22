//! Module: hexface.portal.service
//! Purpose: Answer xdg-desktop-portal's screenshot and screen sharing requests.
//! Created: 2026-12-22
//! Architecture: One loop owns the bus, the sessions and at most a few open questions. Each
//! question is a child process whose exit answers the held request. Sessions own their streams,
//! so removing a session ends its sharing. The service leaves when its display is gone.
use super::{
    Result,
    values::{self, Response, Shared},
};
use crate::{
    capture::{Screen, stream::Stream},
    snappy::image_export::{self, Format},
};
use hex_toolkit::desktop_bus::{
    BUS_NO_REPLY_EXPECTED, BusMessage, BusMessageKind as Kind, BusValue as V, DesktopBusConnection,
};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const NAME: &str = "org.freedesktop.impl.portal.desktop.hexface";
const PATH: &str = "/org/freedesktop/portal/desktop";
const FRONTEND: &str = "org.freedesktop.portal.Desktop";
const SCREENSHOT: &str = "org.freedesktop.impl.portal.Screenshot";
const SCREENCAST: &str = "org.freedesktop.impl.portal.ScreenCast";
const REQUEST: &str = "org.freedesktop.impl.portal.Request";
const SESSION: &str = "org.freedesktop.impl.portal.Session";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const DO_NOT_QUEUE: u32 = 4;
const PRIMARY_OWNER: u32 = 1;

/// With version 2 the frontend asks before an application takes a picture by itself.
const SCREENSHOT_VERSION: u32 = 2;
const SCREENCAST_VERSION: u32 = 4;
const SESSION_VERSION: u32 = 1;
const CURSOR_HIDDEN: u32 = 1;
const CURSOR_EMBEDDED: u32 = 2;
/// Tokens last as long as the application asked for, up to until revoked.
const PERSIST_NEVER: u32 = 0;
const PERSIST_LONGEST: u32 = 2;

/// Most sessions and questions held at once, far above any real use.
const LIMIT: usize = 32;
const BUSY: Duration = Duration::from_millis(100);
const QUIET: Duration = Duration::from_secs(30);
/// Used when a monitor does not say how fast it is.
const USUAL_RATE: u32 = 60;
/// Applications read their picture at once; older ones are removed before the next.
const KEEP_PICTURES: Duration = Duration::from_secs(24 * 60 * 60);

struct Session {
    path: String,
    multiple: bool,
    pointer: bool,
    persist: u32,
    restore: Vec<String>,
    streams: Vec<Stream>,
}

enum Purpose {
    Share { session: String },
    Picture { file: PathBuf },
}

/// A request whose answer waits for the user.
struct Question {
    request: BusMessage,
    handle: String,
    child: Child,
    purpose: Purpose,
}

impl Drop for Question {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Service {
    bus: DesktopBusConnection,
    sessions: Vec<Session>,
    questions: Vec<Question>,
}

/// What a method call leads to: an answer now, or later when a question is settled.
enum Outcome {
    Reply(Vec<V>),
    Later,
    Refused(&'static str),
}

pub(super) fn run() -> Result<()> {
    let mut bus = DesktopBusConnection::connect_session()?;
    Screen::connect()?;
    if bus.request_name(NAME, DO_NOT_QUEUE)? != PRIMARY_OWNER {
        return Err("Another Hexface portal is already running".into());
    }
    bus.add_match(&format!(
        "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{FRONTEND}'"
    ))?;
    let mut service = Service {
        bus,
        sessions: Vec::new(),
        questions: Vec::new(),
    };
    loop {
        let idle = service.sessions.is_empty() && service.questions.is_empty();
        match service.bus.receive(if idle { QUIET } else { BUSY })? {
            Some(message) => service.handle(message)?,
            // A later login has another display and starts a new service for it.
            None if idle && Screen::connect().is_err() => return Ok(()),
            None => {}
        }
        service.settle()?;
        service.end_failed_streams()?;
    }
}

impl Service {
    fn handle(&mut self, message: BusMessage) -> Result<()> {
        if message.kind == Kind::Signal {
            if message.member.as_deref() == Some("NameOwnerChanged") {
                // Whoever asked is gone, and with it the applications' way to stop.
                self.questions.clear();
                self.sessions.clear();
            }
            return Ok(());
        }
        if message.kind != Kind::MethodCall {
            return Ok(());
        }
        let outcome = self.call(&message);
        if message.flags & BUS_NO_REPLY_EXPECTED != 0 {
            return Ok(());
        }
        match outcome {
            Outcome::Reply(body) => drop(self.bus.reply(&message, body)?),
            Outcome::Later => {}
            Outcome::Refused(kind) => {
                let text = V::String(format!("Invalid portal request ({kind})"));
                let name = format!("org.freedesktop.DBus.Error.{kind}");
                self.bus.reply_error(&message, &name, vec![text])?;
            }
        }
        Ok(())
    }

    fn call(&mut self, message: &BusMessage) -> Outcome {
        let interface = message.interface.as_deref().unwrap_or_default();
        let member = message.member.as_deref().unwrap_or_default();
        let path = message.path.as_deref().unwrap_or_default();
        match (interface, member, message.body.as_slice()) {
            ("org.freedesktop.DBus.Peer", "Ping", []) => Outcome::Reply(Vec::new()),
            (PROPERTIES, "Get", [V::String(interface), V::String(name)]) => {
                let found = properties(interface).into_iter().find(|(n, _)| n == name);
                found.map_or(Outcome::Refused("UnknownProperty"), |(_, value)| {
                    Outcome::Reply(vec![V::Variant(Box::new(value))])
                })
            }
            (PROPERTIES, "GetAll", [V::String(interface)]) => {
                Outcome::Reply(vec![values::dictionary(properties(interface))])
            }
            (REQUEST, "Close", []) => {
                self.questions.retain(|question| question.handle != path);
                Outcome::Reply(Vec::new())
            }
            (SESSION, "Close", []) => {
                self.close(path);
                Outcome::Reply(Vec::new())
            }
            _ if path != PATH => Outcome::Refused("UnknownObject"),
            (
                SCREENSHOT,
                "Screenshot",
                [V::ObjectPath(handle), V::String(_), V::String(_), options],
            ) => self.screenshot(message, handle, options),
            // Hexface has no colour picker, which the portal reports as a failed request.
            (SCREENSHOT, "PickColor", _) => ended(Response::Failed),
            (
                SCREENCAST,
                "CreateSession",
                [V::ObjectPath(_), V::ObjectPath(session), V::String(_), _],
            ) => self.create(session),
            (
                SCREENCAST,
                "SelectSources",
                [
                    V::ObjectPath(_),
                    V::ObjectPath(session),
                    V::String(_),
                    options,
                ],
            ) => self.select(session, options),
            (
                SCREENCAST,
                "Start",
                [
                    V::ObjectPath(handle),
                    V::ObjectPath(session),
                    V::String(app),
                    V::String(_),
                    _,
                ],
            ) => self.start(message, handle, session, app),
            (SCREENSHOT | SCREENCAST, _, _) => Outcome::Refused("InvalidArgs"),
            _ => Outcome::Refused("UnknownMethod"),
        }
    }

    fn close(&mut self, path: &str) {
        self.sessions.retain(|session| session.path != path);
        self.questions.retain(
            |question| !matches!(&question.purpose, Purpose::Share { session } if session == path),
        );
    }

    fn create(&mut self, path: &str) -> Outcome {
        if self.sessions.len() >= LIMIT || self.sessions.iter().any(|s| s.path == path) {
            return ended(Response::Failed);
        }
        self.sessions.push(Session {
            path: path.into(),
            multiple: false,
            pointer: false,
            persist: PERSIST_NEVER,
            restore: Vec::new(),
            streams: Vec::new(),
        });
        let id = path.rsplit('/').next().unwrap_or(path).to_owned();
        Outcome::Reply(values::answer(
            Response::Success,
            vec![("session_id", V::String(id))],
        ))
    }

    fn select(&mut self, path: &str, options: &V) -> Outcome {
        let Some(session) = self.sessions.iter_mut().find(|s| s.path == path) else {
            return ended(Response::Failed);
        };
        if values::number(options, "types").is_some_and(|types| types & values::MONITOR == 0) {
            return ended(Response::Failed);
        }
        session.multiple = values::flag(options, "multiple");
        session.pointer = values::number(options, "cursor_mode") == Some(CURSOR_EMBEDDED);
        session.persist = values::number(options, "persist_mode")
            .unwrap_or(PERSIST_NEVER)
            .min(PERSIST_LONGEST);
        session.restore = values::restored(options);
        ended(Response::Success)
    }

    fn start(&mut self, message: &BusMessage, handle: &str, path: &str, app: &str) -> Outcome {
        let Some(session) = self.sessions.iter().find(|s| s.path == path) else {
            return ended(Response::Failed);
        };
        if !session.streams.is_empty() || self.questions.len() >= LIMIT {
            return ended(Response::Failed);
        }
        if !session.restore.is_empty() {
            let names = session.restore.clone();
            // A monitor that is gone makes the token useless, so the user is asked again.
            if let Ok(body) = self.share(path, &names, true) {
                return Outcome::Reply(body);
            }
        }
        let session = self.sessions.iter().find(|s| s.path == path);
        let mut arguments = vec![super::CHOOSE.to_owned(), "--app".into(), app.to_owned()];
        if let Some(session) = session {
            arguments.extend(session.multiple.then(|| "--multiple".into()));
            arguments.extend((session.persist != PERSIST_NEVER).then(|| "--remember".into()));
        }
        let purpose = Purpose::Share {
            session: path.into(),
        };
        self.ask(message, handle, &arguments, purpose)
    }

    /// Opens the question in a process of its own; settle answers the request later.
    fn ask(
        &mut self,
        message: &BusMessage,
        handle: &str,
        arguments: &[String],
        purpose: Purpose,
    ) -> Outcome {
        let child = std::env::current_exe().and_then(|program| {
            Command::new(program)
                .args(arguments)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
        });
        match child {
            Ok(child) => {
                self.questions.push(Question {
                    request: message.clone(),
                    handle: handle.into(),
                    child,
                    purpose,
                });
                Outcome::Later
            }
            Err(error) => {
                eprintln!("hexface-portal: cannot ask the user: {error}");
                ended(Response::Failed)
            }
        }
    }

    /// Answers the requests whose question the user has settled.
    fn settle(&mut self) -> Result<()> {
        let mut index = 0;
        while index < self.questions.len() {
            let Some(status) = self.questions[index].child.try_wait()? else {
                index += 1;
                continue;
            };
            let mut question = self.questions.remove(index);
            let mut chosen = String::new();
            if let Some(mut output) = question.child.stdout.take() {
                let _ = output.read_to_string(&mut chosen);
            }
            let failed = values::answer(Response::Failed, Vec::new());
            let body = match &question.purpose {
                _ if !status.success() => failed,
                Purpose::Share { .. } if chosen.is_empty() => {
                    values::answer(Response::Cancelled, Vec::new())
                }
                Purpose::Share { session } => {
                    let (names, remember) = super::chooser::choice(&chosen);
                    self.share(session, &names, remember).unwrap_or_else(|e| {
                        eprintln!("hexface-portal: cannot share the screen: {e}");
                        failed
                    })
                }
                Purpose::Picture { file } if file.is_file() => picture_answer(file),
                Purpose::Picture { .. } => values::answer(Response::Cancelled, Vec::new()),
            };
            self.bus.reply(&question.request, body)?;
        }
        Ok(())
    }

    /// Starts one stream for each named monitor, or none at all.
    fn share(
        &mut self,
        path: &str,
        names: &[String],
        remember: bool,
    ) -> std::result::Result<Vec<V>, String> {
        let session = self
            .sessions
            .iter_mut()
            .find(|s| s.path == path)
            .ok_or("The application left")?;
        let outputs = Screen::connect()?.outputs()?;
        let mut streams = Vec::new();
        let mut shared = Vec::new();
        for name in names {
            let output = outputs
                .iter()
                .find(|output| &output.name == name)
                .ok_or_else(|| format!("Monitor {name} is gone"))?;
            let rate = match output.refresh {
                0 => USUAL_RATE,
                rate => rate,
            };
            let stream = Stream::open(name, session.pointer, rate)?;
            shared.push(Shared {
                node: stream.node,
                name: name.clone(),
                position: [output.logical.x, output.logical.y],
                size: [output.logical.width, output.logical.height],
            });
            streams.push(stream);
        }
        session.streams = streams;
        let mut results = vec![("streams", values::streams(&shared))];
        if remember && session.persist != PERSIST_NEVER {
            results.push(("persist_mode", V::U32(session.persist)));
            results.push(("restore_data", values::restore_token(names)));
        }
        Ok(values::answer(Response::Success, results))
    }

    /// A monitor that was unplugged ends the whole session, as the portal expects.
    fn end_failed_streams(&mut self) -> Result<()> {
        let mut ended = Vec::new();
        self.sessions.retain(|session| {
            let failure = session.streams.iter().find_map(Stream::failure);
            if let Some(failure) = &failure {
                eprintln!("hexface-portal: sharing ended: {failure}");
                ended.push(session.path.clone());
            }
            failure.is_none()
        });
        for path in ended {
            let details = values::dictionary(Vec::new());
            self.bus.signal(&path, SESSION, "Closed", vec![details])?;
        }
        Ok(())
    }

    fn screenshot(&mut self, message: &BusMessage, handle: &str, options: &V) -> Outcome {
        let file = match picture_file() {
            Ok(file) => file,
            Err(error) => {
                eprintln!("hexface-portal: no place for a screenshot: {error}");
                return ended(Response::Failed);
            }
        };
        if values::flag(options, "interactive") && self.questions.len() < LIMIT {
            let arguments = [
                "--snappy".into(),
                "--picture".into(),
                file.display().to_string(),
            ];
            return self.ask(message, handle, &arguments, Purpose::Picture { file });
        }
        let saved = Screen::connect()
            .and_then(|mut screen| screen.desktop(false))
            .and_then(|picture| image_export::encode(&picture, Format::Png))
            .and_then(|png| {
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&file)
                    .and_then(|mut output| output.write_all(&png))
                    .map_err(|error| error.to_string())
            });
        match saved {
            Ok(()) => Outcome::Reply(picture_answer(&file)),
            Err(error) => {
                eprintln!("hexface-portal: screenshot failed: {error}");
                ended(Response::Failed)
            }
        }
    }
}

fn ended(response: Response) -> Outcome {
    Outcome::Reply(values::answer(response, Vec::new()))
}

fn picture_answer(file: &std::path::Path) -> Vec<V> {
    let uri = V::String(values::file_uri(file));
    values::answer(Response::Success, vec![("uri", uri)])
}

fn properties(interface: &str) -> Vec<(&'static str, V)> {
    match interface {
        SCREENSHOT => vec![("version", V::U32(SCREENSHOT_VERSION))],
        SCREENCAST => vec![
            ("version", V::U32(SCREENCAST_VERSION)),
            ("AvailableSourceTypes", V::U32(values::MONITOR)),
            (
                "AvailableCursorModes",
                V::U32(CURSOR_HIDDEN | CURSOR_EMBEDDED),
            ),
        ],
        SESSION => vec![("version", V::U32(SESSION_VERSION))],
        _ => Vec::new(),
    }
}

/// A new private file name for a picture, after removing those nobody needs any more.
fn picture_file() -> std::io::Result<PathBuf> {
    let folder = crate::snappy::files::cache_folder().join("hexface/screenshots");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)?;
    for entry in fs::read_dir(&folder)?.flatten() {
        let age = entry
            .metadata()
            .and_then(|data| data.modified())
            .map(|time| time.elapsed().unwrap_or_default());
        if age.is_ok_and(|age| age > KEEP_PICTURES) {
            let _ = fs::remove_file(entry.path());
        }
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    Ok(folder.join(format!("screenshot-{}.png", now.as_nanos())))
}
