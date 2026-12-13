//! Recheck capability, owner and delay at action time. Never execute a
//! configured command line in the locker.
use super::*;
use hexface_core::utils::kiosk::{KIOSK_DIRECTORY, KioskPolicy, PolicyIdentity};
const DM: &str = "org.freedesktop.DisplayManager";
const SEAT: &str = "org.freedesktop.DisplayManager.Seat";
fn greeter(dispatch: bool) -> io::Result<()> {
    let path = std::env::var("XDG_SEAT_PATH").map_err(other)?;
    if !path.starts_with("/org/freedesktop/DisplayManager/Seat") {
        return Err(invalid("display manager seat"));
    }
    let mut bus = Bus::connect_system().map_err(other)?;
    let id = require(&mut bus, DM)?;
    let props = get_all(&mut bus, &id, &path, SEAT)?;
    if !matches!(dict(&props)?.get("CanSwitch"), Some(B::Bool(true))) {
        return Err(other("switching disabled"));
    }
    check(&mut bus, DM, &id)?;
    if dispatch {
        call(&mut bus, &id, &path, SEAT, "SwitchToGreeter", vec![])?;
    }
    Ok(())
}
#[derive(Default)]
struct Options {
    status: bool,
    keyboard: bool,
    displayed: bool,
    switch: bool,
    logout: bool,
}
fn read(elapsed: Duration) -> io::Result<Options> {
    use XfconfValue as V;
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").map_err(other)?;
    let p = Profile::read(&address).map_err(other)?;
    let yes = |k: &str, default| match p.screensaver.get(k) {
        None => default,
        Some(V::Bool(v)) => *v,
        _ => false,
    };
    let mut o = Options {
        status: yes("/lock/status-messages/enabled", false),
        keyboard: yes("/lock/embedded-keyboard/enabled", false),
        displayed: yes("/lock/embedded-keyboard/displayed", false),
        ..Default::default()
    };
    let Ok(identity) = PolicyIdentity::current() else {
        return Ok(o);
    };
    let Ok(policy) = KioskPolicy::load(std::path::Path::new(KIOSK_DIRECTORY), "xfce4-session")
    else {
        return Ok(o);
    };
    let allowed = |key| policy.allows(key, &identity.user, &identity.groups);
    o.switch = yes("/lock/user-switching/enabled", true)
        && allowed("SwitchUser")
        && greeter(false).is_ok();
    let delay = match p.screensaver.get("/lock/logout/delay") {
        None => 120,
        Some(V::U32(n)) => *n,
        Some(V::I32(n)) if *n >= 0 => *n as u32,
        _ => return Ok(o),
    };
    if yes("/lock/logout/enabled", false)
        && allowed("Shutdown")
        && elapsed.as_secs() >= delay as u64 * 60
        && matches!(p.screensaver.get("/lock/logout/command"),Some(V::String(s)) if matches!(s.as_str(),"xfce4-session-logout --logout"|"hexface-session-logout --logout"))
    {
        let mut bus = Bus::connect_address(&address).map_err(other)?;
        o.logout = require(&mut bus, SESSION.service).is_ok();
    }
    Ok(o)
}
pub(super) fn perform(logout: bool, elapsed: Duration) -> io::Result<()> {
    let o = read(elapsed)?;
    if !logout && o.switch {
        return greeter(true);
    }
    if logout && o.logout {
        let mut bus =
            Bus::connect_address(&std::env::var("DBUS_SESSION_BUS_ADDRESS").map_err(other)?)
                .map_err(other)?;
        let id = require(&mut bus, SESSION.service)?;
        call(
            &mut bus,
            &id,
            SESSION.path,
            SESSION.interface,
            "Logout",
            vec![B::Bool(false), B::Bool(false)],
        )?;
        return Ok(());
    }
    Err(other("session action denied"))
}
pub(super) fn refresh(p: &mut Prompt, elapsed: Duration) -> bool {
    let o = read(elapsed).unwrap_or_default();
    apply(p, o)
}
fn apply(p: &mut Prompt, o: Options) -> bool {
    if (o.keyboard, o.displayed, o.logout, o.switch, o.status)
        == (
            p.keyboard_allowed,
            p.keyboard_displayed,
            p.logout,
            p.switch,
            p.allow_status,
        )
    {
        return false;
    }
    if !p.keyboard_allowed || p.keyboard_displayed != o.displayed {
        p.keyboard = o.displayed
    }
    p.allow_status = o.status;
    if !o.status {
        p.status.clear()
    }
    p.keyboard_displayed = o.displayed;
    p.keyboard_allowed = o.keyboard;
    p.keyboard &= o.keyboard;
    p.logout = o.logout;
    p.switch = o.switch;
    p.confirm = false;
    p.index = 0;
    p.visible
}

#[test]
fn accessibility_changes() {
    let mut p = Prompt {
        visible: true,
        ..Default::default()
    };
    for displayed in [true, false, true] {
        assert!(apply(
            &mut p,
            Options {
                keyboard: true,
                displayed,
                ..Default::default()
            }
        ));
        assert_eq!(p.keyboard, displayed);
    }
    assert!(apply(
        &mut p,
        Options {
            status: true,
            ..Default::default()
        }
    ));
    assert!(p.allow_status);
    p.status = "Optional text".into();
    assert!(apply(&mut p, Options::default()));
    assert!(p.status.is_empty() && !p.allow_status);
    assert!(!p.keyboard && !p.switch && !p.logout);
}
