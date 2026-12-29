//! Module: hexface.window_switcher
//! Purpose: Decide what Alt+Tab selects and shows, the same in the X11 and Wayland sessions.
//! Created: 2026-12-22
//! Architecture: A session names its windows and passes on keys, clicks and pictures. A short
//! press only switches; when the key stays down the session shows the painted card. The window
//! manager preferences filter and order the windows. A window that cannot be read now shows the
//! picture from when it last had the keyboard.
use crate::{
    geometry::PixelRect,
    hex_desktop::window_icons::carried,
    surface::CpuSurface,
    switcher_card::{Application, Assets, Card, Target, Window},
    window_cycle::{CycleEntry, CyclePreferences, Groups, candidates, next_index},
    wm_actions::CycleMode,
    xfconf::Channel,
};
use std::{collections::BTreeMap, time::Duration};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// How long the key stays down before the card appears.
pub const DELAY: Duration = Duration::from_millis(120);
/// How long a window may wait for its last picture before it disappears.
pub const PICTURE_WAIT: Duration = Duration::from_millis(250);
/// How long after a change of windows the switcher gets ready for them.
pub const SETTLE: Duration = Duration::from_millis(600);
/// The size of the pictures that sessions keep, enough detail for the card at large scales.
pub const KEPT: [u32; 2] = [912, 570];
const PREFERENCES: [&str; 6] = [
    "cycle_hidden",
    "cycle_workspaces",
    "cycle_minimum",
    "cycle_apps_only",
    "cycle_minimized",
    "cycle_preview",
];

/// A window that a session offers for switching.
pub struct Entry {
    pub policy: CycleEntry,
    pub class: String,
    pub title: String,
    /// The X11 window that may carry an icon.
    pub x11: Option<u32>,
}

/// What a key means while the switcher is in use. The flags mean backward, or the last one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    Again(bool),
    Window(bool),
    Application(bool),
    End(bool),
    Commit,
    Cancel,
}

