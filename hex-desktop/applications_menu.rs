//! Module: hexface.hex_desktop.applications_menu
//! Purpose: Own source-qualified desktop application inventories and launch receipts.
//! Created: 2026-12-10
//! Architecture: A joined worker refreshes the shared bounded Rust XDG loader. The desktop
//! forces Garcon's XFCE environment; missing/disabled menu data never fabricates a tree.
use crate::{
    panel_applications::{ApplicationsSettings, MenuInventory, MenuWatch},
    uri_launcher::DesktopDirectories,
};
use std::{
    io,
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};
const REFRESH: Duration = Duration::from_secs(2);
#[derive(Clone)]
pub struct Snapshot {
    pub inventory: Option<MenuInventory>,
    pub error: Option<String>,
}
pub fn load(directories: &DesktopDirectories, languages: &[String]) -> io::Result<MenuInventory> {
    if !cfg!(feature = "desktop-applications-menu") {
        return Err(io::Error::other("Applications menu disabled at build time"));
    }
    let dirs = DesktopDirectories {
        config: directories.config.clone(),
        data: directories.data.clone(),
        desktops: vec!["XFCE".into()],
    };
    let inventory = MenuInventory::load(&dirs, languages, &ApplicationsSettings::default())?;
    if inventory.model.source.is_none() {
        return Err(io::Error::other("No applications.menu backend installed"));
    }
    Ok(inventory)
}
pub fn current() -> io::Result<MenuInventory> {
    let languages = std::env::var("LANGUAGE")
        .or_else(|_| std::env::var("LANG"))
        .unwrap_or_else(|_| "C".into())
        .split(':')
        .map(str::to_owned)
        .collect::<Vec<_>>();
    load(&DesktopDirectories::from_environment(), &languages)
}
pub fn contains(nodes: &[crate::panel_applications::MenuNode], id: &str) -> bool {
    use crate::panel_applications::MenuNode as N;
    nodes.iter().any(|n| match n {
        N::Application(a) => a == id,
        N::Menu { children, .. } => contains(children, id),
        N::Separator => false,
    })
}
struct State {
    stop: bool,
    snapshot: Snapshot,
}
pub struct Worker {
    shared: Arc<(Mutex<State>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}
impl Worker {
    pub fn new() -> Self {
        let shared = Arc::new((
            Mutex::new(State {
                stop: false,
                snapshot: Snapshot {
                    inventory: None,
                    error: Some("Applications menu loading".into()),
                },
            }),
            Condvar::new(),
        ));
        let s = shared.clone();
        let thread = thread::Builder::new()
            .name("hex-desktop-applications".into())
            .spawn(move || {
                let mut sources = MenuWatch::default();
                let directories = DesktopDirectories::from_environment();
                loop {
                    if s.0.lock().unwrap().stop {
                        break;
                    }
                    if !sources.changed(&directories, None) {
                        let state = s.0.lock().unwrap();
                        if state.stop {
                            break;
                        }
                        drop(s.1.wait_timeout(state, REFRESH).unwrap());
                        continue;
                    }
                    let snapshot = match current() {
                        Ok(inventory) => Snapshot {
                            inventory: Some(inventory),
                            error: None,
                        },
                        Err(e) => Snapshot {
                            inventory: None,
                            error: Some(e.to_string()),
                        },
                    };
                    let mut state = s.0.lock().unwrap();
                    if state.stop {
                        break;
                    }
                    state.snapshot = snapshot;
                    drop(s.1.wait_timeout(state, REFRESH).unwrap());
                }
            })
            .expect("applications worker");
        Self {
            shared,
            thread: Some(thread),
        }
    }
    pub fn snapshot(&self) -> Snapshot {
        self.shared.0.lock().unwrap().snapshot.clone()
    }
    pub fn shutdown(&mut self) {
        self.shared.0.lock().unwrap().stop = true;
        self.shared.1.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}
