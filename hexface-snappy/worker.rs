//! Module: hexface.snappy.worker
//! Purpose: Run helper programs with a time limit, private output files and cancellation.
//! Created: 2026-12-22
//! Architecture: Callers are background threads. Every program is waited for, so none is left
//! behind when a window closes; the messages they print are read from files, never a full pipe.
use super::files;
use std::{
    fs::File,
    io::{Error, ErrorKind, Read, Result},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(20);
const MOST_TEXT: u64 = 1024 * 1024;

/// Where a program lives, if it is installed.
pub fn find(program: &str) -> Option<PathBuf> {
    let folders = std::env::var_os("PATH")?;
    std::env::split_paths(&folders)
        .map(|folder| folder.join(program))
        .find(|path| path.is_file())
}

/// Waits for a program, ending it when it is cancelled or takes too long.
pub fn wait(
    child: &mut Child,
    limit: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<ExitStatus> {
    let start = Instant::now();
    let problem = loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if cancelled() => break Error::new(ErrorKind::Interrupted, "Cancelled"),
            Ok(None) if start.elapsed() >= limit => {
                break Error::new(ErrorKind::TimedOut, "Timed out");
            }
            Ok(None) => std::thread::sleep(POLL),
            Err(error) => break error,
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    Err(problem)
}

/// Runs a program to its end and returns what it printed, or the last lines of its complaint.
pub fn run(
    mut command: Command,
    scratch: &Path,
    limit: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<String> {
    let (output, log) = (scratch.join("stdout.log"), scratch.join("stderr.log"));
    let mut child = command
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(File::create(&output)?)
        .stderr(File::create(&log)?)
        .spawn()?;
    let status = wait(&mut child, limit, cancelled)?;
    if !status.success() {
        let details = files::log_tail(&log);
        return Err(Error::other(if details.is_empty() {
            status.to_string()
        } else {
            details
        }));
    }
    let mut text = String::new();
    File::open(output)?
        .take(MOST_TEXT)
        .read_to_string(&mut text)?;
    Ok(text)
}
