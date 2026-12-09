//! Module: hexface.tests.hex_desktop_cycling
//! Purpose: Qualify directory generations, source filename order, random rounds and every timer.
//! Created: 2026-12-09
//! Architecture: Private atomic temporary roots, fixed collation fixtures and virtual clocks;
//! no host clock changes, sleeps through calendar boundaries or production timing hooks.
use hexface::hex_desktop::{
    backdrop_loader::Revision,
    cycle_catalog::{self, Source},
    cycling::*,
};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Files(PathBuf);
impl Files {
    fn new() -> Self {
        loop {
            let p = std::env::temp_dir().join(format!(
                "hex-desktop-cycling-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            match std::fs::create_dir(&p) {
                Ok(()) => return Self(p),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{e}"),
            }
        }
    }
    fn path(&self, n: &str) -> PathBuf {
        self.0.join(n)
    }
}
impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn png(p: &Path) {
    let dims = hexface::geometry::PixelDimensions::new(1, 1).unwrap();
    std::fs::write(
        p,
        hexface::png::encode_png_rgba(
            dims,
            &[hexface::surface::RgbaPixel::new(10, 20, 30, 255)],
            hexface::color::RgbProfile::Srgb,
            Default::default(),
        )
        .unwrap()
        .bytes(),
    )
    .unwrap();
}
fn item(n: usize) -> Item {
    let path = PathBuf::from(format!("/image{n}.png"));
    Item {
        revision: Revision::observe(&path),
        path,
        identity: Identity::File(1, n as u64),
    }
}
fn now(ms: u64, wall: i64) -> Time {
    Time {
        monotonic_ms: ms,
        wall,
        offset: 0,
        resume: 0,
    }
}
fn timing(period: Period, timer: u16) -> Timing {
    Timing {
        enabled: true,
        period,
        timer,
    }
}
#[test]
fn filename_order_matches_fixed_source_dot_number_and_zero_fixtures() {
    let mut paths = [
        "eventgenerator.c",
        "event.h",
        "event.c",
        "file10.png",
        "file5.png",
        "file1.png",
        "file01.png",
        "file001.png",
        "file2.png",
    ]
    .map(PathBuf::from);
    cycle_catalog::sort_paths(&mut paths).unwrap();
    assert_eq!(
        paths.map(|p| p.to_string_lossy().into_owned()),
        [
            "event.c",
            "event.h",
            "eventgenerator.c",
            "file1.png",
            "file01.png",
            "file001.png",
            "file2.png",
            "file5.png",
            "file10.png"
        ]
    );
}
#[test]
fn directory_discovery_add_remove_rename_and_missing_current_have_defined_source_order() {
    let f = Files::new();
    let source = Source::Directory(f.0.clone());
    let a = f.path("image1.png");
    let b = f.path("image10.png");
    let c = f.path("image2.png");
    png(&a);
    png(&b);
    png(&c);
    std::fs::write(f.path("notes.txt"), b"not an image").unwrap();
    std::fs::create_dir(f.path("folder.png")).unwrap();
    std::fs::write(f.path("unsupported.webp"), b"RIFFxxxxxxxxWEBP").unwrap();
    let items = cycle_catalog::scan(&source, || false).unwrap();
    assert_eq!(
        items.iter().map(|i| i.path.clone()).collect::<Vec<_>>(),
        [a.clone(), c.clone(), b.clone()]
    );
    let mut choices = Choices::default();
    choices.reconcile(items, false);
    let mut rng = Generator(1);
    assert_eq!(
        choices
            .choose(Some(&a), Period::Minutes, 0, &mut rng)
            .unwrap()
            .path,
        c
    );
    assert_eq!(
        choices
            .choose(Some(&b), Period::Minutes, 0, &mut rng)
            .unwrap()
            .path,
        a
    );
    let renamed = f.path("image3.png");
    std::fs::rename(&c, &renamed).unwrap();
    std::fs::remove_file(&a).unwrap();
    let new = cycle_catalog::scan(&source, || false).unwrap();
    choices.reconcile(new, false);
    assert_eq!(
        choices
            .choose(Some(&a), Period::Minutes, 0, &mut rng)
            .unwrap()
            .path,
        renamed
    );
    let d = f.path("image4.png");
    png(&d);
    let new = cycle_catalog::scan(&source, || false).unwrap();
    assert_eq!(new.len(), 3);
    choices.reconcile(new, false);
    assert_eq!(
        choices
            .choose(Some(&renamed), Period::Minutes, 0, &mut rng)
            .unwrap()
            .path,
        d
    );
    std::fs::remove_file(&b).unwrap();
    std::fs::remove_file(&d).unwrap();
    std::fs::remove_file(&renamed).unwrap();
    assert!(cycle_catalog::scan(&source, || false).unwrap().is_empty());
}
#[test]
fn enumeration_cancellation_and_directory_replacement_never_return_partial_candidates() {
    let f = Files::new();
    let dir = f.path("folder");
    std::fs::create_dir(&dir).unwrap();
    png(&dir.join("one.png"));
    assert!(cycle_catalog::scan(&Source::Directory(dir.clone()), || true).is_err());
    let calls = AtomicUsize::new(0);
    let retired = f.path("retired");
    let result = cycle_catalog::scan(&Source::Directory(dir.clone()), || {
        if calls.fetch_add(1, Ordering::SeqCst) == 1 {
            std::fs::rename(&dir, &retired).unwrap();
            std::fs::create_dir(&dir).unwrap();
            png(&dir.join("two.png"));
        }
        false
    });
    assert!(result.is_err());
    let result = cycle_catalog::scan(&Source::Directory(dir), || false).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].path.file_name().unwrap(), "two.png");
}
#[test]
fn catalog_worker_observes_changes_and_retires_superseded_sources() {
    let f = Files::new();
    let one = f.path("one");
    let two = f.path("two");
    std::fs::create_dir(&one).unwrap();
    std::fs::create_dir(&two).unwrap();
    png(&one.join("a.png"));
    png(&two.join("b.png"));
    let mut worker = cycle_catalog::Worker::new();
    let wait = |w: &cycle_catalog::Worker, key: &str, count: usize| {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(c) = w.poll() {
                if c.len() == 1
                    && c[0].key == key
                    && c[0].items.as_ref().is_ok_and(|v| v.len() == count)
                {
                    return c;
                }
            }
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    worker
        .submit(vec![("one".into(), Source::Directory(one.clone()))])
        .unwrap();
    wait(&worker, "one", 1);
    png(&one.join("c.png"));
    wait(&worker, "one", 2);
    worker
        .submit(vec![("two".into(), Source::Directory(two))])
        .unwrap();
    wait(&worker, "two", 1);
    worker.cancel();
    worker.shutdown();
    assert!(worker.poll().is_none());
}
#[test]
fn random_rounds_exhaust_without_immediate_repeat_and_do_not_stick_on_last_unused() {
    let mut choices = Choices::default();
    choices.reconcile((0..4).map(item).collect(), true);
    let mut rng = Generator(7);
    let mut current = item(0).path;
    let mut trace = vec![];
    for _ in 0..15 {
        let selected = choices
            .choose(Some(&current), Period::Minutes, 0, &mut rng)
            .unwrap();
        assert_ne!(selected.path, current);
        current = selected.path;
        trace.push(current.clone());
    }
    assert_eq!(
        trace[..3]
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        3
    );
    for round in trace[3..].chunks(4) {
        assert_eq!(
            round
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            4
        );
    }
    let mut repeat = Choices::default();
    repeat.reconcile((0..4).map(item).collect(), true);
    let mut r = Generator(7);
    let mut c = item(0).path;
    let same = (0..15)
        .map(|_| {
            c = repeat
                .choose(Some(&c), Period::Minutes, 0, &mut r)
                .unwrap()
                .path;
            c.clone()
        })
        .collect::<Vec<_>>();
    assert_eq!(trace, same);
}
#[test]
fn random_candidate_changes_one_zero_and_mode_switches_keep_valid_identity_state() {
    let mut c = Choices::default();
    let mut r = Generator(2);
    c.reconcile(vec![item(0)], true);
    assert_eq!(
        c.choose(Some(&item(0).path), Period::Seconds, 0, &mut r)
            .unwrap()
            .path,
        item(0).path
    );
    c.reconcile(vec![], true);
    assert!(c.choose(None, Period::Seconds, 0, &mut r).is_none());
    c.reconcile((0..3).map(item).collect(), true);
    let first = c
        .choose(Some(&item(0).path), Period::Seconds, 0, &mut r)
        .unwrap();
    let mut remaining = vec![item(0), item(2)];
    remaining.retain(|i| i.identity != first.identity);
    c.reconcile(remaining, true);
    let next = c
        .choose(Some(&first.path), Period::Seconds, 0, &mut r)
        .unwrap();
    assert_ne!(next.path, first.path);
    c.reconcile((0..4).map(item).collect(), false);
    assert_eq!(c.used(), 0);
    assert_eq!(
        c.choose(Some(&item(1).path), Period::Seconds, 0, &mut r)
            .unwrap()
            .path,
        item(2).path
    );
}
#[test]
fn interval_periods_use_monotonic_time_ignore_wall_jumps_and_coalesce_missed_ticks() {
    for (period, multiplier) in [
        (Period::Seconds, 1),
        (Period::Minutes, 60),
        (Period::Hours, 3600),
    ] {
        let step = 2 * multiplier * 1000;
        let mut s = Schedule::new(timing(period, 2), now(0, 0));
        assert!(!s.due(now(step - 1, 999999), true));
        assert!(s.due(now(step, -999999), true));
        assert!(!s.due(now(step, -999999), true));
        assert!(s.due(now(step * 100, 0), true));
        assert_eq!(s.deadline(), Some(step * 101));
    }
}
#[test]
fn startup_once_zero_disabled_and_reconfiguration_retire_stale_schedules() {
    let mut s = Schedule::new(timing(Period::Startup, 10), now(0, 0));
    assert!(!s.due(now(999, 0), true));
    assert!(s.due(now(1000, 1), true));
    assert!(!s.due(now(999999, 999), true));
    s.reconfigure(
        Timing {
            enabled: false,
            ..timing(Period::Startup, 10)
        },
        now(1000000, 1000),
        false,
    );
    assert!(!s.due(now(2000000, 2000), true));
    s.reconfigure(timing(Period::Startup, 10), now(2000000, 2000), false);
    assert!(s.due(now(2001000, 2001), true));
    for p in [
        Period::Seconds,
        Period::Minutes,
        Period::Hours,
        Period::Startup,
        Period::Hourly,
        Period::Daily,
        Period::Chronological,
    ] {
        let mut s = Schedule::new(timing(p, 0), now(0, 0));
        assert!(!s.due(now(u64::MAX, 999999), true));
    }
    let mut s = Schedule::new(timing(Period::Seconds, 10), now(0, 0));
    s.reconfigure(timing(Period::Seconds, 20), now(5000, 5), false);
    assert!(!s.due(now(10000, 10), true));
    assert!(s.due(now(25000, 25), true));
}
#[test]
fn hourly_daily_dst_and_clock_steps_follow_local_calendar_boundaries() {
    let mut hour = Schedule::new(timing(Period::Hourly, 1), now(0, 3599));
    assert!(!hour.due(now(500, 3599), true));
    assert!(hour.due(now(1000, 3600), true));
    assert!(hour.due(now(2000, 10800), true));
    assert!(hour.due(now(3000, 3600), true));
    assert!(!hour.due(now(4000, 3601), true));
    let mut daily = Schedule::new(timing(Period::Daily, 1), now(0, 86399));
    assert!(daily.due(now(1000, 86400), true));
    assert!(!daily.due(now(2000, 90000), true));
    let mut a = now(0, 3600);
    a.offset = 3600;
    let mut dst = Schedule::new(timing(Period::Hourly, 1), a);
    let b = Time {
        monotonic_ms: 3600000,
        wall: 7200,
        offset: 0,
        ..a
    };
    assert!(dst.due(b, true));
    assert!(!dst.due(b, true));
    let tz = hexface::local_time::LocalTimeZone::from_identifier(Some("America/New_York"));
    let before = Time {
        monotonic_ms: 0,
        wall: 1710053999,
        offset: tz.offset_at(1710053999),
        resume: 0,
    };
    let after = Time {
        monotonic_ms: 1000,
        wall: 1710054000,
        offset: tz.offset_at(1710054000),
        resume: 0,
    };
    let mut spring = Schedule::new(timing(Period::Hourly, 1), before);
    assert!(spring.due(after, true));
}
#[test]
fn resume_counts_sleep_once_without_replaying_a_timer_backlog() {
    let mut s = Schedule::new(timing(Period::Minutes, 10), now(0, 0));
    assert!(!s.due(now(1000, 1), true));
    let resumed = Time {
        monotonic_ms: 2000,
        wall: 3601,
        resume: 1,
        offset: 0,
    };
    assert!(s.due(resumed, true));
    assert!(!s.due(resumed, true));
    assert_eq!(s.deadline(), Some(602000));
    let mut s = Schedule::new(timing(Period::Minutes, 10), now(0, 0));
    let r = Time {
        monotonic_ms: 1000,
        wall: 301,
        resume: 1,
        offset: 0,
    };
    assert!(!s.due(r, true));
    assert_eq!(s.deadline(), Some(300000));
    assert!(s.due(
        Time {
            monotonic_ms: 300000,
            wall: 600,
            ..r
        },
        true
    ));
}
#[test]
fn chronological_overrides_random_and_maps_only_the_first_twenty_four_sorted_images() {
    let mut c = Choices::default();
    c.reconcile((0..30).map(item).collect(), true);
    let mut r = Generator(0);
    for hour in 0..24 {
        assert_eq!(
            c.choose(None, Period::Chronological, hour, &mut r)
                .unwrap()
                .path,
            item(hour as usize).path
        );
    }
    c.reconcile((0..5).map(item).collect(), true);
    for hour in 0..24 {
        assert_eq!(
            c.choose(None, Period::Chronological, hour, &mut r)
                .unwrap()
                .path,
            item((hour * 5 / 24) as usize).path
        );
    }
    let mut schedule = Schedule::new(timing(Period::Chronological, 1), now(0, 3605));
    assert!(!schedule.due(now(999, 3605), true));
    assert!(schedule.due(now(1000, 3606), true));
    assert!(!schedule.due(now(1001, 3607), true));
    assert!(schedule.due(now(3596000, 7200), true));
}
#[test]
fn publication_receipts_cancel_stale_choices_and_manual_next_does_not_rearm_startup() {
    let spec = Spec {
        key: "/workspace0".into(),
        outputs: vec!["screen".into()],
        current: Some(item(0).path),
        enabled: true,
        period: Period::Startup,
        timer: 1,
        random: false,
        source: Source::Explicit((0..3).map(|n| item(n).path).collect()),
    };
    let mut model = Model::default();
    model.sync(vec![spec.clone()], now(0, 0));
    model.catalog(&spec.key, Ok((0..3).map(item).collect()));
    let stale = model.plan(&spec.key, false, now(500, 0)).unwrap();
    let mut disabled = spec.clone();
    disabled.enabled = false;
    model.sync(vec![disabled], now(500, 0));
    assert!(!model.commit(stale));
    assert!(model.plan(&spec.key, false, now(500, 0)).is_none());
    model.sync(vec![spec.clone()], now(1000, 1));
    model.catalog(&spec.key, Ok((0..3).map(item).collect()));
    let manual = model.plan(&spec.key, false, now(1500, 1)).unwrap();
    let selected = manual.selected.path.clone();
    assert!(model.commit(manual));
    let mut observed = spec.clone();
    observed.current = Some(selected);
    model.sync(vec![observed], now(1501, 1));
    let startup = model.plan(&spec.key, true, now(2000, 2)).unwrap();
    assert!(model.commit(startup));
    assert!(model.plan(&spec.key, true, now(3000, 3)).is_none());
    let late = model.plan(&spec.key, false, now(3000, 3)).unwrap();
    model.sync(vec![], now(3001, 3));
    assert!(!model.commit(late));
}

#[test]
fn catalog_candidate_limits_fail_the_whole_scan_instead_of_truncating_source_order() {
    let f = Files::new();
    for n in 0..=cycle_catalog::MAX_ITEMS {
        png(&f.path(&format!("{n}.png")));
    }
    assert!(
        cycle_catalog::scan(&Source::Directory(f.0.clone()), || false)
            .unwrap_err()
            .to_string()
            .contains("candidate limit")
    );
    let explicit = Source::Explicit(
        (0..=cycle_catalog::MAX_ITEMS)
            .map(|n| f.path(&format!("{n}.png")))
            .collect(),
    );
    assert!(cycle_catalog::scan(&explicit, || false).is_err());
}

#[test]
fn catalog_and_configuration_generations_never_alias_committed_receipts() {
    let mut spec = Spec {
        key: "/workspace0".into(),
        outputs: vec!["screen".into()],
        current: Some(item(0).path),
        enabled: true,
        period: Period::Minutes,
        timer: 10,
        random: false,
        source: Source::Explicit((0..3).map(|n| item(n).path).collect()),
    };
    let mut model = Model::default();
    model.sync(vec![spec.clone()], now(0, 0));
    model.catalog(&spec.key, Ok((0..3).map(item).collect()));
    let first = model.plan(&spec.key, false, now(1, 0)).unwrap();
    spec.current = Some(first.selected.path.clone());
    assert!(model.commit(first));
    model.sync(vec![spec.clone()], now(2, 0));
    let stale = model.plan(&spec.key, false, now(3, 0)).unwrap();
    spec.random = true;
    model.sync(vec![spec.clone()], now(4, 0));
    assert!(!model.current(&stale));
    assert!(!model.commit(stale));
    let late = model.plan(&spec.key, false, now(5, 0)).unwrap();
    model.catalog(&spec.key, Ok(vec![item(0), item(1)]));
    assert!(!model.current(&late));
    model.sync(vec![], now(6, 0));
    model.sync(vec![spec.clone()], now(7, 0));
    model.catalog(&spec.key, Ok((0..3).map(item).collect()));
    assert!(!model.commit(late));
}
