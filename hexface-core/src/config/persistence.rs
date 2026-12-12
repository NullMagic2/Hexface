//! Replace a channel only after all bytes are written, synced and closed.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::{fd::IntoRawFd, unix::fs::OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

unsafe extern "C" {
    fn close(fd: i32) -> i32;
}

fn finish(file: File) -> io::Result<()> {
    file.sync_all()?;
    // SAFETY: into_raw_fd transfers sole ownership. Never retry close on Linux,
    // even on EINTR, since the descriptor may already have been reused.
    if unsafe { close(file.into_raw_fd()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

struct Temporary(PathBuf);
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn stage(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
    publish: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("channel has no directory"))?;
    // Do not reuse or remove a stale file from an earlier process.
    for _ in 0..32 {
        let id = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".hexconfd-{}-{id}.tmp", std::process::id()));
        let mut file = match OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)
        {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            result => result?,
        };
        let guard = Temporary(tmp);
        write(&mut file)?;
        finish(file)?;
        return publish(&guard.0);
    }
    Err(io::Error::other(
        "could not allocate a channel temporary file",
    ))
}

pub(crate) fn replace(
    path: &Path,
    data: &str,
    unchanged: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    stage(
        path,
        |file| file.write_all(data.as_bytes()),
        |tmp| {
            unchanged()?;
            fs::rename(tmp, path)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_write_and_failed_rename_leave_previous_file() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("hexface-replace-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let path = dir.join("channel.xml");
        fs::write(&path, b"previous")?;
        let failed = stage(
            &path,
            |file| {
                file.write_all(b"partial")?;
                Err(io::Error::other("injected short write"))
            },
            |_| panic!("published incomplete write"),
        );
        assert!(failed.is_err());
        assert_eq!(fs::read(&path)?, b"previous");
        assert_eq!(fs::read_dir(&dir)?.count(), 1);
        let failed = stage(
            &path,
            |file| file.write_all(b"complete"),
            |tmp| {
                // A file cannot replace an existing directory.
                fs::rename(tmp, &dir)
            },
        );
        assert!(failed.is_err());
        assert_eq!(fs::read(&path)?, b"previous");
        assert_eq!(fs::read_dir(&dir)?.count(), 1);
        replace(&path, "complete", || Ok(()))?;
        assert_eq!(fs::read(&path)?, b"complete");
        fs::remove_dir_all(dir)
    }
}
