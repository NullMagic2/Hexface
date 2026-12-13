//! Non-queuing instance election. Compatibility methods are deliberately opt-in.
use super::*;
use crate::integration::{Options, Request};
use hextk::desktop_bus::{
    BUS_NO_REPLY_EXPECTED, BusMessage as Message, BusMessageKind as K, BusValue as V,
    DesktopBusConnection as Bus,
};
use std::time::{Duration, Instant};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const APP: &str = "org.hexface.Thunar";
const AP: &str = "/org/hexface/Thunar";
const FDO: &str = "org.freedesktop.FileManager1";
const FP: &str = "/org/freedesktop/FileManager1";
const XF: &str = "org.xfce.FileManager";
const XP: &str = "/org/xfce/FileManager";
const TR: &str = "org.xfce.Trash";
const TH: &str = "org.xfce.Thunar";
const SM: &str = "org.xfce.Session.Client";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const TRAY: &str = "org.kde.StatusNotifierItem";
const ITEM: &str = "/StatusNotifierItem";
fn register_indicator(bus: &mut Bus) -> Result<()> {
    let mut msg = Message::new(K::MethodCall, vec![string(ITEM)]);
    msg.destination = Some(WATCHER.into());
    msg.path = Some("/StatusNotifierWatcher".into());
    msg.interface = Some(WATCHER.into());
    msg.member = Some("RegisterStatusNotifierItem".into());
    msg.flags = BUS_NO_REPLY_EXPECTED | hextk::desktop_bus::BUS_NO_AUTO_START;
    bus.send(msg)?;
    Ok(())
}
fn indicator(m: &Message, out: &mut Vec<Request>, full: bool) -> Result<Vec<V>> {
    let icon = if full {
        "user-trash-full"
    } else {
        "user-trash"
    };
    let values = [
        ("Category", "SystemServices"),
        ("Id", "hexface-thunar-trash"),
        (
            "Title",
            if full {
                "Trash contains items"
            } else {
                "Trash is empty"
            },
        ),
        ("Status", "Active"),
        ("IconName", icon),
    ];
    match (
        m.interface.as_deref(),
        m.member.as_deref(),
        m.body.as_slice(),
    ) {
        (Some("org.freedesktop.DBus.Properties"), Some("GetAll"), [V::String(i)])
            if i == TRAY || i.is_empty() =>
        {
            Ok(vec![V::Array {
                element_signature: "{sv}".into(),
                values: values
                    .into_iter()
                    .map(|(key, value)| {
                        V::DictEntry(
                            Box::new(string(key)),
                            Box::new(V::Variant(Box::new(string(value)))),
                        )
                    })
                    .collect(),
            }])
        }
        (Some("org.freedesktop.DBus.Properties"), Some("Get"), [V::String(i), V::String(k)])
            if i == TRAY =>
        {
            let (_, value) = values
                .into_iter()
                .find(|(key, _)| key == k)
                .ok_or("InvalidArgs")?;
            Ok(vec![V::Variant(Box::new(string(value)))])
        }
        (
            Some(TRAY),
            Some("Activate" | "SecondaryActivate" | "ContextMenu"),
            [V::I32(_), V::I32(_)],
        ) => {
            out.push(Request {
                action: "bin".into(),
                window: true,
                ..Default::default()
            });
            Ok(vec![])
        }
        (Some("org.freedesktop.DBus.Introspectable"), Some("Introspect"), []) => Ok(vec![string(
            r#"<node><interface name="org.kde.StatusNotifierItem"><method name="Activate"><arg direction="in" type="i"/><arg direction="in" type="i"/></method><property name="IconName" type="s" access="read"/><signal name="NewIcon"/></interface></node>"#,
        )]),
        _ => Err("UnknownMethod".into()),
    }
}
const METHODS: &[(&str, &str, &str, &str)] = &[
    (APP, "Open", "asssbb", ""),
    (APP, "Quit", "", ""),
    (APP, "SaveSession", "", ""),
    (APP, "Display", "", "s"),
    (FDO, "ShowFolders", "ass", ""),
    (FDO, "ShowItems", "ass", ""),
    (FDO, "ShowItemProperties", "ass", ""),
    (XF, "DisplayFolder", "sss", ""),
    (XF, "DisplayFolderAndSelect", "ssss", ""),
    (XF, "DisplayFileProperties", "sss", ""),
    (XF, "DisplayPreferencesDialog", "ss", ""),
    (XF, "CopyInto", "sassss", ""),
    (XF, "MoveInto", "sassss", ""),
    (XF, "LinkInto", "sassss", ""),
    (XF, "UnlinkFiles", "sasss", ""),
    (XF, "RenameFile", "sss", ""),
    (XF, "CreateFile", "ssss", ""),
    (TR, "QueryTrash", "", "b"),
    (TR, "DisplayTrash", "ss", ""),
    (TR, "EmptyTrash", "ss", ""),
    (TR, "MoveToTrash", "asss", ""),
    (TH, "BulkRename", "sasbss", ""),
    (TH, "Terminate", "", ""),
];
fn xml(path: &str) -> String {
    let mut xml = String::from("<node>");
    for interface in [APP, FDO, XF, TH, TR] {
        if path
            != match interface {
                APP => AP,
                FDO => FP,
                _ => XP,
            }
        {
            continue;
        }
        xml += &format!("<interface name=\"{interface}\">");
        for &(_, name, input, output) in METHODS.iter().filter(|m| m.0 == interface) {
            xml += &format!("<method name=\"{name}\">");
            for (dir, sig) in [("in", input), ("out", output)] {
                let mut chars = sig.chars();
                while let Some(ch) = chars.next() {
                    let ty = if ch == 'a' {
                        chars.next();
                        "as".into()
                    } else {
                        ch.to_string()
                    };
                    xml += &format!("<arg direction=\"{dir}\" type=\"{ty}\"/>");
                }
            }
            xml += "</method>";
        }
        if interface == TR {
            xml += "<signal name=\"TrashChanged\"/>"
        }
        xml += "</interface>";
    }
    xml += "</node>";
    xml
}
fn string(v: impl Into<String>) -> V {
    V::String(v.into())
}
fn array(values: Vec<V>) -> V {
    V::Array {
        element_signature: "s".into(),
        values,
    }
}
fn text(v: &V) -> Result<&str> {
    match v {
        V::String(s) => Ok(s),
        _ => Err("Expected a string".into()),
    }
}
fn path(cwd: &Path, v: &V) -> Result<PathBuf> {
    let s = text(v)?;
    if !s.starts_with('/') && !s.starts_with("file:") && !cwd.is_absolute() {
        return Err("Missing absolute working directory".into());
    }
    let p = local_path(
        if cwd.is_absolute() {
            cwd
        } else {
            Path::new("/")
        },
        s.as_ref(),
    )?;
    if !p.is_absolute() {
        return Err("Expected a local path".into());
    }
    Ok(p)
}
fn paths(cwd: &Path, v: &V) -> Result<Vec<PathBuf>> {
    let V::Array { values, .. } = v else {
        return Err("Expected a list".into());
    };
    if values.is_empty() || values.len() > 256 {
        return Err("Expected 1 to 256 locations".into());
    }
    values.iter().map(|v| path(cwd, v)).collect()
}
pub fn decode(interface: &str, method: &str, args: &[V], display: &str) -> Result<Request> {
    let mut r = Request {
        window: true,
        ..Default::default()
    };
    let abs = Path::new("");
    let mut screen = "";
    if interface != APP && interface != FDO && args.len() >= 2 {
        screen = text(&args[args.len() - 2])?;
        r.token = text(&args[args.len() - 1])?.into();
    }
    r.action = match (interface, method, args) {
        (
            APP,
            "Open",
            [
                items,
                V::String(action),
                V::String(token),
                V::Bool(hidden),
                V::Bool(window),
            ],
        ) if matches!(action.as_str(), "open" | "bulk") => {
            r.paths = paths(abs, items)?;
            r.token = token.clone();
            r.hidden = *hidden;
            r.window = *window;
            action
        }
        (APP, "Quit", []) | (TH, "Terminate", []) => "quit",
        (APP, "SaveSession", []) => "save",
        (FDO, "ShowFolders" | "ShowItems" | "ShowItemProperties", [items, V::String(token)]) => {
            r.paths = paths(abs, items)?;
            r.token = token.clone();
            match method {
                "ShowFolders" => "folders",
                "ShowItems" => "items",
                _ => "info",
            }
        }
        (XF, "DisplayFolder" | "DisplayFileProperties" | "RenameFile", [p, _, _]) => {
            r.paths.push(path(abs, p)?);
            match method {
                "DisplayFolder" => "folders",
                "RenameFile" => "rename",
                _ => "info",
            }
        }
        (XF, "DisplayFolderAndSelect", [p, n, _, _]) => {
            r.paths
                .push(crate::jobs::child(&path(abs, p)?, text(n)?.as_ref())?);
            "items"
        }
        (XF, "DisplayPreferencesDialog", [_, _]) => "prefs",
        (XF, "CreateFile", [p, ty, _, _]) => {
            r.paths.push(path(abs, p)?);
            if text(ty)? == "inode/directory" {
                "folder"
            } else {
                "file"
            }
        }
        (XF, "CopyInto" | "MoveInto" | "LinkInto", [cwd, items, dest, _, _]) => {
            let dir = Path::new(text(cwd)?);
            r.paths = paths(dir, items)?;
            r.destination = Some(path(dir, dest)?);
            match method {
                "CopyInto" => "copy",
                "MoveInto" => "move",
                _ => "link",
            }
        }
        (XF, "UnlinkFiles", [cwd, items, _, _]) => {
            r.paths = paths(Path::new(text(cwd)?), items)?;
            "erase"
        }
        (TH, "BulkRename", [cwd, items, V::Bool(_), _, _]) => {
            r.paths = paths(Path::new(text(cwd)?), items)?;
            "bulk"
        }
        (TR, "MoveToTrash", [items, _, _]) => {
            r.paths = paths(abs, items)?;
            "trash"
        }
        (TR, "DisplayTrash", [_, _]) => "bin",
        (TR, "EmptyTrash", [_, _]) => "empty",
        _ => return Err("Unsupported request or arguments".into()),
    }
    .into();
    if !screen.is_empty()
        && screen != display
        && screen.trim_end_matches(".0") != display.trim_end_matches(".0")
    {
        return Err("Different display".into());
    }
    if r.token.len() > 4096 {
        return Err("Invalid startup ID".into());
    }
    if r.action == "folders" && r.paths.iter().any(|p| !p.is_dir()) {
        return Err("Expected a folder".into());
    }
    Ok(r)
}
pub enum Start {
    Forwarded,
    Local(Option<Service>),
}
pub struct Service {
    bus: Bus,
    display: String,
    manager: bool,
    session: Option<(String, String)>,
    last: Instant,
    full: bool,
    home: PathBuf,
}
fn register(bus: &mut Bus, id: &str, manager: bool) -> Result<(String, String)> {
    let owner = bus.get_name_owner("org.xfce.SessionManager")?;
    let reply = bus.call(
        &owner,
        "/org/xfce/SessionManager",
        "org.xfce.Session.Manager",
        "RegisterClient",
        vec![string(APP), string(id)],
    )?;
    let [V::ObjectPath(path)] = reply.body.as_slice() else {
        return Err("Session registration unavailable".into());
    };
    let mut cmd = vec![
        string(std::env::current_exe()?.to_str().ok_or("Executable path")?),
        string("--restore"),
    ];
    if manager {
        cmd.push(string("--file-manager"))
    }
    let prop =
        |key: &str, v: V| V::DictEntry(Box::new(string(key)), Box::new(V::Variant(Box::new(v))));
    let reply = bus.call(
        &owner,
        path,
        SM,
        "SetSmProperties",
        vec![V::Array {
            element_signature: "{sv}".into(),
            values: vec![
                prop("Program", string("hexface-thunar")),
                prop("RestartCommand", array(cmd)),
            ],
        }],
    )?;
    if reply.kind != K::MethodReturn {
        return Err("Session restart command refused".into());
    }
    bus.add_match(&format!(
        "type='signal',sender='{owner}',interface='{SM}',path='{path}'"
    ))?;
    Ok((owner, path.clone()))
}
pub fn start(o: &Options, r: &Request, home: PathBuf) -> Result<Start> {
    if o.independent {
        return Ok(Start::Local(None));
    }
    let display = o
        .host
        .chunks_exact(2)
        .find(|a| a[0] == "--display")
        .map(|a| a[1].clone())
        .or_else(|| {
            if std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland")
                || std::env::var_os("DISPLAY").is_none()
            {
                std::env::var("WAYLAND_DISPLAY").ok()
            } else {
                std::env::var("DISPLAY").ok()
            }
        })
        .unwrap_or_default();
    let mut bus = match Bus::connect_session() {
        Ok(b) => b,
        Err(_) if !(o.manager || o.daemon || o.quit || o.save) => return Ok(Start::Local(None)),
        Err(e) => return Err(e.into()),
    };
    if o.quit || o.save || bus.request_name(APP, 4)? != 1 {
        let owner = bus.get_name_owner(APP)?;
        let reply = bus.call(&owner, AP, APP, "Display", vec![])?;
        if reply.body != [string(&display)] {
            if o.quit || o.save || o.daemon || o.manager {
                return Err("Instance is on another display".into());
            }
            return Ok(Start::Local(None));
        }
        if o.manager && bus.get_name_owner(FDO).ok().as_ref() != Some(&owner) {
            return Err("Start the primary instance with --file-manager".into());
        }
        if o.restore {
            return Err("An instance is already running".into());
        }
        let (method, args) = if o.quit {
            ("Quit", vec![])
        } else if o.save {
            ("SaveSession", vec![])
        } else if r.paths.is_empty() {
            return Ok(Start::Forwarded);
        } else {
            (
                "Open",
                vec![
                    array(
                        r.paths
                            .iter()
                            .map(|p| uri(p).map(string))
                            .collect::<io::Result<_>>()?,
                    ),
                    string(&r.action),
                    string(&r.token),
                    V::Bool(r.hidden),
                    V::Bool(r.window),
                ],
            )
        };
        let reply = bus.call(&owner, AP, APP, method, args)?;
        if reply.kind != K::MethodReturn || !reply.body.is_empty() {
            return Err(format!("Request failed: {:?}", reply.body).into());
        }
        return Ok(Start::Forwarded);
    }
    if o.manager {
        for name in [FDO, XF, TR, TH] {
            if bus.request_name(name, 4)? != 1 {
                return Err(format!("Already owned: {name}").into());
            }
        }
    }
    if o.manager {
        bus.add_match("type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.kde.StatusNotifierWatcher'")?;
        register_indicator(&mut bus)?;
    }
    let session = register(&mut bus, &o.client_id, o.manager).ok();
    Ok(Start::Local(Some(Service {
        bus,
        display,
        manager: o.manager,
        session,
        last: Instant::now(),
        full: false,
        home,
    })))
}
impl Service {
    fn trash(&self) -> Result<bool> {
        let bin = crate::jobs::trash::Bin::current(&self.home)?;
        match fs::read_dir(bin.path().join("files")) {
            Ok(mut dir) => Ok(dir.next().transpose()?.is_some()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
    fn call(
        &mut self,
        m: &Message,
        out: &mut Vec<Request>,
        save: &mut impl FnMut() -> io::Result<()>,
    ) -> Result<Vec<V>> {
        let p = m.path.as_deref().unwrap_or("");
        let i = m.interface.as_deref().unwrap_or("");
        let n = m.member.as_deref().unwrap_or("");
        if self.manager && p == ITEM {
            return indicator(m, out, self.trash()?);
        }
        if p != AP && !(self.manager && [FP, XP].contains(&p)) {
            return Err("UnknownObject".into());
        }
        if i == "org.freedesktop.DBus.Introspectable" && n == "Introspect" && m.body.is_empty() {
            return Ok(vec![string(xml(p))]);
        }
        if i == "org.freedesktop.DBus.Peer" && n == "Ping" && m.body.is_empty() {
            return Ok(vec![]);
        }
        if p != match i {
            APP => AP,
            FDO => FP,
            _ => XP,
        } {
            return Err("UnknownInterface".into());
        }
        let method = METHODS
            .iter()
            .find(|e| e.0 == i && e.1 == n)
            .ok_or("UnknownMethod")?;
        if method.2 != m.body_signature()? {
            return Err("InvalidArgs".into());
        }
        if n == "Display" {
            return Ok(vec![string(&self.display)]);
        }
        if n == "QueryTrash" {
            return Ok(vec![V::Bool(self.trash()?)]);
        }
        let r = decode(i, n, &m.body, &self.display)?;
        // Reject invalid requests before acknowledging them. File jobs recheck
        // identities independently when the worker actually runs.
        for path in &r.paths {
            path.symlink_metadata()?;
        }
        if r.destination.as_ref().is_some_and(|dir| !dir.is_dir())
            || (matches!(r.action.as_str(), "file" | "folder") && !r.paths[0].is_dir())
        {
            return Err("Expected a destination directory".into());
        }
        if r.action == "bulk" {
            let targets = r
                .paths
                .iter()
                .map(|p| crate::jobs::Target::new(p))
                .collect::<io::Result<Vec<_>>>()?;
            crate::bulk::Batch::new(targets)?;
        }
        if r.action == "save" {
            save()?
        } else {
            out.push(r)
        }
        Ok(vec![])
    }
    pub fn poll(&mut self, mut save: impl FnMut() -> io::Result<()>) -> Result<Vec<Request>> {
        let mut out = vec![];
        for _ in 0..16 {
            let Some(m) = self.bus.receive(Duration::ZERO)? else {
                break;
            };
            if self.manager
                && m.kind == K::Signal
                && m.sender.as_deref() == Some("org.freedesktop.DBus")
                && m.member.as_deref() == Some("NameOwnerChanged")
                && matches!(m.body.as_slice(),[V::String(name),_,V::String(next)] if name==WATCHER && !next.is_empty())
            {
                register_indicator(&mut self.bus)?;
            }
            if m.kind == K::Signal && m.interface.as_deref() == Some(SM) {
                if let Some((owner, path)) = &self.session
                    && m.sender.as_ref() == Some(owner)
                    && m.path.as_ref() == Some(path)
                {
                    match m.member.as_deref() {
                        Some("QueryEndSession" | "EndSession") => {
                            let r = save();
                            self.bus.call(
                                owner,
                                path,
                                SM,
                                "EndSessionResponse",
                                vec![
                                    V::Bool(r.is_ok()),
                                    string(r.err().map_or(String::new(), |e| e.to_string())),
                                ],
                            )?;
                        }
                        Some("Stop") => out.push(Request {
                            action: "quit".into(),
                            ..Default::default()
                        }),
                        _ => (),
                    }
                }
            } else if m.kind == K::MethodCall {
                let result = self.call(&m, &mut out, &mut save);
                if m.flags & BUS_NO_REPLY_EXPECTED == 0 {
                    match result {
                        Ok(body) => {
                            self.bus.reply(&m, body)?;
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            let code = match msg.as_str() {
                                "UnknownObject" | "UnknownMethod" | "UnknownInterface" => {
                                    msg.as_str()
                                }
                                _ => "InvalidArgs",
                            };
                            self.bus.reply_error(
                                &m,
                                &format!("org.freedesktop.DBus.Error.{code}"),
                                vec![string(msg)],
                            )?;
                        }
                    }
                }
            }
        }
        if self.manager && self.last.elapsed() >= Duration::from_millis(600) {
            self.last = Instant::now();
            if let Ok(full) = self.trash()
                && full != self.full
            {
                self.full = full;
                self.bus.signal(XP, TR, "TrashChanged", vec![])?;
                self.bus.signal(ITEM, TRAY, "NewIcon", vec![])?;
                self.bus.signal(ITEM, TRAY, "NewTitle", vec![])?;
            }
        }
        Ok(out)
    }
}
