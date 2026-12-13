//! A cancellable, read-only GIO folder provider. Remote names are never local paths.
use super::*;
use crate::volumes::bad;
use std::{
    io::Read,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
#[derive(Debug, Clone)]
pub struct Folder {
    pub address: String,
    pub entries: Vec<(String, bool)>,
    pub previous: Option<String>,
}
pub fn validate(address: &str) -> io::Result<()> {
    let (scheme, rest) = address
        .split_once("://")
        .ok_or_else(|| bad("Expected a network address"))?;
    let authority = rest.split('/').next().unwrap_or_default();
    if !matches!(
        scheme,
        "smb" | "sftp" | "ftp" | "ftps" | "dav" | "davs" | "afp"
    ) || authority.is_empty()
        || address.len() > 8192
        || address
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '?' | '#' | '\\'))
        || authority
            .split_once('@')
            .is_some_and(|(user, host)| user.contains(':') || host.is_empty() || host.contains('@'))
    {
        return Err(bad(
            "Use a supported network URI without an embedded password",
        ));
    }
    Ok(())
}
fn run(args: &[&str], stop: &AtomicBool) -> io::Result<String> {
    check_running(stop)?;
    let mut child = Command::new("/usr/bin/gio")
        .args(args)
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let read = |mut stream: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut buf = vec![];
            stream
                .by_ref()
                .take(4 * 1024 * 1024 + 1)
                .read_to_end(&mut buf)?;
            if buf.len() > 4 * 1024 * 1024 {
                return Err(bad("Network directory too large"));
            }
            String::from_utf8(buf).map_err(bad)
        })
    };
    let out = read(Box::new(
        child
            .stdout
            .take()
            .ok_or_else(|| bad("No provider output"))?,
    ));
    let errors = read(Box::new(
        child
            .stderr
            .take()
            .ok_or_else(|| bad("No provider diagnostics"))?,
    ));
    let start = Instant::now();
    let status = loop {
        if stop.load(Ordering::Acquire) || start.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            let _ = child.wait();
            check_running(stop)?;
            return Err(bad("Remote provider timed out"));
        }
        if let Some(result) = child.try_wait()? {
            break result;
        }
        std::thread::sleep(Duration::from_millis(30))
    };
    let message = errors.join().map_err(|_| bad("Provider error"))??;
    let data = out.join().map_err(|_| bad("Provider interrupted"))??;
    if !status.success() {
        return Err(bad(if message.is_empty() {
            "Remote provider disconnected".into()
        } else {
            message.trim().chars().take(500).collect::<String>()
        }));
    }
    Ok(data)
}
pub fn parse(address: &str, previous: Option<String>, text: &str) -> io::Result<Folder> {
    validate(address)?;
    let mut entries = vec![];
    for row in text.lines() {
        let mut fields = row.split('\t');
        let uri = fields.next().unwrap_or_default();
        let kind = fields
            .nth(1)
            .ok_or_else(|| bad("Incomplete remote listing"))?;
        validate(uri)?;
        if entries.len() >= 10000 {
            return Err(bad("Remote listing exceeds 10,000 items"));
        }
        entries.push((
            uri.to_owned(),
            matches!(kind, "(directory)" | "(mountable)" | "(shortcut)"),
        ))
    }
    entries.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    Ok(Folder {
        address: address.into(),
        entries,
        previous,
    })
}
pub fn read(
    address: String,
    previous: Option<String>,
    connect: bool,
    stop: &AtomicBool,
) -> io::Result<Folder> {
    validate(&address)?;
    if connect {
        run(&["mount", &address], stop)?;
    }
    let text = run(&["list", "-u", "-l", &address], stop)?;
    check_running(stop)?;
    parse(&address, previous, &text)
}
