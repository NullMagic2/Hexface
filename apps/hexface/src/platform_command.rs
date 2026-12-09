//! Module: hexface.platform_command
//! Purpose: Bound installed operating-system configuration endpoints without shell evaluation.
//! Created: 2026-12-07
//! Architecture: Private files prevent pipe deadlock; deadlines, output bounds and RAII reap
//! subprocesses. Callers supply explicit executable paths, argv and optional file-backed stdin.
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
const TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(10);
const OUTPUT_LIMIT: u64 = 1024 * 1024;
static NEXT: AtomicU64 = AtomicU64::new(0);
fn invalid(s: &str) -> io::Error {
    io::Error::other(s)
}
pub(crate) struct Scratch(pub(crate) PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct EndpointProcess(std::process::Child);

impl Drop for EndpointProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Scratch {
    pub(crate) fn new() -> io::Result<Self> {
        let dir = std::env::temp_dir().join(format!(
            "hexface-endpoint-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_nanos()
        ));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(Self(dir))
    }
}

pub(crate) fn run(command: &mut Command) -> io::Result<String> {
    let scratch = Scratch::new()?;
    let file = |name: &str| {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(scratch.0.join(name))
    };
    let mut out = file("out")?;
    let mut err = file("err")?;
    let mut child = EndpointProcess(
        command
            .stdout(Stdio::from(out.try_clone()?))
            .stderr(Stdio::from(err.try_clone()?))
            .spawn()?,
    );
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.0.try_wait()? {
            break status;
        }
        if start.elapsed() >= TIMEOUT
            || out.metadata()?.len() > OUTPUT_LIMIT
            || err.metadata()?.len() > OUTPUT_LIMIT
        {
            let _ = child.0.kill();
            let _ = child.0.wait();
            return Err(invalid("External settings endpoint deadline/output limit"));
        }
        std::thread::sleep(POLL);
    };
    use std::io::{Seek, SeekFrom};
    out.seek(SeekFrom::Start(0))?;
    err.seek(SeekFrom::Start(0))?;
    let mut output = String::new();
    out.take(OUTPUT_LIMIT + 1).read_to_string(&mut output)?;
    let mut error = String::new();
    err.take(OUTPUT_LIMIT + 1).read_to_string(&mut error)?;
    if output.len() as u64 > OUTPUT_LIMIT || error.len() as u64 > OUTPUT_LIMIT {
        return Err(invalid("External settings response limit"));
    }
    if !status.success() {
        return Err(io::Error::other(format!(
            "External settings endpoint: {}",
            error.trim()
        )));
    }
    Ok(output)
}
