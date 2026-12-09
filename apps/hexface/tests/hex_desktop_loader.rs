//! Module: hexface.tests.hex_desktop_loader
//! Purpose: Qualify real decoder failures, file observation and ordered cancellation independently.
//! Created: 2026-12-09
//! Architecture: Temporary files, injected delayed codec boundaries and publication receipts;
//! no real desktop, user paths, display service, arbitrary environment hook or sleep-only race.
use hexface::hex_desktop::backdrop_loader::{Completion, FailureKind, LoadError, Worker, decode};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Files(PathBuf);
impl Files {
    fn new() -> Self {
        // Sandbox PID namespaces may reuse a PID while sharing /tmp. Atomic directory
        // creation gives each concurrent process its own fixture rather than sharing files.
        loop {
            let p = std::env::temp_dir().join(format!(
                "hex-desktop-loader-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            match std::fs::create_dir(&p) {
                Ok(()) => return Self(p),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("Could not create private image fixture: {error}"),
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
fn png(path: &Path, color: [u8; 3]) {
    let dims = hexface::geometry::PixelDimensions::new(3, 2).unwrap();
    let p = hexface::surface::RgbaPixel::new(color[0], color[1], color[2], 255);
    std::fs::write(
        path,
        hexface::png::encode_png_rgba(
            dims,
            &[p; 6],
            hexface::color::RgbProfile::Srgb,
            Default::default(),
        )
        .unwrap()
        .bytes(),
    )
    .unwrap();
}
fn completion(w: &Worker) -> Completion {
    let end = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(c) = w.poll() {
            return c;
        }
        assert!(Instant::now() < end, "Image worker did not finish");
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn color(c: &Completion) -> [u8; 3] {
    let p = c.images[0]
        .result
        .as_ref()
        .unwrap()
        .surface()
        .pixel(0, 0)
        .unwrap();
    [p.red, p.green, p.blue]
}
#[test]
fn installed_decoder_failures_are_typed_and_bounded_without_partial_pixels() {
    let f = Files::new();
    let absent = f.path("missing.png");
    let truncated = f.path("truncated.png");
    let unsupported = f.path("webp");
    let svg = f.path("oversized.svg");
    std::fs::write(&truncated, b"\x89PNG\r\n\x1a\nnot a complete PNG").unwrap();
    std::fs::write(&unsupported, b"RIFFxxxxxxxxWEBP").unwrap();
    std::fs::write(
        &svg,
        b"<svg xmlns='http://www.w3.org/2000/svg' width='9000' height='9000'></svg>",
    )
    .unwrap();
    let w = Worker::new();
    for (p, kind) in [
        (absent, FailureKind::Missing),
        (truncated, FailureKind::Malformed),
        (unsupported, FailureKind::Unsupported),
        (svg, FailureKind::Bounds),
    ] {
        let g = w.submit(vec![p]).unwrap();
        let c = completion(&w);
        assert_eq!(c.generation, g);
        assert_eq!(c.images[0].result.as_ref().unwrap_err().kind, kind);
    }
    let large = f.path("read-limit.png");
    let file = std::fs::File::create(&large).unwrap();
    file.set_len(hexface::hex_desktop::backdrop_loader::MAX_BYTES as u64 + 1)
        .unwrap();
    w.submit(vec![large]).unwrap();
    assert_eq!(
        completion(&w).images[0].result.as_ref().unwrap_err().kind,
        FailureKind::Bounds
    );
    assert!(w.submit(vec![PathBuf::from("relative.png")]).is_err());
    w.shutdown().unwrap();
    assert!(w.submit(vec![]).is_err());
    w.shutdown().unwrap();
}
#[test]
fn worker_applies_embedded_orientation_before_geometry_and_qualifies_supported_signatures() {
    let f = Files::new();
    let image = f.path("rotation.data");
    std::fs::write(&image, include_bytes!("fixtures/hex-desktop-oriented-6.jpg")).unwrap();
    let w = Worker::new();
    w.submit(vec![image]).unwrap();
    let c = completion(&w);
    let p = c.images[0].result.as_ref().unwrap();
    assert_eq!((p.dimensions().width(), p.dimensions().height()), (18, 30));
    let svg = f.path("small.svg");
    std::fs::write(&svg,b"<svg xmlns='http://www.w3.org/2000/svg' width='3' height='2'><rect width='3' height='2' fill='#123456'/></svg>").unwrap();
    w.submit(vec![svg]).unwrap();
    assert_eq!(color(&completion(&w)), [0x12, 0x34, 0x56]);
    let xpm = f.path("small.xpm");
    std::fs::write(
        &xpm,
        b" \n /* XPM */\nstatic char *x[]={\"1 1 1 1\",\"a c #123456\",\"a\"};",
    )
    .unwrap();
    w.submit(vec![xpm]).unwrap();
    assert_eq!(color(&completion(&w)), [0x12, 0x34, 0x56]);
}
#[test]
fn observation_reloads_atomic_replace_delete_recreation_and_same_mtime_in_place_write() {
    let f = Files::new();
    let p = f.path("image.png");
    png(&p, [10, 20, 30]);
    let w = Worker::new();
    w.submit(vec![p.clone()]).unwrap();
    let first = completion(&w);
    assert_eq!(color(&first), [10, 20, 30]);
    let replacement = f.path("new.png");
    png(&replacement, [40, 50, 60]);
    std::fs::rename(replacement, &p).unwrap();
    let second = completion(&w);
    assert!(second.generation > first.generation);
    assert_eq!(color(&second), [40, 50, 60]);
    let before = std::fs::metadata(&p).unwrap().modified().unwrap();
    png(&p, [70, 80, 90]);
    std::fs::File::options()
        .write(true)
        .open(&p)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(before))
        .unwrap();
    let third = completion(&w);
    assert!(third.generation > second.generation);
    assert_eq!(color(&third), [70, 80, 90]);
    std::fs::remove_file(&p).unwrap();
    let missing = completion(&w);
    assert_eq!(
        missing.images[0].result.as_ref().unwrap_err().kind,
        FailureKind::Missing
    );
    png(&p, [100, 110, 120]);
    assert_eq!(color(&completion(&w)), [100, 110, 120]);
    assert!(w.status()[4] >= 4);
}
struct Gate {
    entered: Mutex<bool>,
    wake: Condvar,
    release: Mutex<bool>,
}
impl Gate {
    fn new() -> Self {
        Self {
            entered: Mutex::new(false),
            wake: Condvar::new(),
            release: Mutex::new(false),
        }
    }
    fn wait_entered(&self) {
        let e = self.entered.lock().unwrap();
        let (e, t) = self
            .wake
            .wait_timeout_while(e, Duration::from_secs(5), |e| !*e)
            .unwrap();
        assert!(*e && !t.timed_out());
    }
    fn unblock(&self) {
        *self.release.lock().unwrap() = true;
        self.wake.notify_all();
    }
    fn hold(&self) {
        *self.entered.lock().unwrap() = true;
        self.wake.notify_all();
        let r = self.release.lock().unwrap();
        let (r, t) = self
            .wake
            .wait_timeout_while(r, Duration::from_secs(5), |r| !*r)
            .unwrap();
        assert!(*r && !t.timed_out());
    }
}
#[test]
fn newest_request_supersedes_a_delayed_codec_and_obsolete_publication_is_refused() {
    let f = Files::new();
    let a = f.path("a.png");
    let b = f.path("b.png");
    png(&a, [10, 20, 30]);
    png(&b, [100, 110, 120]);
    let gate = Arc::new(Gate::new());
    let held = gate.clone();
    let first = a.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let codec_calls = calls.clone();
    let w = Worker::with_decoder(Arc::new(move |p, r, c| {
        codec_calls.fetch_add(1, Ordering::SeqCst);
        let result = decode(p, r, c);
        if p == first {
            held.hold();
        }
        result
    }));
    let ga = w.submit(vec![a]).unwrap();
    gate.wait_entered();
    let mut gb = 0;
    for _ in 0..100 {
        gb = w.submit(vec![b.clone()]).unwrap();
    }

    assert!(gb > ga);
    gate.unblock();
    let c = completion(&w);
    assert_eq!(c.generation, gb);
    assert_eq!(color(&c), [100, 110, 120]);
    assert!(w.status()[3] >= 1);
    assert_eq!(calls.load(Ordering::SeqCst), 2); // One running and one coalesced newest job.

    let count = AtomicUsize::new(0);
    w.submit(vec![]).unwrap();
    assert!(
        w.publish_if_current(c.generation, || {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap()
        .is_none()
    );
    assert_eq!(count.load(Ordering::SeqCst), 0);
    let empty = completion(&w);
    assert!(
        w.publish_if_current(empty.generation, || {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap()
        .is_some()
    );
    assert_eq!(count.load(Ordering::SeqCst), 1);
}
#[test]
fn replacement_during_decode_retries_current_bytes_and_cancellation_is_not_a_failure_canvas() {
    let f = Files::new();
    let p = f.path("a.png");
    png(&p, [10, 20, 30]);
    let gate = Arc::new(Gate::new());
    let held = gate.clone();
    let once = AtomicUsize::new(0);
    let w = Worker::with_decoder(Arc::new(move |p, r, c| {
        let result = decode(p, r, c);
        if once.fetch_add(1, Ordering::SeqCst) == 0 {
            held.hold();
        }
        result
    }));
    let old = w.submit(vec![p.clone()]).unwrap();
    gate.wait_entered();
    let q = f.path("replacement.png");
    png(&q, [90, 80, 70]);
    std::fs::rename(q, &p).unwrap();
    gate.unblock();
    let c = completion(&w);
    assert!(c.generation > old);
    assert_eq!(color(&c), [90, 80, 70]);
    assert!(w.status()[3] >= 1);
    w.cancel();
    assert!(w.poll().is_none());
    assert!(!w.current(c.generation));
}
#[test]
fn probes_decode_off_thread_and_shutdown_cancels_and_joins_the_owned_job() {
    let f = Files::new();
    let p = f.path("a.png");
    png(&p, [10, 20, 30]);
    let entered = Arc::new((Mutex::new(false), Condvar::new()));
    let observed = entered.clone();
    let w = Worker::with_decoder(Arc::new(move |_, _, c| {
        let (mut e, cv) = (observed.0.lock().unwrap(), &observed.1);
        *e = true;
        cv.notify_one();
        drop(e);
        loop {
            c.check()?;
            std::thread::sleep(Duration::from_millis(1));
        }
    }));
    let ticket = w.probe(vec![p]).unwrap();
    {
        let e = entered.0.lock().unwrap();
        let (e, _) = entered
            .1
            .wait_timeout_while(e, Duration::from_secs(5), |e| !*e)
            .unwrap();
        assert!(*e);
    }
    assert!(ticket.result.try_recv().is_err());
    w.shutdown().unwrap();
    let error = ticket
        .result
        .recv_timeout(Duration::from_secs(1))
        .unwrap()
        .unwrap_err();
    assert!(matches!(error, LoadError::Cancelled));
    assert!(w.poll().is_none());
}

#[test]
fn shared_paths_decode_once_but_same_path_layout_receipts_still_cancel_old_publications() {
    let f = Files::new();
    let path = f.path("shared.png");
    png(&path, [40, 50, 60]);
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let w = Worker::with_decoder(Arc::new(move |p, r, c| {
        observed.fetch_add(1, Ordering::SeqCst);
        decode(p, r, c)
    }));
    w.submit(vec![path.clone(), path.clone(), path.clone()])
        .unwrap();
    let old = completion(&w);
    assert_eq!(old.images.len(), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let generation = w.submit(vec![path]).unwrap();
    assert!(
        w.publish_if_current(old.generation, || Ok(()))
            .unwrap()
            .is_none()
    );
    let new = completion(&w);
    assert_eq!(new.generation, generation);
    assert_eq!(color(&new), [40, 50, 60]);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn candidate_revision_guards_refuse_replaced_files_before_a_cycle_can_publish() {
    let f = Files::new();
    let p = f.path("candidate.png");
    png(&p, [10, 20, 30]);
    let old = hexface::hex_desktop::backdrop_loader::Revision::observe(&p);
    let q = f.path("replacement.png");
    png(&q, [40, 50, 60]);
    std::fs::rename(q, &p).unwrap();
    let worker = Worker::new();
    let ticket = worker
        .probe_revisions(vec![p.clone()], vec![Some(old)])
        .unwrap();
    let error = ticket
        .result
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .unwrap_err();
    assert!(matches!(error,LoadError::Failed(ref f) if f.kind==FailureKind::Changed));
    let current = hexface::hex_desktop::backdrop_loader::Revision::observe(&p);
    let ticket = worker
        .probe_revisions(vec![p], vec![Some(current)])
        .unwrap();
    ticket
        .result
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .unwrap();
}
