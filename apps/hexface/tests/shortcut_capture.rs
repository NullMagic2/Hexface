//! Run the installed SDK with a private Xorg screen and keyboard.
extern crate hexface as hex_toolkit;
#[allow(dead_code, unused_imports)]
mod wm_contracts_support;
use hexface::{application::ApplicationRuntime, toolkit_init::GtkInitialization};
use hexface_core::shortcuts::{
    accelerator,
    capture::{Capture, Outcome},
};
use std::time::{Duration, Instant};
use wm_contracts_support::{Fixture, WAIT};

#[test]
fn focused_and_grabbed_capture() {
    let mut f = Fixture::new();
    f.start(90);
    let runtime = ApplicationRuntime::default();
    let context = runtime.context();
    let mut args = vec!["capture".into(), "--display".into(), f.server.name()];
    assert!(
        context
            .wait_future(GtkInitialization::new(&runtime).init_check(&mut args), WAIT)
            .unwrap()
    );
    let display = runtime.display_manager().get_default_display().unwrap();
    let dialog = hexface::dialog::DialogWindow::with_environment(
        Some("Capture"),
        false,
        &runtime.window_environment(),
    )
    .unwrap();
    let window = dialog.window();
    let button = dialog
        .add_button("Record", hexface::dialog::ResponseId::YES)
        .unwrap();
    let preview = hexface::Label::new("Shortcut");
    dialog
        .get_content_area()
        .pack_start(hexface::OwnedWidget::new(preview.clone()), false, true, 5)
        .unwrap();
    let widget = button.widget();
    let policy = window.accelerator_policy();
    assert!(Capture::focused(&widget, &preview, policy.clone()).is_err());
    window.widget().show_all().unwrap();
    widget.grab_focus().unwrap();
    let until = |predicate: &dyn Fn() -> bool| {
        let deadline = Instant::now() + WAIT;
        while !predicate() {
            runtime.main_loop().main_iteration_do(false).unwrap();
            assert!(
                Instant::now() < deadline,
                "focus={} mapped={} label={}",
                widget.has_focus(),
                widget.get_mapped(),
                preview.text()
            );
            std::thread::sleep(Duration::from_millis(4));
        }
    };
    until(&|| widget.has_focus());
    let begin = || {
        context
            .wait_future(
                Capture::x11(&widget, &preview, policy.clone(), &display, &context),
                WAIT,
            )
            .unwrap()
    };
    let capture = begin().unwrap();
    assert!(begin().is_err());
    f.server.tool_ok("xdotool", &["key", "ctrl+y"]);
    until(&|| capture.outcome().finished());
    assert_eq!(
        capture.outcome(),
        Outcome::Accepted(accelerator("<Ctrl>y").unwrap())
    );
    drop(capture);
    let pump = || {
        let end = Instant::now() + Duration::from_millis(120);
        until(&|| Instant::now() >= end);
    };
    pump();
    let capture = begin().unwrap();
    capture.keyboard_removed();
    assert_eq!(capture.outcome(), Outcome::Unavailable);
    drop(capture);
    pump();
    let capture = begin().unwrap();
    f.server.tool_ok("xdotool", &["key", "Escape"]);
    until(&|| capture.outcome().finished());
    assert_eq!(capture.outcome(), Outcome::Cancelled);
    drop(capture);
    pump();
    let local = Capture::focused(&widget, &preview, policy.clone()).unwrap();
    f.server.tool_ok("xdotool", &["key", "ctrl+y"]);
    until(&|| local.outcome().finished());
    assert_eq!(
        local.outcome(),
        Outcome::Accepted(accelerator("<Ctrl>y").unwrap())
    );
    window.widget().destroy();
}
#[test]
fn advertised_actions_are_dispatchable() {
    for (id, label) in hexface_core::shortcuts::WM_FEATURES {
        assert!(!label.is_empty());
        assert!(hexface::wm_actions::WmAction::parse(id).is_ok(), "{id}");
    }
}
