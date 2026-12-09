//! Module: hexface.apps.accessibility_settings
//! Purpose: Expose named keyboard accessibility controls with observed server feedback.
//! Created: 2026-12-07
//! Architecture: A dedicated worker owns Xfconf and XKB clients; explicit reload preserves dirty
//! drafts. Locked/stale/missing backends disable publication and report available actions.
use super::*;
use hex_toolkit::keyboard_accessibility::{
    self as policy, AccessibilityControl, AccessibilityPreferences, BOOL_FIELDS, NUMBER_FIELDS,
};
use hex_toolkit::xfconf::{XfconfChannel, XfconfValue as V};
use hex_toolkit::{CheckButton, Entry};
use std::sync::mpsc;
const POLL_MS: u64 = 100;
enum Request {
    Load,
    Save(BTreeMap<String, V>, BTreeMap<String, V>),
}
struct View {
    values: BTreeMap<String, V>,
    observed: String,
    locked: bool,
    owner: String,
}
fn load(
    channel: &mut XfconfChannel,
    control: &mut AccessibilityControl,
) -> std::result::Result<View, String> {
    channel.refresh().map_err(|e| e.to_string())?;
    let mut locked = false;
    for (key, _) in BOOL_FIELDS {
        locked |= channel.is_locked(key).map_err(|e| e.to_string())?;
    }
    for (key, _, _) in NUMBER_FIELDS {
        locked |= channel.is_locked(key).map_err(|e| e.to_string())?;
    }
    let mut bus = hex_toolkit::desktop_bus::DesktopBusConnection::connect_session()
        .map_err(|e| e.to_string())?;
    let owner = if bus
        .get_name_owner(hex_toolkit::desktop_settings::SETTINGS_POLICY_NAME)
        .is_ok()
    {
        "Hexface native settings"
    } else if bus
        .get_name_owner(hex_toolkit::desktop_settings::XFSETTINGS_NAME)
        .is_ok()
    {
        "Retained settings service"
    } else {
        "No settings service is active; saved changes will apply when one starts"
    };
    Ok(View {
        values: policy::owned(channel.cached_properties()),
        observed: control.snapshot().map_err(|e| e.to_string())?.description(),
        locked,
        owner: owner.into(),
    })
}