impl Key {
    /// The key with an X11 or Wayland symbol name.
    pub fn named(symbol: &str, shift: bool) -> Option<Self> {
        Some(match symbol {
            "Tab" => Self::Again(shift),
            "ISO_Left_Tab" => Self::Again(true),
            "Left" => Self::Window(true),
            "Right" => Self::Window(false),
            "Up" => Self::Application(true),
            "Down" => Self::Application(false),
            "Home" => Self::End(false),
            "End" => Self::End(true),
            "Return" | "KP_Enter" | "space" => Self::Commit,
            "Escape" => Self::Cancel,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Same,
    Changed,
    Commit,
    Cancel,
}

struct Shown {
    card: Card,
    applications: Vec<Application>,
}

#[derive(Default)]
pub struct Switcher {
    /// The display of X11 windows, when it is not the one of the environment.
    pub x11: Option<String>,
    assets: Option<Assets>,
    settings: Option<Channel>,
    pictures: BTreeMap<u32, CpuSurface>,
    entries: Vec<Entry>,
    groups: Option<Groups<u32>>,
    shown: Option<Shown>,
}

impl Switcher {
    fn preferences(&mut self) -> CyclePreferences {
        if self.settings.is_none() {
            self.settings = Channel::shared("xfwm4").ok();
        }
        let mut values = BTreeMap::new();
        for name in PREFERENCES {
            let path = format!("/general/{name}");
            if let Some(Ok(Some(value))) = self.settings.as_ref().map(|c| c.get(&path)) {
                values.insert(path, value);
            }
        }
        CyclePreferences::from_values(&values).unwrap_or_default()
    }

    /// Selects the window after the `active` one. False without any window to switch to.
    pub fn start(
        &mut self,
        entries: Vec<Entry>,
        workspace: u32,
        active: Option<u32>,
        backward: bool,
    ) -> Result<bool> {
        self.end();
        let preferences = self.preferences();
        let windows: Vec<_> = entries.iter().map(|entry| entry.policy.clone()).collect();
        let mode = CycleMode::Windows;
        let ids = candidates(&windows, workspace, active, mode, &preferences)?;
        let next = match active {
            Some(id) if ids.first() == Some(&id) => next_index(0, ids.len(), backward),
            _ => Some(0),
        };
        let named = |id: &u32| {
            let window = windows.iter().find(|window| window.id == *id)?;
            Some((*id, window.application.clone()))
        };
        let ordered: Vec<_> = ids.iter().filter_map(named).collect();
        self.groups = next
            .and_then(|index| ids.get(index))
            .and_then(|id| Groups::new(&ordered, *id));
        self.entries = entries;
        Ok(self.groups.is_some())
    }

    pub fn active(&self) -> bool {
        self.groups.is_some()
    }

    pub fn card(&self) -> Option<&Card> {
        self.shown.as_ref().map(|shown| &shown.card)
    }

    /// Prepares the card for a screen of `area` pixels.
    pub fn show(&mut self, area: [u32; 2], scale: f64, shadow: bool) -> Result<()> {
        let groups = self.groups.as_ref().ok_or("Nothing to show")?;
        let counts: Vec<_> = groups.groups().iter().map(Vec::len).collect();
        let card = Card::new(area, scale, &counts, shadow)?;
        let assets = self.assets.get_or_insert_default();
        assets.refresh();
        let mut applications = Vec::new();
        for ids in groups.groups() {
            let entries = ids.iter().filter_map(|id| find(&self.entries, *id));
            let windows: Vec<_> = entries
                .map(|entry| Window {
                    title: entry.title.clone(),
                    minimized: entry.policy.hidden,
                    picture: None,
                })
                .collect();
            let first = find(&self.entries, ids[0]).ok_or("Unknown window")?;
            let icon = || carried(self.x11.as_deref(), first.x11?);
            let look = assets.icons.look(&first.class, card.icon_edge(), icon)?;
            let class = Some(&first.class).filter(|class| !class.is_empty());
            applications.push(Application {
                name: look
                    .name
                    .unwrap_or_else(|| class.unwrap_or(&first.title).clone()),
                icon: look.icon,
                windows,
            });
        }
        self.shown = Some(Shown { card, applications });
        Ok(())
    }

    /// Paints the card. `read` takes the current picture of a window, if there is one.
    pub fn paint(&mut self, mut read: impl FnMut(u32) -> Option<CpuSurface>) -> Result<CpuSurface> {
        let preview = self.preferences().preview;
        let (Some(groups), Some(shown)) = (&self.groups, &mut self.shown) else {
            return Err("The switcher is closed".into());
        };
        let [group, window] = groups.place();
        let ids = &groups.groups()[group];
        let windows = &mut shown.applications[group].windows;
        for index in shown.card.visible(ids.len(), window) {
            if !preview || windows[index].picture.is_some() {
                continue;
            }
            let fresh = read(ids[index]);
            let picture = fresh.as_ref().or_else(|| self.pictures.get(&ids[index]));
            let whole = |image: &CpuSurface| {
                let part = image.dimensions().bounds();
                shown.card.picture(image, part).ok()
            };
            windows[index].picture = picture.and_then(whole);
        }
        let assets = self.assets.get_or_insert_default();
        shown
            .card
            .paint(&mut assets.writer, &shown.applications, groups.place())
    }

    pub fn key(&mut self, key: Key) -> Outcome {
        let Some(groups) = &mut self.groups else {
            return Outcome::Same;
        };
        match key {
            Key::Again(backward) => groups.step(backward),
            Key::Window(backward) => groups.step_window(backward),
            Key::Application(backward) => groups.step_application(backward),
            Key::End(last) => groups.select_end(last),
            Key::Commit => return Outcome::Commit,
            Key::Cancel => return Outcome::Cancel,
        }
        Outcome::Changed
    }

    /// A click at a place in the painted surface.
    pub fn press(&mut self, x: i64, y: i64) -> Outcome {
        let (Some(groups), Some(shown)) = (&mut self.groups, &self.shown) else {
            return Outcome::Cancel;
        };
        match shown.card.target(x, y) {
            None => Outcome::Cancel,
            Some(Target::Card) => Outcome::Same,
            Some(Target::Window(window)) => {
                groups.select(groups.place()[0], window);
                Outcome::Commit
            }
            Some(Target::Application(group)) => {
                groups.select(group, 0);
                Outcome::Changed
            }
        }
    }

    /// Forgets the closed windows. The card then needs a new `show`.
    pub fn retain(&mut self, exists: impl Fn(u32) -> bool) -> Outcome {
        self.pictures.retain(|id, _| exists(*id));
        let Some(groups) = &mut self.groups else {
            return Outcome::Same;
        };
        if groups.windows().all(&exists) {
            return Outcome::Same;
        }
        if groups.retain(exists) {
            Outcome::Changed
        } else {
            Outcome::Cancel
        }
    }

    /// Closes the switcher and tells which window it selected.
    pub fn end(&mut self) -> Option<u32> {
        self.shown = None;
        self.entries.clear();
        self.groups.take().map(|groups| groups.selected())
    }

    /// The picture that was kept of a window.
    pub fn kept(&self, id: u32) -> Option<&CpuSurface> {
        self.pictures.get(&id)
    }

    /// Keeps the picture of a window for the time when it cannot be read.
    pub fn keep(&mut self, id: u32, picture: CpuSurface) {
        self.pictures.insert(id, picture);
    }
}

fn find(entries: &[Entry], id: u32) -> Option<&Entry> {
    entries.iter().find(|entry| entry.policy.id == id)
}

/// The place in the middle of a screen for a surface.
pub fn centred(area: PixelRect, size: crate::geometry::PixelDimensions) -> [i64; 2] {
    [
        area.x() + (i64::from(area.width()) - i64::from(size.width())) / 2,
        area.y() + (i64::from(area.height()) - i64::from(size.height())) / 2,
    ]
}

#[cfg(test)]
#[test]
fn a_short_press_goes_to_the_last_window_and_a_click_to_the_one_below_it() {
    let entry = |id: u32, class: &str| Entry {
        policy: CycleEntry {
            id,
            application: class.into(),
            workspace: 0,
            hidden: false,
            skip: false,
            modal: false,
            focusable: true,
            regular: true,
            transient: false,
            recent: id as usize,
            stacking: 0,
            creation: 0,
        },
        class: class.into(),
        title: format!("Window {id}"),
        x11: None,
    };
    let entries = || vec![entry(1, "a"), entry(2, "a"), entry(3, "b"), entry(4, "c")];
    let mut switcher = Switcher::default();
    assert!(switcher.start(entries(), 0, Some(1), false).unwrap());
    assert_eq!(switcher.end(), Some(2));
    assert!(switcher.start(entries(), 0, Some(1), true).unwrap());
    assert_eq!(switcher.end(), Some(4));
    assert!(!switcher.start(Vec::new(), 0, None, false).unwrap());

    switcher.start(entries(), 0, Some(1), false).unwrap();
    switcher.show([1920, 1080], 1., true).unwrap();
    let painted = switcher.paint(|_| None).unwrap();
    let card = switcher.card().unwrap();
    assert_eq!(painted.dimensions(), card.size());
    let bounds = card.bounds();
    assert_eq!(switcher.press(0, 0), Outcome::Cancel);
    assert_eq!(
        switcher.press(bounds.x() + 2, bounds.y() + 2),
        Outcome::Same
    );
    assert_eq!(switcher.key(Key::Again(false)), Outcome::Changed);
    assert_eq!(switcher.retain(|id| id != 3), Outcome::Changed);
    assert_eq!(switcher.retain(|id| id != 3), Outcome::Same);
    assert_eq!(switcher.key(Key::Commit), Outcome::Commit);
    assert_eq!(switcher.end(), Some(4));
}
