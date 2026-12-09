//! Module: hexface.session_manager.store
//! Purpose: Own bounded durable session records, import and generation-qualified selection.
//! Created: 2026-12-08
//! Architecture: One private directory contains a versioned manifest and preserved imports.
//! Atomic replacement and directory synchronization precede publication; parsing never launches commands.
use super::*;
use std::fs::{self, File};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const STORE_VERSION: u64 = 2;
pub const MAX_SAVED_SESSIONS: usize = 64;
pub const MAX_STORE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_PREVIEW_BYTES: usize = 128 * 1024;
const MAX_PREVIEW_PIXELS: usize = 512 * 512;
const DIRECTORY_FLAG: i32 = 0o200000;
const MANIFEST: &str = "sessions.json";
static NEXT_WRITE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SavedClient {
    pub id: String,
    pub hostname: String,
    pub properties: SmProperties,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SavedSession {
    pub name: String,
    pub revision: u64,
    pub last_access: u64,
    pub workspaces: Vec<u32>,
    pub clients: Vec<SavedClient>,
    pub legacy: Vec<LegacyRecord>,
    pub preview: Option<Vec<u8>>,
    pub wm_layout: Option<Value>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionCatalog {
    pub revision: u64,
    pub sessions: Vec<SavedSession>,
}

fn text(value: &str, maximum: usize, empty: bool) -> io::Result<()> {
    if (!empty && value.is_empty()) || value.len() > maximum || value.contains('\0') {
        return Err(invalid("Invalid saved session text"));
    }
    Ok(())
}

fn strings(value: &Value, maximum: usize) -> io::Result<Vec<String>> {
    let values = value
        .as_array()
        .filter(|a| a.len() <= maximum)
        .ok_or_else(|| invalid("Saved string array limit"))?;
    values
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| invalid("Saved string type"))
        })
        .collect()
}

