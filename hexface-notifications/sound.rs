//! Optional PipeWire playback. One bounded request per accepted update.
use super::*;
use std::{
    env,
    os::unix::fs::PermissionsExt,
    process::{Child, Command as Process, Stdio},
};

pub(super) struct Audio {
    player: Option<PathBuf>,
    playing: Vec<(Instant, Child)>,
}

fn event_file(name: &str) -> Option<PathBuf> {
    if name.is_empty()
        || name.len() > 255
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return None;
    }
    let home = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")));
    let dirs = env::var_os("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut event = name;
    loop {
        for dir in home
            .iter()
            .cloned()
            .chain(env::split_paths(&dirs))
            .filter(|d| d.is_absolute())
        {
            for folder in ["sounds/freedesktop/stereo", "sounds/freedesktop", "sounds"] {
                for ext in ["oga", "ogg", "wav"] {
                    let file = dir.join(folder).join(format!("{event}.{ext}"));
                    if file.is_file() {
                        return Some(file);
                    }
                }
            }
        }
        event = event.rsplit_once('-')?.0;
    }
}

impl Audio {
    pub fn new() -> Self {
        let player = env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .filter(|d| d.is_absolute())
            .map(|d| d.join("pw-play"))
            .find(|p| {
                p.metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            });
        Self {
            player,
            playing: vec![],
        }
    }
    pub fn enabled(&self) -> bool {
        self.player.is_some()
    }
    pub fn reap(&mut self) {
        self.playing.retain_mut(|(start, child)| {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return false;
            }
            if start.elapsed() > Duration::from_secs(30) {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
            true
        });
    }
    pub fn play(&mut self, hints: &policy::Hints) {
        let Some(player) = &self.player else { return };
        if hints.suppress || self.playing.len() >= 8 {
            return;
        }
        let Some(file) = hints
            .sound_file
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.is_file())
            .or_else(|| hints.sound_name.as_deref().and_then(event_file))
        else {
            return;
        };
        if let Ok(child) = Process::new(player)
            .arg(file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            self.playing.push((Instant::now(), child));
        }
    }
}
impl Drop for Audio {
    fn drop(&mut self) {
        for (_, child) in &mut self.playing {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
