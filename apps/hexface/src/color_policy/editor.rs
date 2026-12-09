//! Module: hexface.color_policy.editor
//! Purpose: Provide stale-checked color settings observations and mutations for native controls.
//! Created: 2026-12-08
//! Architecture: One worker uses the installed native APIs and private catalog. UI snapshots
//! separate saved intent, admitted assets, active policy and verified presentation from guesses.
use super::*;
use crate::x11::{X11Connection, X11Display};
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
#[derive(Clone, Debug)]
pub struct ColorObservation {
    pub catalog: Catalog,
    pub outputs: Vec<LiveOutput>,
    pub profiles: Vec<Value>,
    pub active: Value,
    pub presentation: Value,
    pub participants: Value,
    pub writable: bool,
    pub owner: Option<String>,
}
impl ColorObservation {
    pub fn details(&self, connector: Option<&str>, profile: Option<u32>) -> Value {
        let output = connector.and_then(|name| self.outputs.iter().find(|o| o.name == name));
        let device = output
            .and_then(|o| self.catalog.resolve_device(&self.outputs, o).ok().flatten())
            .and_then(|id| self.catalog.devices.iter().find(|d| d.id == id));
        json!({"output":output.map(|o|json!({"name":o.name,"id":o.id,"scale":[o.scale.numerator(),o.scale.denominator()],"edid":o.identity.edid})),"saved_device":device.map(|d|json!({"enabled":d.enabled,"profiles":d.profiles,"default":d.default,"calibration":d.calibration.name()})),"selected_profile":profile.and_then(|id|self.profiles.iter().find(|p|p["id"]==id)),"active":self.active,"presentation":self.presentation,"owner":self.owner,"writable":self.writable,"external_application_awareness":"Unknown; published metadata alone does not prove application color management"})
    }
}
#[derive(Clone, Debug)]
pub enum ColorEdit {
    Import(PathBuf),
    Assign {
        output: String,
        profile: u32,
        default: bool,
    },
    Remove {
        output: String,
        profile: u32,
    },
    DeleteProfile(u32),
    Reset(String),
    Apply {
        output: String,
        enabled: bool,
        calibration: CalibrationMode,
        renderer: FinalBackend,
        external_metadata: bool,
    },
}
pub struct ColorEditor {
    pub store: ColorStore,
    display: String,
    config: PathBuf,
}
impl ColorEditor {
    pub fn new(display: &str, config: &Path) -> io::Result<Self> {
        let config = crate::display_scaling::policy_path(config).map_err(io::Error::other)?;
        Ok(Self {
            store: ColorStore::for_config(&config),
            display: display.into(),
            config,
        })
    }
    fn outputs(&self) -> io::Result<Vec<LiveOutput>> {
        let mut x = X11Connection::connect(
            X11Display::parse(&self.display).map_err(io::Error::other)?,
            crate::toolkit_init::xauthority_cookie(&self.display).as_ref(),
            TIMEOUT,
        )
        .map_err(io::Error::other)?;
        let mut randr = crate::display_modes::Randr::connect(&self.display)?;
        native::discover(&mut x, &mut randr)
    }
    pub fn observe(&self) -> io::Result<ColorObservation> {
        let catalog = self.store.load()?;
        let outputs = self.outputs()?;
        let mut client = ColorClient::connect(&self.display, "color-settings-observer")?;
        let owner = client.configuration()?;
        let writable = owner
            .as_deref()
            .is_none_or(|p| p == self.config.to_string_lossy());
        let active = match client.refresh() {
            Ok(_) => client
                .current
                .as_ref()
                .map(|s| s.summary())
                .unwrap_or(Value::Null),
            Err(e) => json!({"error":e.to_string()}),
        };
        let presentation = client
            .presentation()
            .unwrap_or_else(|e| json!({"state":"invalid-receipt","error":e.to_string()}));
        let participants = client
            .participants()
            .unwrap_or_else(|e| json!({"error":e.to_string()}));
        let profiles=catalog.profiles.iter().map(|p|match self.store.load_profile(p){Ok(profile)=>json!({"id":p.id,"label":p.label,"bytes":p.bytes,"capabilities":profile.capabilities()}),Err(e)=>json!({"id":p.id,"label":p.label,"bytes":p.bytes,"error":e.to_string()})}).collect();
        Ok(ColorObservation {
            catalog,
            outputs,
            profiles,
            active,
            presentation,
            participants,
            writable,
            owner,
        })
    }
    fn check_asset_directory(&self) -> io::Result<()> {
        match fs::symlink_metadata(&self.store.assets) {
            Ok(m) if !m.is_dir() || m.file_type().is_symlink() => {
                Err(invalid("Profile copies directory is not a real directory"))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
            _ => Ok(()),
        }
    }
    pub fn apply(&self, before: &ColorObservation, action: &ColorEdit) -> io::Result<Option<u32>> {
        let mut client = ColorClient::connect(&self.display, "color-settings-command")?;
        if client
            .configuration()?
            .as_deref()
            .is_some_and(|p| p != self.config.to_string_lossy())
        {
            return Err(invalid(
                "Another configuration owns color policy; no settings changed",
            ));
        }
        let live = self.outputs()?;
        let connector = match action {
            ColorEdit::Assign { output, .. }
            | ColorEdit::Remove { output, .. }
            | ColorEdit::Apply { output, .. }
            | ColorEdit::Reset(output) => Some(output.as_str()),
            _ => None,
        };
        if let Some(name) = connector {
            let old = before
                .outputs
                .iter()
                .find(|o| o.name == name)
                .ok_or_else(|| invalid("Choose an active output"))?;
            let now = live
                .iter()
                .find(|o| o.name == name)
                .ok_or_else(|| invalid("Output disconnected; Reload before retrying"))?;
            if old != now {
                return Err(invalid(
                    "Output identity, geometry or scale changed; Reload before retrying",
                ));
            }
        }
        if let ColorEdit::Import(source) = action {
            let label = source
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| invalid("Choose an ICC file"))?;
            return self
                .store
                .import_checked(source, label, Some(&before.catalog))
                .map(Some);
        }
        self.store.edit(|catalog| {
            if *catalog != before.catalog {
                return Err(invalid("Color settings changed; Reload before retrying"));
            }
            match action {
                ColorEdit::DeleteProfile(id) => {
                    self.check_asset_directory()?;
                    if catalog.devices.iter().any(|d| d.profiles.contains(id)) {
                        return Err(invalid(
                            "Remove this profile from every saved device before deleting it",
                        ));
                    }
                    let index = catalog
                        .profiles
                        .iter()
                        .position(|p| p.id == *id)
                        .ok_or_else(|| invalid("Profile was already deleted; Reload"))?;
                    catalog.profiles.remove(index);
                }
                ColorEdit::Assign {
                    output,
                    profile,
                    default,
                } => {
                    let record = catalog
                        .profiles
                        .iter()
                        .find(|p| p.id == *profile)
                        .ok_or_else(|| invalid("Unknown profile"))?;
                    self.store.load_profile(record)?;
                    let device = catalog.device_for_edit(&live, output)?;
                    catalog.assign(device, *profile, *default)?;
                }
                ColorEdit::Remove { output, profile } => {
                    let device = catalog.device_for_edit(&live, output)?;
                    catalog.remove_assignment(device, *profile)?;
                }
                ColorEdit::Reset(output) => {
                    let device = catalog.device_for_edit(&live, output)?;
                    catalog.reset(device)?;
                }
                ColorEdit::Apply {
                    output,
                    enabled,
                    calibration,
                    renderer,
                    external_metadata,
                } => {
                    let id = catalog.device_for_edit(&live, output)?;
                    let device = catalog.devices.iter_mut().find(|d| d.id == id).unwrap();
                    device.enabled = *enabled;
                    device.calibration = *calibration;
                    catalog.renderer = *renderer;
                    catalog.external_metadata = *external_metadata;
                }
                ColorEdit::Import(_) => unreachable!(),
            }
            Ok(())
        })?;
        if let ColorEdit::DeleteProfile(id) = action {
            self.check_asset_directory().map_err(|e| {
                invalid(format!(
                    "Profile removed from catalog; copy cleanup failed: {e}"
                ))
            })?;
            match fs::remove_file(self.store.profile_path(*id)) {
                Ok(()) => fs::File::open(&self.store.assets)?.sync_all()?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => {
                    return Err(invalid(format!(
                        "Profile removed from catalog; private copy could not be deleted: {e}"
                    )));
                }
            }
        }
        Ok(None)
    }
}