fn number(value: &Value) -> io::Result<u64> {
    value
        .as_u64()
        .ok_or_else(|| invalid("Saved unsigned integer required"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(value: &Value) -> io::Result<Vec<u8>> {
    let value = value
        .as_str()
        .filter(|v| v.len() <= MAX_PREVIEW_BYTES * 2 && v.len() % 2 == 0 && v.is_ascii())
        .ok_or_else(|| invalid("Preview encoding limit"))?;
    (0..value.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&value[i..i + 2], 16).map_err(other))
        .collect()
}

pub fn preview_options() -> crate::png::PngDecodeOptions {
    crate::png::PngDecodeOptions {
        max_bytes: MAX_PREVIEW_BYTES,
        max_decoded_bytes: MAX_PREVIEW_PIXELS * 4,
        ..Default::default()
    }
}

pub fn valid_preview(bytes: &[u8]) -> bool {
    bytes.len() <= MAX_PREVIEW_BYTES
        && crate::png::decode_png_rgba(bytes, preview_options()).is_ok()
}

impl SavedClient {
    fn validate(&self) -> io::Result<()> {
        text(&self.id, MAX_NAME_BYTES, false)?;
        text(&self.hostname, MAX_NAME_BYTES, false)?;
        let Some(SmValue::String(program)) = self.properties.get("Program") else {
            return Err(invalid("Saved program missing"));
        };
        text(program, MAX_NAME_BYTES, false)?;
        for name in [
            "RestartCommand",
            "DiscardCommand",
            "ResignCommand",
            "ShutdownCommand",
            "CloneCommand",
        ] {
            if let Some(SmValue::Strings(command)) = self.properties.get(name) {
                startup::validate_command(command)?;
            }
        }
        if !matches!(
            self.properties.get("RestartCommand"),
            Some(SmValue::Strings(_))
        ) {
            return Err(invalid("Saved restart command missing"));
        }
        if let Some(SmValue::String(directory)) = self.properties.get("CurrentDirectory") {
            if !directory.is_empty() && !Path::new(directory).is_absolute() {
                return Err(invalid("Saved working directory must be absolute"));
            }
        }
        Ok(())
    }

    fn value(&self) -> Value {
        json!({"id":self.id,"hostname":self.hostname,"properties":self.properties.entries().map(|(name,value)| (name.clone(),match value {
            SmValue::String(s)=>json!({"s":s}),SmValue::Strings(s)=>json!({"as":s}),SmValue::Byte(b)=>json!({"y":b})
        })).collect::<BTreeMap<_,_>>()})
    }

    fn parse(value: &Value) -> io::Result<Self> {
        fields(value, &["id", "hostname", "properties"])?;
        let get = |name: &str| {
            value[name]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| invalid("Saved client string"))
        };
        let map = value["properties"]
            .as_object()
            .ok_or_else(|| invalid("Saved properties object"))?;
        let changes = map
            .iter()
            .map(|(name, value)| {
                let map = value
                    .as_object()
                    .filter(|m| m.len() == 1)
                    .ok_or_else(|| invalid("Saved property variant"))?;
                let property = if let Some(v) = map.get("s") {
                    SmValue::String(
                        v.as_str()
                            .ok_or_else(|| invalid("Saved string property"))?
                            .into(),
                    )
                } else if let Some(v) = map.get("as") {
                    SmValue::Strings(strings(v, 64)?)
                } else if let Some(v) = map.get("y") {
                    SmValue::Byte(u8::try_from(number(v)?).map_err(other)?)
                } else {
                    return Err(invalid("Unknown saved property variant"));
                };
                Ok((name.clone(), property))
            })
            .collect::<io::Result<Vec<_>>>()?;
        let mut properties = SmProperties::default();
        properties.set_xsmp(changes)?;
        let client = Self {
            id: get("id")?,
            hostname: get("hostname")?,
            properties,
        };
        client.validate()?;
        Ok(client)
    }
}

impl SavedSession {
    pub fn from_checkpoint(
        checkpoint: &CheckpointResult,
        hostname: &str,
        workspaces: Vec<u32>,
        now: u64,
    ) -> io::Result<Self> {
        if !checkpoint.success {
            return Err(invalid("Failed checkpoint cannot replace a saved session"));
        }
        let mut clients = Vec::new();
        for client in &checkpoint.clients {
            if client.properties.restart_style() == RestartStyle::Never as u8 {
                continue;
            }
            let mut properties = client.properties.clone();
            properties.delete_xsmp(&["ProcessID".into()])?;
            let saved = SavedClient {
                id: client.id.clone(),
                hostname: hostname.into(),
                properties,
            };
            // Clients without valid restart intent cannot poison otherwise valid checkpoint data.
            if saved.validate().is_ok() {
                clients.push(saved);
            }
        }
        let session = Self {
            name: checkpoint.target.name.clone(),
            revision: 0,
            last_access: now,
            workspaces,
            clients,
            legacy: checkpoint.legacy.clone(),
            preview: None,
            wm_layout: None,
        };
        session.validate()?;
        Ok(session)
    }

    pub fn validate(&self) -> io::Result<()> {
        CheckpointTarget::new(&self.name, &self.name, 0)?;
        if self.clients.len() + self.legacy.len() > startup::MAX_STARTUP_CLIENTS
            || self.workspaces.len() > startup::MAX_SCREENS
            || self
                .workspaces
                .iter()
                .any(|w| *w >= crate::workspaces::MAX_WORKSPACES)
        {
            return Err(invalid("Saved session resource bounds"));
        }
        let mut ids = BTreeSet::new();
        for client in &self.clients {
            client.validate()?;
            if !ids.insert(&client.id) {
                return Err(invalid("Duplicate saved client identity"));
            }
        }
        for legacy in &self.legacy {
            startup::validate_command(&legacy.command)?;
            if legacy.screen >= startup::MAX_SCREENS {
                return Err(invalid("Legacy saved screen limit"));
            }
            for value in [&legacy.machine, &legacy.instance, &legacy.class] {
                text(value, MAX_NAME_BYTES, true)?;
            }
        }
        if let Some(layout) = &self.wm_layout {
            let book = crate::wm_session::SessionBook::from_value(layout.clone())?;
            if serde_json::to_vec(layout).map_err(other)?.len()
                > crate::wm_session::MAX_BRIDGE_BYTES
            {
                return Err(invalid("Stored WM layout budget"));
            }
            if book
                .windows
                .iter()
                .any(|window| !self.admits_window(&window.identity))
            {
                return Err(invalid("WM layout references an unadmitted application"));
            }
        }
        if self
            .preview
            .as_ref()
            .is_some_and(|p| p.len() > MAX_PREVIEW_BYTES)
        {
            return Err(invalid("Preview byte budget"));
        }
        Ok(())
    }

    pub fn admits_window(&self, identity: &crate::wm_session::SessionIdentity) -> bool {
        if let Some(id) = &identity.client_id {
            self.clients.iter().any(|client| &client.id == id)
        } else {
            self.legacy.iter().any(|legacy| {
                legacy.command == identity.command
                    && (legacy.class.is_empty() || legacy.class == identity.class)
                    && (legacy.instance.is_empty() || legacy.instance == identity.instance)
            })
        }
    }

    pub fn startup_plan(&self, hostname: &str, screens: usize) -> io::Result<StartupPlan> {
        self.validate()?;
        if screens == 0 || screens > startup::MAX_SCREENS {
            return Err(invalid("Restore screen bounds"));
        }
        let mut clients = Vec::new();
        let mut diagnostics = Vec::new();
        for (index, client) in self.clients.iter().enumerate().rev() {
            if client.hostname != hostname {
                diagnostics.push(format!("{}: remote host restore refused", client.id));
                continue;
            }
            if client.properties.restart_style() == RestartStyle::Never as u8 {
                continue;
            }
            let Some(SmValue::Strings(command)) = client.properties.get("RestartCommand") else {
                continue;
            };
            let directory = match client.properties.get("CurrentDirectory") {
                Some(SmValue::String(s)) if !s.is_empty() => Some(PathBuf::from(s)),
                _ => None,
            };
            clients.push(StartupClient {
                id: format!("restored-{index}"),
                previous_id: Some(client.id.clone()),
                command: command.clone(),
                priority: client.properties.priority(),
                per_screen: false,
                screen: 0,
                directory,
                restart_hint: client.properties.restart_style(),
            });
        }
        for (index, legacy) in self.legacy.iter().enumerate() {
            if legacy.machine != hostname || legacy.screen >= screens {
                diagnostics.push(format!("Legacy{index}: host/screen unavailable"));
                continue;
            }
            clients.push(StartupClient {
                id: format!("restored-legacy-{index}"),
                previous_id: None,
                command: legacy.command.clone(),
                priority: 50,
                per_screen: true,
                screen: legacy.screen,
                directory: None,
                restart_hint: 0,
            });
        }
        clients.sort_by_key(|client| client.priority);
        Ok(StartupPlan {
            source: format!("restored:{}", self.name),
            clients,
            diagnostics,
        })
    }

    fn value(&self) -> Value {
        json!({"name":self.name,"revision":self.revision,"last_access":self.last_access,"workspaces":self.workspaces,"clients":self.clients.iter().map(SavedClient::value).collect::<Vec<_>>(),"legacy":self.legacy.iter().map(LegacyRecord::value).collect::<Vec<_>>(),"preview":self.preview.as_ref().map(|p|hex(p)),"wm_layout":self.wm_layout})
    }

    fn parse(value: &Value, legacy: bool) -> io::Result<Self> {
        if !legacy {
            let mut old = value.clone();
            old.as_object_mut()
                .ok_or_else(|| invalid("Saved session object"))?
                .remove("wm_layout")
                .ok_or_else(|| invalid("Saved WM layout field missing"))?;
            let mut session = Self::parse(&old, true)?;
            session.wm_layout = if value["wm_layout"].is_null() {
                None
            } else {
                Some(value["wm_layout"].clone())
            };
            session.validate()?;
            return Ok(session);
        }
        fields(
            value,
            &[
                "name",
                "revision",
                "last_access",
                "workspaces",
                "clients",
                "legacy",
                "preview",
            ],
        )?;
        let array = |key: &str, max: usize| {
            value[key]
                .as_array()
                .filter(|a| a.len() <= max)
                .ok_or_else(|| invalid("Saved collection budget"))
        };
        let clients = array("clients", startup::MAX_STARTUP_CLIENTS)?
            .iter()
            .map(SavedClient::parse)
            .collect::<io::Result<Vec<_>>>()?;
        let workspaces = array("workspaces", startup::MAX_SCREENS)?
            .iter()
            .map(|n| u32::try_from(number(n)?).map_err(other))
            .collect::<io::Result<Vec<_>>>()?;
        let legacy = array("legacy", startup::MAX_STARTUP_CLIENTS)?
            .iter()
            .map(|v| {
                fields(
                    v,
                    &[
                        "leader", "screen", "command", "machine", "instance", "class",
                    ],
                )?;
                let get = |key: &str| {
                    v[key]
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| invalid("Legacy metadata string"))
                };
                Ok(LegacyRecord {
                    leader: u32::try_from(number(&v["leader"])?).map_err(other)?,
                    screen: usize::try_from(number(&v["screen"])?).map_err(other)?,
                    command: strings(&v["command"], 64)?,
                    machine: get("machine")?,
                    instance: get("instance")?,
                    class: get("class")?,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        let session = Self {
            name: value["name"]
                .as_str()
                .ok_or_else(|| invalid("Saved session name"))?
                .into(),
            revision: number(&value["revision"])?,
            last_access: number(&value["last_access"])?,
            workspaces,
            clients,
            legacy,
            wm_layout: None,
            preview: if value["preview"].is_null() {
                None
            } else {
                Some(unhex(&value["preview"])?)
            },
        };
        session.validate()?;
        Ok(session)
    }
}

impl SessionCatalog {
    pub fn from_bytes(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_STORE_BYTES {
            return Err(invalid("Session store byte budget"));
        }
        let value: Value = serde_json::from_slice(bytes).map_err(other)?;
        fields(&value, &["version", "revision", "sessions"])?;
        let version = number(&value["version"])?;
        if ![1, STORE_VERSION].contains(&version) {
            return Err(invalid("Unsupported session store version"));
        }
        let revision = number(&value["revision"])?;
        let sessions = value["sessions"]
            .as_array()
            .filter(|a| a.len() <= MAX_SAVED_SESSIONS)
            .ok_or_else(|| invalid("Session count budget"))?
            .iter()
            .map(|v| SavedSession::parse(v, version == 1))
            .collect::<io::Result<Vec<_>>>()?;
        let mut names = BTreeSet::new();
        for session in &sessions {
            if !names.insert(&session.name) || session.revision == 0 || session.revision > revision
            {
                return Err(invalid("Duplicate session or invalid revision"));
            }
        }
        Ok(Self { revision, sessions })
    }

    pub fn bytes(&self) -> io::Result<Vec<u8>> {
        let bytes=serde_json::to_vec_pretty(&json!({"version":STORE_VERSION,"revision":self.revision,"sessions":self.sessions.iter().map(SavedSession::value).collect::<Vec<_>>()})).map_err(other)?;
        Self::from_bytes(&bytes)?;
        Ok(bytes)
    }

    pub fn ordered(&self) -> Vec<SavedSession> {
        let mut sessions = self.sessions.clone();
        sessions.sort_by(|a, b| {
            b.last_access
                .cmp(&a.last_access)
                .then_with(|| a.name.cmp(&b.name))
        });
        sessions
    }
}

/// IO is anchored to an open private directory. Fixed filenames never contain session names.
/// A create-new lock serializes writers; an interrupted lock blocks writes until explicitly repaired.
pub struct SessionStore {
    directory: File,
    path: PathBuf,
}

struct StoreLock {
    path: PathBuf,
    file: File,
}
impl Drop for StoreLock {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path).is_ok_and(|m| {
            self.file
                .metadata()
                .is_ok_and(|own| m.dev() == own.dev() && m.ino() == own.ino())
        }) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl SessionStore {
    pub fn for_configuration(configuration: &Path) -> PathBuf {
        configuration.with_extension("sessions")
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute()
            || path.components().any(|c| {
                matches!(
                    c,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )
            })
        {
            return Err(invalid(
                "Session store path must be absolute and normalized",
            ));
        }
        let uid = fs::metadata("/proc/self")?.uid();
        let mut directory = OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW | DIRECTORY_FLAG)
            .open("/")?;
        for component in path.components() {
            let std::path::Component::Normal(name) = component else {
                continue;
            };
            let child =
                PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd())).join(name);
            match OpenOptions::new()
                .read(true)
                .custom_flags(O_NOFOLLOW | DIRECTORY_FLAG)
                .open(&child)
            {
                Ok(next) => directory = next,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let mut builder = fs::DirBuilder::new();
                    builder.mode(0o700);
                    builder.create(&child)?;
                    directory = OpenOptions::new()
                        .read(true)
                        .custom_flags(O_NOFOLLOW | DIRECTORY_FLAG)
                        .open(child)?;
                }
                Err(error) => return Err(error),
            }
        }
        let m = directory.metadata()?;
        if m.uid() != uid || m.mode() & 0o077 != 0 {
            return Err(invalid("Session store directory must be private"));
        }
        Ok(Self {
            directory,
            path: path.into(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn anchored(&self, name: &str) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.directory.as_raw_fd())).join(name)
    }

    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        let mut file = match OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW | O_NONBLOCK)
            .open(self.anchored(name))
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let before = file.metadata()?;
        if !before.is_file()
            || before.nlink() != 1
            || before.uid() != self.directory.metadata()?.uid()
            || before.mode() & 0o077 != 0
            || before.len() > MAX_STORE_BYTES as u64
        {
            return Err(invalid("Session store file type, owner, mode or budget"));
        }
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take(MAX_STORE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        let after = file.metadata()?;
        if bytes.len() > MAX_STORE_BYTES
            || before.len() != after.len()
            || before.mtime_nsec() != after.mtime_nsec()
            || before.mtime() != after.mtime()
        {
            return Err(invalid("Session file changed during observation"));
        }
        Ok(Some(bytes))
    }

    pub fn catalog(&self) -> io::Result<SessionCatalog> {
        self.read(MANIFEST)?
            .map(|bytes| SessionCatalog::from_bytes(&bytes))
            .transpose()
            .map(|value| value.unwrap_or_default())
    }

    fn lock(&self) -> io::Result<StoreLock> {
        let path = self.anchored("writer.lock");
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(O_NOFOLLOW)
            .open(&path)?;
        Ok(StoreLock { path, file })
    }

    fn replace(&self, catalog: &SessionCatalog) -> io::Result<()> {
        self.atomic_replace(MANIFEST, &catalog.bytes()?)
    }

    fn atomic_replace(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        // Refuse unsafe destinations before rename, even though atomic rename would not follow them.
        if self.read(name).is_err() {
            return Err(invalid("Unsafe existing session manifest"));
        }
        let temporary_name = format!(
            ".write-{}-{}",
            std::process::id(),
            NEXT_WRITE.fetch_add(1, Ordering::Relaxed)
        );
        let temporary = self.anchored(&temporary_name);
        let mut created = false;
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(O_NOFOLLOW)
                .open(&temporary)?;
            created = true;
            file.write_all(bytes)?;
            file.sync_all()?;
            fs::rename(&temporary, self.anchored(name))?;
            self.directory.sync_all()
        })();
        if result.is_err() && created {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    pub fn save(&self, session: SavedSession) -> io::Result<SavedSession> {
        self.save_retiring(session).map(|(saved, _)| saved)
    }

    fn catalog_references(catalog: &SessionCatalog, client: &SavedClient) -> bool {
        let Ok(Some(resource)) =
            LifecycleCommand::from_properties(LifecycleKind::Discard, &client.properties)
        else {
            return true;
        };
        catalog
            .sessions
            .iter()
            .flat_map(|s| &s.clients)
            .any(|other| {
                LifecycleCommand::from_properties(LifecycleKind::Discard, &other.properties)
                    .ok()
                    .flatten()
                    .as_ref()
                    == Some(&resource)
            })
    }

    pub fn references_discard(&self, properties: &SmProperties) -> io::Result<bool> {
        Ok(Self::catalog_references(
            &self.catalog()?,
            &SavedClient {
                id: String::new(),
                hostname: String::new(),
                properties: properties.clone(),
            },
        ))
    }

    pub fn retire(&self, observed: &SavedSession) -> io::Result<Vec<SavedClient>> {
        let _lock = self.lock()?;
        let mut catalog = self.catalog()?;
        let index = catalog
            .sessions
            .iter()
            .position(|session| session == observed)
            .ok_or_else(|| invalid("Retired session changed or disappeared"))?;
        let retired = catalog.sessions.remove(index);
        catalog.revision = catalog
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("Session revision exhausted"))?;
        self.replace(&catalog)?;
        Ok(retired
            .clients
            .into_iter()
            .filter(|client| !Self::catalog_references(&catalog, client))
            .collect())
    }

    /// Editor removal changes only this store's manifest. Imported files, previews in other
    /// directories, lifecycle receipts and executable discard metadata remain untouched.
    pub fn remove_selected(
        &self,
        observed: &SessionCatalog,
        names: &[String],
    ) -> io::Result<SessionCatalog> {
        let _lock = self.lock()?;
        let mut catalog = self.catalog()?;
        if &catalog != observed || names.is_empty() || names.len() > MAX_SAVED_SESSIONS {
            return Err(invalid("Saved selection changed or is empty; reload"));
        }
        let selected = names.iter().collect::<BTreeSet<_>>();
        if selected.len() != names.len()
            || selected
                .iter()
                .any(|name| !catalog.sessions.iter().any(|s| &s.name == *name))
        {
            return Err(invalid(
                "Saved selection contains missing or repeated names",
            ));
        }
        catalog.sessions.retain(|s| !selected.contains(&s.name));
        catalog.revision = catalog
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("Session revision exhausted"))?;
        self.replace(&catalog)?;
        Ok(catalog)
    }

    pub(super) fn admit_selection(
        &self,
        observed: &SessionCatalog,
        name: &str,
        publish: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let _lock = self.lock()?;
        if &self.catalog()? != observed || !observed.sessions.iter().any(|s| s.name == name) {
            return Err(invalid("Saved selection changed; reload"));
        }
        publish()
    }

    pub fn claim_effect(&self, key: &str) -> io::Result<bool> {
        const MAX_EFFECTS: usize = 1024;
        const MAX_EFFECT_KEY: usize = 16 * 1024;
        if key.is_empty() || key.len() > MAX_EFFECT_KEY || key.contains('\0') {
            return Err(invalid("Lifecycle receipt key budget"));
        }
        let _lock = self.lock()?;
        let name = "effects.json";
        let mut claims = if let Some(bytes) = self.read(name)? {
            let value: Value = serde_json::from_slice(&bytes).map_err(other)?;
            fields(&value, &["version", "claims"])?;
            if value["version"] != 1 {
                return Err(invalid("Lifecycle receipt version"));
            }
            strings(&value["claims"], MAX_EFFECTS)?
        } else {
            Vec::new()
        };
        if claims.iter().any(|claim| claim == key) {
            return Ok(false);
        }
        if claims.len() >= MAX_EFFECTS {
            return Err(invalid("Lifecycle receipt count budget"));
        }
        claims.push(key.into());
        let bytes = serde_json::to_vec(&json!({"version":1,"claims":claims})).map_err(other)?;
        if bytes.len() > MAX_STORE_BYTES {
            return Err(invalid("Lifecycle receipt storage budget"));
        }
        self.atomic_replace(name, &bytes)?;
        Ok(true)
    }

    pub fn save_retiring(
        &self,
        mut session: SavedSession,
    ) -> io::Result<(SavedSession, Vec<SavedClient>)> {
        session.validate()?;
        let _lock = self.lock()?;
        let mut catalog = self.catalog()?;
        let revision = catalog
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("Session store revision exhausted"))?;
        session.revision = revision;
        let old = catalog
            .sessions
            .iter()
            .find(|s| s.name == session.name)
            .map(|s| s.clients.clone())
            .unwrap_or_default();
        if let Some(existing) = catalog.sessions.iter_mut().find(|s| s.name == session.name) {
            *existing = session.clone();
        } else {
            if catalog.sessions.len() >= MAX_SAVED_SESSIONS {
                return Err(invalid("Session count budget"));
            }
            catalog.sessions.push(session.clone());
        }
        catalog.revision = revision;
        self.replace(&catalog)?;
        let retired = old
            .into_iter()
            .filter(|client| !Self::catalog_references(&catalog, client))
            .collect();
        Ok((session, retired))
    }

    pub fn select(&self, observed: &SavedSession, now: u64) -> io::Result<SavedSession> {
        let _lock = self.lock()?;
        let mut catalog = self.catalog()?;
        let selected = catalog
            .sessions
            .iter_mut()
            .find(|s| s.name == observed.name && *s == observed)
            .ok_or_else(|| invalid("Selected session changed or disappeared"))?;
        selected.last_access = now;
        catalog.revision = catalog
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("Session store revision exhausted"))?;
        selected.revision = catalog.revision;
        let result = selected.clone();
        self.replace(&catalog)?;
        Ok(result)
    }

    /// Preserve the original bytes before committing imported records. Existing same-name native
    /// records are never replaced by import; previews and command metadata remain passive data.
    pub fn import_key_file(&self, path: &Path, previews: Option<&Path>) -> io::Result<usize> {
        let raw = startup::read_text(path, MAX_STORE_BYTES)?;
        let file = startup::key_file(&raw)?;
        let _lock = self.lock()?;
        let mut catalog = self.catalog()?;
        let mut imported = Vec::new();
        for (group, values) in &file {
            let Some(name) = group.strip_prefix("Session: ") else {
                continue;
            };
            if catalog.sessions.iter().any(|s| s.name == name) {
                continue;
            }
            let mut clients = Vec::new();
            let count = values
                .get("Count")
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|c| *c <= startup::MAX_STARTUP_CLIENTS)
                .ok_or_else(|| invalid("Imported count budget"))?;
            for index in 0..count {
                let prefix = format!("Client{index}_");
                let get = |key: &str| {
                    values
                        .get(&format!("{prefix}{key}"))
                        .map(|v| startup::scalar(v))
                        .transpose()
                };
                let id = get("ClientId")?.ok_or_else(|| invalid("Imported identity missing"))?;
                let hostname =
                    get("Hostname")?.ok_or_else(|| invalid("Imported hostname missing"))?;
                let mut changes = Vec::new();
                for key in ["Program", "CurrentDirectory", "UserID", "_GSM_DesktopFile"] {
                    if let Some(value) = get(key)? {
                        changes.push((key.into(), SmValue::String(value)));
                    }
                }
                for (source, target) in [("UserId", "UserID"), ("DesktopFile", "_GSM_DesktopFile")]
                {
                    if let Some(value) = get(source)? {
                        changes.push((target.into(), SmValue::String(value)));
                    }
                }
                for key in [
                    "RestartCommand",
                    "DiscardCommand",
                    "CloneCommand",
                    "ResignCommand",
                    "ShutdownCommand",
                    "Environment",
                ] {
                    if let Some(value) = values.get(&format!("{prefix}{key}")) {
                        let list = startup::escaped_list(value, ',')?
                            .into_iter()
                            .map(|s| s.replace("\\,", ","))
                            .collect();
                        changes.push((key.into(), SmValue::Strings(list)));
                    }
                }
                for (source, target) in [
                    ("Priority", "_GSM_Priority"),
                    ("RestartStyleHint", "RestartStyleHint"),
                ] {
                    if let Some(v) = get(source)? {
                        changes.push((target.into(), SmValue::Byte(v.parse().map_err(other)?)));
                    }
                }
                let mut properties = SmProperties::default();
                properties.set(changes)?;
                let client = SavedClient {
                    id,
                    hostname,
                    properties,
                };
                client.validate()?;
                clients.push(client);
            }
            let mut workspaces = Vec::new();
            for screen in 0..startup::MAX_SCREENS {
                if let Some(value) = values.get(&format!("Screen{screen}_ActiveWorkspace")) {
                    while workspaces.len() <= screen {
                        workspaces.push(0);
                    }
                    workspaces[screen] = value.parse().map_err(other)?;
                }
            }
            let mut legacy = Vec::new();
            let count = values
                .get("LegacyCount")
                .map(|v| v.parse::<usize>().map_err(other))
                .transpose()?
                .unwrap_or(0);
            if clients.len() + count > startup::MAX_STARTUP_CLIENTS {
                return Err(invalid("Imported legacy count budget"));
            }
            for index in 0..count {
                let get = |key: &str| {
                    values
                        .get(&format!("Legacy{index}_{key}"))
                        .ok_or_else(|| invalid("Imported legacy metadata missing"))
                };
                legacy.push(LegacyRecord {
                    leader: 0,
                    screen: get("Screen")?.parse().map_err(other)?,
                    command: startup::escaped_list(get("Command")?, ',')?
                        .into_iter()
                        .map(|s| s.replace("\\,", ","))
                        .collect(),
                    machine: startup::scalar(get("ClientMachine")?)?,
                    instance: String::new(),
                    class: String::new(),
                });
            }
            let preview = if !name.contains('/') && name != "." && name != ".." {
                previews.and_then(|directory| {
                    let file = OpenOptions::new()
                        .read(true)
                        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
                        .open(directory.join(format!("{name}.png")))
                        .ok()?;
                    if !file.metadata().ok()?.is_file() {
                        return None;
                    }
                    let mut bytes = Vec::new();
                    file.take(MAX_PREVIEW_BYTES as u64 + 1)
                        .read_to_end(&mut bytes)
                        .ok()?;
                    valid_preview(&bytes).then_some(bytes)
                })
            } else {
                None
            };
            let session = SavedSession {
                name: name.into(),
                revision: 0,
                last_access: values
                    .get("LastAccess")
                    .map(|v| v.parse().map_err(other))
                    .transpose()?
                    .unwrap_or(0),
                clients,
                legacy,
                workspaces,
                preview,
                wm_layout: None,
            };
            session.validate()?;
            imported.push(session);
        }
        if imported.is_empty() {
            return Ok(0);
        }
        if catalog.sessions.len() + imported.len() > MAX_SAVED_SESSIONS {
            return Err(invalid("Imported session count budget"));
        }
        let backup_name = format!("import-{}.keyfile", catalog.revision);
        if let Some(existing) = self.read(&backup_name)? {
            if existing != raw.as_bytes() {
                return Err(invalid(
                    "A different preserved import already occupies this revision",
                ));
            }
        } else {
            let mut original = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(O_NOFOLLOW)
                .open(self.anchored(&backup_name))?;
            original.write_all(raw.as_bytes())?;
            original.sync_all()?;
            self.directory.sync_all()?;
        }
        for mut session in imported.iter().cloned() {
            catalog.revision = catalog
                .revision
                .checked_add(1)
                .ok_or_else(|| invalid("Session revision exhausted"))?;
            session.revision = catalog.revision;
            catalog.sessions.push(session);
        }
        self.replace(&catalog)?;
        Ok(imported.len())
    }
}

