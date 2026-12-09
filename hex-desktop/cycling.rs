//! Module: hexface.hex_desktop.cycling
//! Purpose: Own sequential/random wallpaper rounds and monotonic/local-calendar schedules.
//! Created: 2026-12-09
//! Architecture: Pure injected-clock/random state; selection is committed only after publication.
//! Source index-based random selection can stick on its last unused item. Rust completes rounds
//! and excludes the actual current file, preserving the intended no-immediate-repeat behavior.
use super::Result;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Seconds,
    Minutes,
    Hours,
    Startup,
    Hourly,
    Daily,
    Chronological,
}
impl TryFrom<i32> for Period {
    type Error = Box<dyn std::error::Error>;
    fn try_from(n: i32) -> Result<Self> {
        Ok(match n {
            0 => Self::Seconds,
            1 => Self::Minutes,
            2 => Self::Hours,
            3 => Self::Startup,
            4 => Self::Hourly,
            5 => Self::Daily,
            6 => Self::Chronological,
            _ => return Err("Invalid wallpaper cycling period".into()),
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Time {
    pub monotonic_ms: u64,
    pub wall: i64,
    pub offset: i32,
    pub resume: u64,
}
impl Time {
    pub fn local(self) -> i64 {
        self.wall.saturating_add(i64::from(self.offset))
    }
    pub fn hour(self) -> u32 {
        (self.local().rem_euclid(86400) / 3600) as u32
    }
    fn boundary(self, period: Period) -> (i64, i32) {
        match period {
            Period::Daily => (self.local().div_euclid(86400), 0),
            _ => (self.local().div_euclid(3600), self.offset),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub enabled: bool,
    pub period: Period,
    pub timer: u16,
}
#[derive(Clone, Debug)]
pub struct Schedule {
    timing: Timing,
    deadline: Option<u64>,
    boundary: (i64, i32),
    startup_done: bool,
    first_chronological: bool,
    previous: Time,
}
impl Schedule {
    pub fn new(timing: Timing, now: Time) -> Self {
        let mut s = Self {
            timing,
            deadline: None,
            boundary: now.boundary(timing.period),
            startup_done: false,
            first_chronological: true,
            previous: now,
        };
        s.arm(now);
        s
    }
    fn interval(&self) -> Option<u64> {
        let n = u64::from(self.timing.timer) * 1000;
        match self.timing.period {
            Period::Seconds => Some(n),
            Period::Minutes => Some(n * 60),
            Period::Hours => Some(n * 3600),
            _ => None,
        }
    }
    fn arm(&mut self, now: Time) {
        self.deadline = if !self.timing.enabled || self.timing.timer == 0 {
            None
        } else {
            Some(
                now.monotonic_ms
                    .saturating_add(self.interval().unwrap_or(1000)),
            )
        };
        self.boundary = now.boundary(self.timing.period);
        self.previous = now;
    }
    pub fn reconfigure(&mut self, timing: Timing, now: Time, external_selection: bool) {
        if self.timing != timing || external_selection {
            self.timing = timing;
            self.startup_done = false;
            self.first_chronological = true;
            self.arm(now);
        }
    }
    pub fn due(&mut self, now: Time, candidates: bool) -> bool {
        let old = self.previous;
        self.previous = now;
        if !self.timing.enabled || self.timing.timer == 0 || !candidates {
            return false;
        }
        if let Some(interval) = self.interval() {
            if now.resume != old.resume {
                let wall_delta =
                    (now.wall.saturating_sub(old.wall).max(0) as u64).saturating_mul(1000);
                let mono_delta = now.monotonic_ms.saturating_sub(old.monotonic_ms);
                if let Some(deadline) = &mut self.deadline {
                    *deadline = deadline.saturating_sub(wall_delta.saturating_sub(mono_delta));
                }
            }
            if self.deadline.is_some_and(|d| now.monotonic_ms >= d) {
                self.deadline = Some(now.monotonic_ms.saturating_add(interval));
                return true;
            }
            return false;
        }
        match self.timing.period {
            Period::Startup => {
                if !self.startup_done && self.deadline.is_some_and(|d| now.monotonic_ms >= d) {
                    self.startup_done = true;
                    true
                } else {
                    false
                }
            }
            Period::Chronological if self.first_chronological => {
                if self.deadline.is_some_and(|d| now.monotonic_ms >= d) {
                    self.first_chronological = false;
                    self.boundary = now.boundary(self.timing.period);
                    true
                } else {
                    false
                }
            }
            Period::Hourly | Period::Daily | Period::Chronological => {
                let b = now.boundary(self.timing.period);
                if b != self.boundary {
                    self.boundary = b;
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }
    pub fn deadline(&self) -> Option<u64> {
        self.deadline
    }
}
pub trait Random {
    fn below(&mut self, bound: usize) -> usize;
}
#[derive(Clone, Debug)]
pub struct Generator(pub u64);
impl Random for Generator {
    fn below(&mut self, bound: usize) -> usize {
        assert!(bound > 0);
        let bound = bound as u64;
        let threshold = bound.wrapping_neg() % bound;
        loop {
            self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
            let mut n = self.0;
            n = (n ^ (n >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            n = (n ^ (n >> 27)).wrapping_mul(0x94d049bb133111eb);
            n ^= n >> 31;
            if n >= threshold {
                return (n % bound) as usize;
            }
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Identity {
    File(u64, u64),
    Unavailable(PathBuf),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub path: PathBuf,
    pub identity: Identity,
    pub revision: super::backdrop_loader::Revision,
}
#[derive(Clone, Debug, Default)]
pub struct Choices {
    items: Vec<Item>,
    used: BTreeSet<Identity>,
    random: bool,
    initialized: bool,
}
impl Choices {
    pub fn reconcile(&mut self, items: Vec<Item>, random: bool) {
        let admitted = items
            .iter()
            .map(|i| i.identity.clone())
            .collect::<BTreeSet<_>>();
        if self.random != random || !random {
            self.used.clear();
            self.initialized = false;
        } else {
            self.used.retain(|id| admitted.contains(id));
        }
        self.items = items;
        self.random = random;
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn choose(
        &mut self,
        current: Option<&PathBuf>,
        period: Period,
        hour: u32,
        rng: &mut impl Random,
    ) -> Option<Item> {
        if self.items.is_empty() {
            return None;
        }
        let index = if period == Period::Chronological {
            (hour.min(23) as usize * self.items.len().min(24)) / 24
        } else if self.random {
            if !self.initialized {
                if let Some(item) = self.items.iter().find(|i| Some(&i.path) == current) {
                    self.used.insert(item.identity.clone());
                }
                self.initialized = true;
            }
            let mut unused = self
                .items
                .iter()
                .enumerate()
                .filter(|(_, i)| !self.used.contains(&i.identity))
                .map(|(n, _)| n)
                .collect::<Vec<_>>();
            if unused.is_empty() {
                self.used.clear();
                unused = (0..self.items.len()).collect();
            }
            if unused.len() > 1 {
                unused.retain(|n| Some(&self.items[*n].path) != current);
            }
            if unused.len() == 1
                && self.items.len() > 1
                && Some(&self.items[unused[0]].path) == current
            {
                self.used.clear();
                unused = (0..self.items.len())
                    .filter(|n| Some(&self.items[*n].path) != current)
                    .collect();
            }
            let index = unused[rng.below(unused.len())];
            self.used.insert(self.items[index].identity.clone());
            index
        } else {
            current
                .and_then(|c| self.items.iter().position(|i| &i.path == c))
                .map_or(0, |n| (n + 1) % self.items.len())
        };
        self.items.get(index).cloned()
    }
    pub fn used(&self) -> usize {
        self.used.len()
    }
    pub fn paths(&self) -> Vec<PathBuf> {
        self.items.iter().map(|i| i.path.clone()).collect()
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    pub key: String,
    pub outputs: Vec<String>,
    pub current: Option<PathBuf>,
    pub enabled: bool,
    pub period: Period,
    pub timer: u16,
    pub random: bool,
    pub source: super::cycle_catalog::Source,
}
impl Spec {
    pub fn timing(&self) -> Timing {
        Timing {
            enabled: self.enabled && self.current.is_some(),
            period: self.period,
            timer: self.timer,
        }
    }
}
#[derive(Clone)]
struct Entry {
    spec: Spec,
    choices: Choices,
    schedule: Schedule,
    rng: Generator,
    generation: u64,
    error: Option<String>,
    ready: bool,
}
#[derive(Clone)]
pub struct Plan {
    pub key: String,
    pub expected: Option<PathBuf>,
    pub selected: Item,
    pub generation: u64,
    after: Choices,
    rng: Generator,
}
#[derive(Default)]
pub struct Model {
    entries: BTreeMap<String, Entry>,
    generation: u64,
}
impl Model {
    pub fn sync(&mut self, specs: Vec<Spec>, now: Time) {
        self.entries
            .retain(|k, _| specs.iter().any(|s| &s.key == k));
        for spec in specs {
            self.generation = self.generation.wrapping_add(1);
            if let Some(e) = self.entries.get_mut(&spec.key) {
                if e.spec != spec {
                    e.generation = self.generation;
                    e.schedule.reconfigure(
                        spec.timing(),
                        now,
                        e.spec.current != spec.current || e.spec.source != spec.source,
                    );
                    if e.spec.source != spec.source {
                        e.choices = Choices::default();
                        e.ready = false;
                    }
                    if e.spec.random != spec.random {
                        e.choices.reconcile(e.choices.items.clone(), spec.random);
                    }
                    if !spec.enabled {
                        e.choices = Choices::default();
                        e.ready = false;
                    }
                    e.spec = spec;
                }
            } else {
                use std::hash::BuildHasher;
                let seed = std::collections::hash_map::RandomState::new().hash_one(&spec.key);
                self.entries.insert(
                    spec.key.clone(),
                    Entry {
                        schedule: Schedule::new(spec.timing(), now),
                        spec,
                        choices: Choices::default(),
                        rng: Generator(seed),
                        generation: self.generation,
                        error: None,
                        ready: false,
                    },
                );
            }
        }
    }
    pub fn catalog(&mut self, key: &str, result: std::result::Result<Vec<Item>, String>) {
        if let Some(e) = self.entries.get_mut(key) {
            e.ready = true;
            match result {
                Ok(items) => {
                    if e.choices.items != items {
                        self.generation = self.generation.wrapping_add(1);
                        e.generation = self.generation;
                        e.choices.reconcile(items, e.spec.random);
                    }
                    e.error = None;
                }
                Err(error) => {
                    self.generation = self.generation.wrapping_add(1);
                    e.generation = self.generation;
                    e.error = Some(error);
                }
            }
        }
    }
    pub fn ready(&self, key: &str) -> Option<std::result::Result<usize, String>> {
        let e = self.entries.get(key)?;
        e.ready
            .then(|| e.error.clone().map_or(Ok(e.choices.len()), Err))
    }
    pub fn keys(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }
    pub fn spec(&self, key: &str) -> Option<&Spec> {
        self.entries.get(key).map(|e| &e.spec)
    }
    pub fn plan(&mut self, key: &str, automatic: bool, now: Time) -> Option<Plan> {
        let e = self.entries.get_mut(key)?;
        if !e.spec.enabled || e.spec.current.is_none() || e.error.is_some() {
            return None;
        }
        if automatic && !e.schedule.due(now, !e.choices.is_empty()) {
            return None;
        }
        let mut after = e.choices.clone();
        let mut rng = e.rng.clone();
        let selected =
            after.choose(e.spec.current.as_ref(), e.spec.period, now.hour(), &mut rng)?;
        Some(Plan {
            key: key.into(),
            expected: e.spec.current.clone(),
            selected,
            generation: e.generation,
            after,
            rng,
        })
    }
    pub fn current(&self, p: &Plan) -> bool {
        self.entries.get(&p.key).is_some_and(|e| {
            e.generation == p.generation && e.spec.current == p.expected && e.spec.enabled
        })
    }
    pub fn commit(&mut self, p: Plan) -> bool {
        if !self.current(&p) {
            return false;
        }
        let e = self.entries.get_mut(&p.key).unwrap();
        e.spec.current = Some(p.selected.path);
        e.choices = p.after;
        e.rng = p.rng;
        self.generation = self.generation.wrapping_add(1);
        e.generation = self.generation;
        true
    }
    pub fn status(&self) -> serde_json::Value {
        serde_json::Value::Array(self.entries.iter().map(|(key,e)|serde_json::json!({"key":key,"outputs":e.spec.outputs,"current":e.spec.current,"enabled":e.spec.enabled,"period":format!("{:?}",e.spec.period),"timer":e.spec.timer,"random":e.spec.random,"candidates":e.choices.paths(),"used":e.choices.used(),"generation":e.generation,"deadline_ms":e.schedule.deadline(),"error":e.error})).collect())
    }
}