impl App {
    pub(super) fn accessibility_settings(self: &Rc<Self>) -> Result<()> {
        let root = column();
        let status = Label::new("Loading keyboard accessibility…");
        status.set_line_wrap(true)?;
        status.widget().set_name(Some("accessibility-status"))?;
        add(&root, OwnedWidget::new(status.clone()), false)?;
        let mut toggles = Vec::new();
        let mut numbers = Vec::new();
        for (path, label) in BOOL_FIELDS {
            let field = CheckButton::new(settings_access::text(label));
            field
                .widget()
                .set_name(Some(&format!("accessibility{}", path.replace('/', "-"))))?;
            settings_access::name(&field.widget(), &settings_access::text(label))?;
            add(&root, OwnedWidget::new(field.clone()), false)?;
            toggles.push((path.to_string(), field));
        }
        for (path, label, default) in NUMBER_FIELDS {
            let field = Entry::new(&default.to_string())?;
            field
                .widget()
                .set_name(Some(&format!("accessibility{}", path.replace('/', "-"))))?;
            settings_access::name(&field.widget(), &settings_access::text(label))?;
            let caption = Label::new(settings_access::text(label));
            caption.set_line_wrap(true)?;
            add(&root, OwnedWidget::new(caption), false)?;
            add(&root, OwnedWidget::new(field.clone()), false)?;
            numbers.push((path.to_string(), field));
        }
        let apply = Button::new(settings_access::text("Apply"));
        apply.widget().set_name(Some("accessibility-apply"))?;
        apply.widget().set_sensitive(false)?;
        let reload = Button::new(settings_access::text("Reload"));
        reload.widget().set_name(Some("accessibility-reload"))?;
        add(&root, OwnedWidget::new(apply.clone()), false)?;
        add(&root, OwnedWidget::new(reload.clone()), false)?;
        let window = self.dialog(
            &format!("Keyboard Accessibility — {DESKTOP_SESSION_NAME}"),
            &root,
        )?;
        let (send, receive) = mpsc::sync_channel::<Request>(4);
        let (updates, results) = mpsc::channel::<std::result::Result<View, String>>();
        let display = self.display.get_name().to_string();
        std::thread::spawn(move || {
            let mut channel = None::<XfconfChannel>;
            let mut control = None::<AccessibilityControl>;
            while let Ok(request) = receive.recv() {
                let result = (|| {
                    if channel.is_none() {
                        channel = Some(
                            XfconfChannel::connect_session("accessibility")
                                .map_err(|e| e.to_string())?,
                        );
                    }
                    if control.is_none() {
                        control = Some(
                            AccessibilityControl::connect(&display).map_err(|e| e.to_string())?,
                        );
                    }
                    let c = channel.as_mut().unwrap();
                    let k = control.as_mut().unwrap();
                    if let Request::Save(expected, values) = request {
                        policy::save(c, &expected, &values).map_err(|e| e.to_string())?;
                    }
                    load(c, k)
                })();
                if result.is_err() {
                    channel = None;
                    control = None;
                }
                if updates.send(result).is_err() {
                    break;
                }
            }
        });
        let observed = Rc::new(RefCell::new(None::<BTreeMap<String, V>>));
        let (sender, original, fields, entries, notice, button) = (
            send.clone(),
            observed.clone(),
            toggles.clone(),
            numbers.clone(),
            status.clone(),
            apply.clone(),
        );
        apply.connect_clicked(move |_| {
            let result = (|| -> Result<()> {
                let expected = original
                    .borrow()
                    .clone()
                    .ok_or("Reload accessibility preferences first")?;
                let mut next = BTreeMap::new();
                for (key, field) in &fields {
                    next.insert(key.clone(), V::Bool(field.is_active()));
                }
                for (key, field) in &entries {
                    next.insert(
                        key.clone(),
                        V::I32(
                            field
                                .get_text()?
                                .parse::<i32>()
                                .map_err(|_| format!("Enter an integer for {key}"))?,
                        ),
                    );
                }
                AccessibilityPreferences::from_values(&next)?;
                sender.try_send(Request::Save(expected, next))?;
                button.widget().set_sensitive(false)?;
                notice.set_text("Saving keyboard accessibility…")?;
                Ok(())
            })();
            if let Err(e) = result {
                let _ = notice.set_text(e.to_string());
            }
        })?;
        let sender = send.clone();
        reload.connect_clicked(move |_| {
            let _ = sender.try_send(Request::Load);
        })?;
        let weak = window.downgrade();
        self.session_application.main_loop().timeout_add(POLL_MS,move||{
            if weak.upgrade().is_none_or(|w|closed_window(&w)){return false}
            while let Ok(result)=results.try_recv(){match result {
                Ok(view)=>{for (key,field) in &toggles {let _=field.set_active(matches!(view.values.get(key),Some(V::Bool(true))));}for (key,field) in &numbers {let default=NUMBER_FIELDS.iter().find(|(p,_,_)|*p==key).unwrap().2;let value=match view.values.get(key){Some(V::I32(n))=>*n,_=>default};let _=field.set_text(&value.to_string());}*observed.borrow_mut()=Some(view.values);let _=apply.widget().set_sensitive(!view.locked);let _=status.set_text(format!("{}\nCurrent keyboard state: {}{}",view.owner,view.observed,if view.locked{"\nPreferences are locked by policy."}else{"\nApply saves preferences; Reload also updates the observed server state. Slow and bounce delays compose in the XKB server."}));},
                Err(e)=>{let _=status.set_text(format!("Keyboard accessibility unavailable: {e}. Reload to reconnect."));let _=apply.widget().set_sensitive(false);},
            }}true
        })?;
        send.try_send(Request::Load)?;
        Ok(())
    }
}
