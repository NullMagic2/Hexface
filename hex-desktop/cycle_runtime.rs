//! Module: hexface.hex_desktop.cycle_runtime
//! Purpose: Bind pure cycling state to the installed local-time and existing resume services.
//! Created: 2026-12-09
//! Architecture: UI owns only schedules and committed choices; the catalog owns directory I/O.
use super::{
    Result, cycle_catalog,
    cycling::{Model, Plan, Spec, Time},
};
use std::time::{Duration, Instant};
struct Clock {
    started: Instant,
    zone: crate::local_time::LocalTimeZone,
    refreshed: Instant,
    sleep: Option<crate::panel_clock::SleepMonitor>,
    observer: crate::panel_clock::ClockObserver,
    resume: u64,
    seen: u64,
}
impl Clock {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            zone: crate::local_time::LocalTimeZone::local(),
            refreshed: Instant::now(),
            sleep: crate::panel_clock::SleepMonitor::connect(None).ok(),
            observer: Default::default(),
            resume: 0,
            seen: 0,
        }
    }
    fn now(&mut self) -> Time {
        let wall = crate::local_time::unix_now();
        let elapsed = self.started.elapsed();
        let generation = self.sleep.as_ref().map_or(0, |s| s.generation());
        let change = if generation != self.seen {
            self.seen = generation;
            self.observer.resumed(wall, elapsed)
        } else {
            self.observer.observe(wall, elapsed)
        };
        if change == crate::panel_clock::ClockChange::Resume {
            self.resume = self.resume.wrapping_add(1);
        }
        if change != crate::panel_clock::ClockChange::Tick
            || self.refreshed.elapsed() >= Duration::from_secs(30)
        {
            self.zone = crate::local_time::LocalTimeZone::local();
            self.refreshed = Instant::now();
        }
        Time {
            monotonic_ms: elapsed.as_millis().min(u128::from(u64::MAX)) as u64,
            wall,
            offset: self.zone.offset_at(wall),
            resume: self.resume,
        }
    }
}
pub(super) struct Runtime {
    pub model: Model,
    catalog: cycle_catalog::Worker,
    clock: Clock,
    active: bool,
}
impl Runtime {
    pub fn new() -> Self {
        Self {
            model: Default::default(),
            catalog: cycle_catalog::Worker::new(),
            clock: Clock::new(),
            active: true,
        }
    }
    pub fn sync(&mut self, specs: Vec<Spec>) -> Result<()> {
        self.active = true;
        let sources = specs
            .iter()
            .filter(|s| s.enabled && s.current.is_some())
            .map(|s| (s.key.clone(), s.source.clone()))
            .collect();
        self.catalog.submit(sources)?;
        let now = self.clock.now();
        self.model.sync(specs, now);
        self.poll();
        Ok(())
    }
    pub fn poll(&mut self) {
        if let Some(catalogs) = self.catalog.poll() {
            for c in catalogs {
                self.model.catalog(&c.key, c.items);
            }
        }
    }
    pub fn plan(&mut self, key: &str, automatic: bool) -> Option<Plan> {
        self.poll();
        let now = self.clock.now();
        self.model.plan(key, automatic, now)
    }
    pub fn status(&self) -> serde_json::Value {
        serde_json::json!({"catalog_interval_ms":500,"active":self.active,"resume_monitor_available":self.clock.sleep.as_ref().is_some_and(|s|s.available()),"entries":self.model.status()})
    }
    pub fn cancel(&mut self) {
        self.active = false;
        self.catalog.cancel();
        self.model = Default::default();
    }
    pub fn shutdown(&mut self) {
        self.cancel();
        self.catalog.shutdown();
        self.clock.sleep.take();
    }
}
