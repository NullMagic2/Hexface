//! Coordinate desktop scale edits and monitor hotplug through the installed RandR API.
use crate::desktop_scale_bridge::*;
use crate::display_scaling::*;
use hexface_display::publish::Publisher;
use std::{cell::RefCell, io, path::PathBuf};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
#[derive(Clone, Debug)]
pub enum ScalePolicyCommand {
    Inspect {
        path: PathBuf,
    },
    Reconcile {
        path: PathBuf,
        claim: bool,
    },
    EditScale {
        path: PathBuf,
        name: String,
        scale: Option<crate::ScaleFactor>,
    },
    EditAppearance {
        path: PathBuf,
        original: DesktopScaleBridgeProfile,
        updated: DesktopScaleBridgeProfile,
    },
    SetBridge {
        path: PathBuf,
        enabled: bool,
    },
    Release,
}

#[derive(Clone, Debug)]
pub struct ScalePolicyReport {
    pub configuration: PathBuf,
    pub owner: Option<u32>,
    pub publisher: bool,
    pub revision: u32,
    pub application: Option<OutputScaleApplicationReport>,
    pub bridge_status: Option<String>,
}
struct Owner {
    display: String,
    path: PathBuf,
    _guard: PolicyFileLock,
    revision: u32,
}
thread_local! {static PUBLISHER:RefCell<Option<Owner>>=const{RefCell::new(None)};}
pub trait DisplayPolicy {
    fn desktop_scale_policy(
        &self,
        c: ScalePolicyCommand,
    ) -> impl std::future::Future<Output = Result<ScalePolicyReport>>;
}
impl DisplayPolicy for hextk::GdkNativeDisplay {
    async fn desktop_scale_policy(&self, c: ScalePolicyCommand) -> Result<ScalePolicyReport> {
        operate(self.get_name(), c)
    }
}
pub fn operate(display: &str, command: ScalePolicyCommand) -> Result<ScalePolicyReport> {
    use ScalePolicyCommand::*;
    let p = match &command {
        Inspect { path }
        | Reconcile { path, .. }
        | EditScale { path, .. }
        | EditAppearance { path, .. }
        | SetBridge { path, .. } => policy_path(path)?,
        Release => PUBLISHER
            .with(|s| s.borrow_mut().take().map(|x| x.path))
            .unwrap_or_default(),
    };
    let mut r = ScalePolicyReport {
        configuration: p.clone(),
        owner: None,
        publisher: false,
        revision: 0,
        application: None,
        bridge_status: None,
    };
    if matches!(command, Release) {
        return Ok(r);
    }
    let mut lockpath = policy_lock_path(&p, true).into_os_string();
    lockpath.push(format!(".{}", display.replace('/', "_")));
    let lockpath = PathBuf::from(lockpath);
    let lock = PolicyFileLock::try_acquire(&lockpath)?;
    let own = PUBLISHER.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|o| o.display == display && o.path == p)
    });
    if own || lock.is_none() {
        r.owner = Some(if own { std::process::id() } else { 0 });
    }
    if matches!(command, Inspect { .. }) {
        return Ok(r);
    }
    let _edit = PolicyFileLock::acquire(&policy_lock_path(&p, false))?;
    let mut config = OutputScaleConfig::load(&p)?;
    let profile_path = DesktopScaleBridgeProfile::path_for(&p);
    let mut profile = DesktopScaleBridgeProfile::load(&profile_path)?;
    let watching = matches!(command, Reconcile { .. });
    match command {
        EditScale { name, scale, .. } => {
            config.set(&name, scale)?;
            config.save(&p)?;
        }
        EditAppearance {
            original, updated, ..
        } => {
            if profile != original {
                return Err(io::Error::other("Appearance changed, reopen the editor").into());
            }
            updated.save(&profile_path)?;
            profile = updated;
        }
        SetBridge { enabled, .. } => {
            profile.enabled = enabled;
            profile.save(&profile_path)?;
        }
        Reconcile { claim: false, .. } if !own => return Ok(r),
        _ => {}
    }
    if !own && lock.is_none() {
        return Ok(r);
    }
    let mut native = Publisher::connect(display)?;
    r.application = Some(native.apply(&config)?);
    let outputs = native.outputs()?;
    let names: Vec<_> = outputs.iter().map(|o| o.name.as_str()).collect();
    r.bridge_status = Some(
        match profile.plan(&config, &names, native.screen_count())? {
            DesktopScaleBridgePlan::Disabled => "Scale bridge disabled".to_string(),
            // A single GTK window scale cannot describe these monitors. Keep
            // that scale and publish the shared cursor and font at its density.
            DesktopScaleBridgePlan::Blocked(
                b @ (DesktopScaleBridgeBlocker::MixedScales
                | DesktopScaleBridgeBlocker::FractionalScale),
            ) => match XfceScaleBridge::connect_session()
                .and_then(|mut bridge| bridge.publish_appearance(&profile))
            {
                Ok(result) => format!(
                    "{b}; shared appearance reconciled at existing GTK scale {}",
                    result.gtk_window_scale
                ),
                Err(e) => format!("{b}; {e}"),
            },
            DesktopScaleBridgePlan::Blocked(b) => b.to_string(),
            DesktopScaleBridgePlan::Publish(plan) => {
                match XfceScaleBridge::connect_session().and_then(|mut b| b.publish(&plan)) {
                    Ok(n) => format!("{n} settings updated"),
                    Err(e) => e.to_string(),
                }
            }
        },
    );
    r.publisher = true;
    if watching {
        PUBLISHER.with(|s| {
            let mut s = s.borrow_mut();
            if let Some(guard) = lock {
                *s = Some(Owner {
                    display: display.into(),
                    path: p,
                    _guard: guard,
                    revision: 0,
                });
            }
            if let Some(o) = s.as_mut() {
                o.revision = o.revision.wrapping_add(1);
                r.revision = o.revision;
            }
        });
        r.owner = Some(std::process::id());
    }
    Ok(r)
}
