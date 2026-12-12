use hexface_core::services::{power::*, saver::*, signals::Guard};
use hextk::{
    MainContext, MainLoop,
    desktop_bus::{BusMessageKind, BusValue as B, DesktopBusConnection as Bus},
};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicI32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
struct Private(Child, String);
impl Private {
    fn new() -> Self {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1", "--nopidfile"])
            .env_clear()
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut addr = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut addr)
            .unwrap();
        Self(child, addr.trim().to_string())
    }
    fn connect(&self) -> Bus {
        Bus::connect_address(&self.1).unwrap()
    }
    fn serve(
        &self,
        name: &str,
        script: Vec<(&'static str, Vec<B>, Option<B>)>,
    ) -> thread::JoinHandle<()> {
        let mut bus = self.connect();
        assert_eq!(bus.request_name(name, 4).unwrap(), 1);
        thread::spawn(move || {
            for (method, args, response) in script {
                let msg = loop {
                    let msg = bus
                        .receive(Duration::from_secs(4))
                        .unwrap()
                        .expect("expected call");
                    if msg.kind == BusMessageKind::MethodCall {
                        break msg;
                    }
                };
                assert_eq!(msg.member.as_deref(), Some(method));
                assert_eq!(msg.body, args);
                match response {
                    Some(B::String(ref s)) if s == "unknown" => bus
                        .reply_error(&msg, "org.freedesktop.DBus.Error.UnknownMethod", vec![])
                        .unwrap(),
                    other => bus.reply(&msg, other.into_iter().collect()).unwrap(),
                };
            }
            // Allow the caller to qualify the reply against our unique owner.
            thread::sleep(Duration::from_millis(100));
        })
    }
}
impl Drop for Private {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
#[test]
fn consolekit_discovery_only_falls_back_for_missing_methods() {
    let private = Private::new();
    let mut bus = private.connect();
    assert_eq!(
        discover(&mut bus, Operation::Suspend).unwrap(),
        SystemCapability::Unavailable
    );
    let provider = private.serve(
        "org.freedesktop.ConsoleKit",
        vec![
            ("CanReboot", vec![], Some(B::String("unknown".into()))),
            ("CanRestart", vec![], Some(B::Bool(true))),
            ("CanPowerOff", vec![], Some(B::String("no".into()))),
            ("CanSuspend", vec![], Some(B::String("challenge".into()))),
        ],
    );
    for (action, expected) in [
        (Operation::Restart, SystemCapability::Yes),
        (Operation::Shutdown, SystemCapability::No),
        (Operation::Suspend, SystemCapability::Challenge),
    ] {
        assert_eq!(discover(&mut bus, action).unwrap(), expected)
    }
    provider.join().unwrap();
    assert_eq!(
        discover(&mut bus, Operation::Suspend).unwrap(),
        SystemCapability::Unavailable
    );
}
#[test]
fn nested_inhibition_reacquires_after_disconnect_and_releases_only_the_new_cookie() {
    let p = Private::new();
    let name = Locker::Freedesktop.name();
    let acquire = |n| {
        (
            "Inhibit",
            vec![B::String("demo".into()), B::String("presentation".into())],
            Some(B::U32(n)),
        )
    };
    let first = p.serve(name, vec![acquire(7)]);
    let mut leases = Inhibitors::new(p.connect(), "demo".into(), "presentation".into());
    leases.acquire().unwrap();
    leases.acquire().unwrap();
    leases.release().unwrap();
    first.join().unwrap();
    assert!(leases.refresh().is_err());
    let second = p.serve(
        name,
        vec![acquire(42), ("UnInhibit", vec![B::U32(42)], None)],
    );
    leases.refresh().unwrap();
    drop(leases);
    second.join().unwrap();
}
#[test]
fn managed_signal_source_restores_old_disposition() {
    static PRIOR: AtomicI32 = AtomicI32::new(0);
    unsafe extern "C" {
        fn signal(n: i32, handler: usize) -> usize;
        fn raise(n: i32) -> i32;
    }
    extern "C" fn prior(n: i32) {
        PRIOR.store(n, Ordering::Relaxed)
    }
    // SAFETY: only this test process uses SIGUSR1. raise targets this thread.
    let old = unsafe { signal(10, prior as *const () as usize) };
    let received = Arc::new(AtomicI32::new(0));
    let seen = received.clone();
    let main = MainLoop::new(MainContext::new());
    let watch = Guard::install(&[10])
        .unwrap()
        .watch(&main, move |n| seen.store(n, Ordering::Relaxed))
        .unwrap();
    assert!(Guard::install(&[10]).is_err());
    unsafe {
        raise(10);
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while received.load(Ordering::Relaxed) == 0 {
        main.main_iteration_do(false).unwrap();
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1))
    }
    assert_eq!(received.load(Ordering::Relaxed), 10);
    drop(watch);
    unsafe {
        raise(10);
        signal(10, old);
    }
    assert_eq!(PRIOR.load(Ordering::Relaxed), 10);
}
