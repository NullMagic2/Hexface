//! A private activation root per managed session. Generations are prepared
//! off-line. Only a single rename of "current" changes the selected provider.
use super::*;
use std::{
    env,
    fs::{self, File},
    io::Write,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};
const NAME: &str = "org.xfce.Xfconf";
const DBUS: &str = "org.freedesktop.DBus";
const SERVICES: &str = "share/dbus-1/services";
const UNIT: &str = "config/systemd/user/hexface-xfconf.service";
unsafe extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
    fn geteuid() -> u32;
}
fn lock(prefix: &Path) -> io::Result<File> {
    if !prefix.is_absolute() {
        return Err(invalid("absolute profile prefix required"));
    }
    crate::utils::files::mkdir_hierarchy(prefix, 0o700)?;
    let meta = fs::symlink_metadata(prefix)?;
    // SAFETY: geteuid has no preconditions.
    if !meta.is_dir() || meta.uid() != unsafe { geteuid() } || meta.mode() & 0o077 != 0 {
        return Err(invalid("use a private, owned profile directory (0700)"));
    }
    let dir = File::open(prefix)?;
    // SAFETY: LOCK_EX | LOCK_NB on this owned directory descriptor until drop.
    if unsafe { flock(dir.as_raw_fd(), 2 | 4) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(dir)
}
fn generation(path: &Path) -> io::Result<&Path> {
    let name = path.to_str().ok_or_else(|| invalid("profile generation"))?;
    if !name
        .strip_prefix("provider-")
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(invalid("foreign profile link"));
    }
    Ok(path)
}
fn current(root: &Path) -> io::Result<PathBuf> {
    let id = fs::read_link(root.join("current"))?;
    generation(&id)?;
    if !fs::symlink_metadata(root.join(&id))?.is_dir() {
        return Err(invalid("invalid provider directory"));
    }
    Ok(id)
}
fn executable(path: &Path) -> io::Result<String> {
    let path = path.canonicalize()?;
    let meta = path.metadata()?;
    let text = path
        .to_str()
        .ok_or_else(|| invalid("provider executable path"))?;
    if !meta.is_file()
        || meta.permissions().mode() & 0o111 == 0
        || text.contains(['\n', '\r', '"', '\\', '%', '$', '\t'])
    {
        return Err(invalid("unsupported provider executable"));
    }
    Ok(text.into())
}
fn metadata(program: &str, unit: bool) -> (String, String) {
    let mut service = format!("[D-BUS Service]\nName={NAME}\nExec=\"{program}\"\n");
    if unit {
        service.push_str("SystemdService=hexface-xfconf.service\n")
    }
    let unit = format!(
        "[Unit]\nDescription=Managed Hexface settings\n[Service]\nType=dbus\nBusName={NAME}\nExecStart=\"{program}\"\n"
    );
    (service, unit)
}
fn config(directory: &Path) -> io::Result<String> {
    let path = directory.join(SERVICES);
    let path = path
        .to_str()
        .filter(|s| !s.contains(['\n', '\r']))
        .ok_or_else(|| invalid("activation path"))?
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    Ok(format!(
        r#"<busconfig>
 <type>session</type>
 <listen>unix:tmpdir=/tmp</listen>
 <auth>EXTERNAL</auth>
 <servicedir>{path}</servicedir>
 <policy context="default">
  <allow own="*"/>
  <allow send_destination="*"/>
  <allow receive_sender="*"/>
 </policy>
</busconfig>
"#
    ))
}
fn write(path: PathBuf, data: &str) -> io::Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(data.as_bytes())?;
    file.sync_all()
}
fn validate(dir: &Path) -> io::Result<String> {
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Err(invalid("invalid provider directory"));
    }
    let bin = fs::read_to_string(dir.join("executable"))?;
    let program = executable(Path::new(&bin))?;
    let unit = dir.join(UNIT);
    let enabled = dir.join("user-unit").try_exists()?;
    let (service, expected) = metadata(&program, enabled);
    let services = dir.join(SERVICES);
    if program != bin
        || fs::read_dir(&services)?.count() != 1
        || fs::read_to_string(services.join(format!("{NAME}.service")))? != service
        || unit.try_exists()? != enabled
        || enabled && fs::read_to_string(unit)? != expected
        || fs::read_to_string(dir.join("session.conf"))? != config(dir)?
    {
        return Err(invalid("inconsistent activation metadata"));
    }
    Ok(program)
}
fn publish(root: &Path, id: &Path) -> io::Result<()> {
    let dir = root.join(generation(id)?);
    validate(&dir)?;
    let tmp = root.join(format!(".next-{}", serial()?));
    symlink(id, &tmp)?;
    if let Err(e) = fs::rename(&tmp, root.join("current")) {
        let _ = fs::remove_file(tmp);
        return Err(e);
    }
    File::open(root)?.sync_all()
}
fn serial() -> io::Result<u128> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos())
}
fn select(root: &Path, bin: &Path, unit: bool) -> io::Result<()> {
    let program = executable(bin)?;
    let previous = match fs::symlink_metadata(root.join("current")) {
        Ok(_) => {
            let id = current(root)?;
            validate(&root.join(&id))?;
            Some(id)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    crate::config::XmlStore::from_env()?.preflight()?;
    let id = PathBuf::from(format!("provider-{}", serial()?));
    let dir = root.join(&id);
    fs::create_dir(&dir)?;
    if let Some(previous) = previous {
        symlink(previous, dir.join("previous"))?
    }
    let (service, user) = metadata(&program, unit);
    fs::create_dir_all(dir.join(SERVICES))?;
    write(dir.join(SERVICES).join(format!("{NAME}.service")), &service)?;
    if unit {
        let path = dir.join(UNIT);
        fs::create_dir_all(path.parent().unwrap())?;
        write(path, &user)?;
        write(dir.join("user-unit"), "")?;
    }
    write(dir.join("executable"), &program)?;
    write(dir.join("session.conf"), &config(&dir)?)?;
    File::open(&dir)?.sync_all()?;
    publish(root, &id)
}
fn daemon(bus: &mut Bus, member: &str, args: Vec<B>) -> io::Result<Vec<B>> {
    let reply = bus
        .call_timeout(
            DBUS,
            "/org/freedesktop/DBus",
            DBUS,
            member,
            args,
            Duration::from_secs(5),
        )
        .map_err(|e| io::Error::other(e.to_string()))?;
    if reply.kind != BusMessageKind::MethodReturn || reply.sender.as_deref() != Some(DBUS) {
        return Err(io::Error::other(format!(
            "{member} failed: {:?}",
            reply.error_name
        )));
    }
    Ok(reply.body)
}
/// Only the managed runner activates. Verification on other buses is read-only.
fn verify(program: &str, activate: bool) -> io::Result<()> {
    let mut bus = Bus::connect_session().map_err(|e| io::Error::other(e.to_string()))?;
    if activate && owner(&mut bus, NAME)?.is_none() {
        daemon(
            &mut bus,
            "StartServiceByName",
            vec![B::String(NAME.into()), B::U32(0)],
        )?;
    }
    let id = owner(&mut bus, NAME)?.ok_or(io::ErrorKind::NotFound)?;
    let reply = daemon(
        &mut bus,
        "GetConnectionUnixProcessID",
        vec![B::String(id.clone())],
    )?;
    let [B::U32(pid)] = reply.as_slice() else {
        return Err(invalid("missing provider PID"));
    };
    let actual = fs::metadata(format!("/proc/{pid}/exe"))?;
    let expected = fs::metadata(program)?;
    if (actual.dev(), actual.ino()) != (expected.dev(), expected.ino()) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "another provider owns Xfconf",
        ));
    }
    check(&mut bus, NAME, &id)
}
fn run(dir: &Path, args: &[String]) -> io::Result<()> {
    validate(dir)?;
    crate::config::XmlStore::from_env()?.preflight()?;
    let status = Command::new("dbus-run-session")
        .arg(format!(
            "--config-file={}",
            dir.join("session.conf").display()
        ))
        .arg("--")
        .arg(env::current_exe()?)
        .arg("--profile")
        .arg(dir)
        .arg("launch")
        .args(args)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "managed session ended with {status}"
        )))
    }
}
pub fn command(prefix: &Path, args: &[String]) -> io::Result<()> {
    let Some((op, rest)) = args.split_first() else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    if op == "launch" && !rest.is_empty() {
        let bin = validate(prefix)?;
        verify(&bin, true)?;
        use std::os::unix::process::CommandExt;
        return Err(Command::new(&rest[0]).args(&rest[1..]).exec());
    }
    if op == "verify" && rest.is_empty() {
        let root = prefix.canonicalize()?;
        return verify(&validate(&root.join(current(&root)?))?, false);
    }
    let _lock = lock(prefix)?;
    let root = prefix.canonicalize()?;
    let unit = rest.last().is_some_and(|v| v == "--user-unit");
    match op.as_str() {
        "select-core" if rest.len() == usize::from(unit) => {
            select(&root, &env::current_exe()?, unit)
        }
        "select-xfce" if rest.len() == 1 + usize::from(unit) => {
            select(&root, Path::new(&rest[0]), unit)
        }
        "rollback" if rest.is_empty() => publish(
            &root,
            &fs::read_link(root.join(current(&root)?).join("previous"))?,
        ),
        "run" if !rest.is_empty() => run(&root.join(current(&root)?), rest),
        _ => Err(io::ErrorKind::InvalidInput.into()),
    }
}