pub fn session_timestamp() -> io::Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(other)
}

pub fn snapshot_workspaces(display: &str) -> io::Result<Vec<u32>> {
    use crate::x11::*;
    let mut connection = X11Connection::connect(
        X11Display::parse(display).map_err(other)?,
        crate::toolkit_init::xauthority_cookie(display).as_ref(),
        Duration::from_millis(100),
    )
    .map_err(other)?;
    let roots = connection
        .setup()
        .screens
        .iter()
        .map(|s| s.root)
        .collect::<Vec<_>>();
    if roots.len() > startup::MAX_SCREENS {
        return Err(invalid("Workspace screen budget"));
    }
    let atom = connection
        .intern_atom(
            &X11AtomName::new(b"_NET_CURRENT_DESKTOP".to_vec()).map_err(other)?,
            false,
        )
        .map_err(other)?
        .ok_or_else(|| invalid("Workspace atom"))?;
    let cardinal = connection
        .intern_atom(
            &X11AtomName::new(b"CARDINAL".to_vec()).map_err(other)?,
            false,
        )
        .map_err(other)?
        .ok_or_else(|| invalid("Cardinal atom"))?;
    let mut result = Vec::new();
    for root in roots {
        let peer = connection.peer_window(root).map_err(other)?;
        let property = connection
            .get_property(peer, atom, Some(cardinal), 0, 1, false)
            .map_err(other)?;
        let workspace = match property.data {
            None => 0,
            Some(data)
                if property.property_type == Some(cardinal)
                    && property.bytes_after == 0
                    && data.format() == 32
                    && data.encoded().len() == 4 =>
            {
                u32::from_le_bytes(data.encoded().try_into().unwrap())
            }
            _ => return Err(invalid("Workspace property bounds")),
        };
        if workspace >= crate::workspaces::MAX_WORKSPACES {
            return Err(invalid("Workspace index bound"));
        }
        result.push(workspace);
    }
    Ok(result)
}
