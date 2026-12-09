//! Module: hex_toolkit.tests.verify_v10_menus.harness
//! Purpose: Open a real X display and pump the toolkit's main context for menu scenarios.
//! Created: 2026-11-13
//! Architecture: Fixture wraps an ApplicationRuntime initialized through GtkInitialization; a
//! park-based executor waits on async native calls with a deadline so no test can hang.

use hex_toolkit::application::ApplicationRuntime;
use hex_toolkit::context::MainContext;
use hex_toolkit::toolkit_init::GtkInitialization;
use hex_toolkit::window_group::WindowEnvironment;
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

/// Upper bound for one native round trip or one settle loop.
pub const NATIVE_DEADLINE: Duration = Duration::from_secs(10);
const PARK_SLICE: Duration = Duration::from_millis(2);
/// A system face registered under the CSS initial family, so menu labels can measure.
const FIXTURE_FONT_PATH: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf";
const FIXTURE_FONT_FAMILY: &str = "Sans";
const FIXTURE_FACE_NAME: &str = "Book";
const LATIN_SCRIPT: [u8; 4] = *b"Latn";
/// Debug builds of a popup's allocation pass (async popup frames down to label style captures)
/// can exceed the 2 MiB default test stack.
const SCENARIO_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Runs a scenario on a thread with a larger stack and propagates its panic.
pub fn on_scenario_stack(scenario: impl FnOnce() + Send + 'static) {
    let handle = std::thread::Builder::new()
        .stack_size(SCENARIO_STACK_BYTES)
        .spawn(scenario)
        .expect("spawn scenario thread");
    if let Err(panic) = handle.join() {
        std::panic::resume_unwind(panic);
    }
}

struct ThreadWake(std::thread::Thread);

impl Wake for ThreadWake {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Polls the future on this thread, iterating the main context between polls so futures that
/// depend on toolkit tasks progress; panics after NATIVE_DEADLINE.
pub fn block_on<F: Future>(context: Option<&MainContext>, future: F) -> F::Output {
    let waker = Waker::from(Arc::new(ThreadWake(std::thread::current())));
    let mut task = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    let start = Instant::now();
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut task) {
            return value;
        }
        if let Some(context) = context {
            let _ = context.iteration();
        }
        assert!(start.elapsed() < NATIVE_DEADLINE, "native wait timed out");
        std::thread::park_timeout(PARK_SLICE);
    }
}

/// The initialization stays alive with the runtime so its display services remain bound.
pub struct Fixture {
    pub runtime: ApplicationRuntime,
    _init: GtkInitialization,
}

impl Fixture {
    pub fn new() -> Self {
        let runtime = ApplicationRuntime::default();
        let init = GtkInitialization::new(&runtime);
        let mut arguments = vec![String::from("verify_v10_menus")];
        let opened = block_on(None, init.init_check(&mut arguments));
        assert!(opened, "Xvfb display must open");
        Self {
            runtime,
            _init: init,
        }
    }

    pub fn context(&self) -> MainContext {
        self.runtime.context()
    }

    pub fn environment(&self) -> WindowEnvironment {
        self.runtime.window_environment()
    }

    pub fn menus(&self) -> hex_toolkit::MenuEnvironment {
        let menus = hex_toolkit::MenuEnvironment::default();
        menus.set_window_environment(&self.environment());
        menus
    }

    /// Iterates until the condition holds; false when the deadline passes first.
    pub fn settle_until(&self, mut condition: impl FnMut() -> bool) -> bool {
        let context = self.context();
        let start = Instant::now();
        while start.elapsed() < NATIVE_DEADLINE {
            if condition() {
                return true;
            }
            let _ = context.iteration();
            std::thread::sleep(PARK_SLICE);
        }
        condition()
    }
}

/// Tags the expected widget with a unique name (gtk_widget_set_name) and reports whether the
/// candidate carries it; the toolkit exposes no public pointer identity for widget states.
pub fn same_widget(
    candidate: &hex_toolkit::WidgetState,
    expected: &hex_toolkit::WidgetState,
) -> bool {
    static NEXT_TAG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tag = NEXT_TAG.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = format!("v10-identity-{tag}");
    expected.set_name(Some(&name)).unwrap();
    &*candidate.get_name() == name.as_str()
}

/// Explicit font services on a widget, inherited by every text widget below it; labels have
/// no implicit font map, so menu items measure their captions only with these.
pub fn bind_text_services(toplevel: &hex_toolkit::WidgetState) {
    let bytes = std::fs::read(FIXTURE_FONT_PATH).expect("fixture font is readable");
    let font = hex_toolkit::font::Font::from_bytes(bytes.into()).expect("fixture font parses");
    let description = hex_toolkit::text_attributes::TextFontDescription {
        family: Some(FIXTURE_FONT_FAMILY.to_owned()),
        ..Default::default()
    };
    let face =
        hex_toolkit::font_chooser::FontFace::new(Arc::new(font), description, FIXTURE_FACE_NAME)
            .unwrap();
    let map = hex_toolkit::font_chooser::FontMap::new(vec![face]);
    toplevel.set_font_map(Some(&map)).unwrap();
    let shaping = hex_toolkit::text_run::TextShapingConfig::new(LATIN_SCRIPT);
    let services = hex_toolkit::widget::LabelRenderServices::new(shaping);
    toplevel
        .set_text_render_services(Some(Rc::new(services)))
        .unwrap();
}
