//! Module: hexface.tests.hex_desktop_options
//! Purpose: Pin source command precedence and strict display-independent startup admission.
//! Created: 2026-12-09
use hexface::hex_desktop::{Action, Backend, Invocation, parse};
fn run(args: &[&str]) -> hexface::hex_desktop::Options {
    match parse(args.iter().map(|s| (*s).into())).unwrap() {
        Invocation::Run(options) => options,
        _ => panic!("Expected desktop invocation"),
    }
}
#[test]
fn every_action_subset_selects_only_the_upstream_priority_winner() {
    let flags = [
        "--quit",
        "--reload",
        "--next",
        "--menu",
        "--windowlist",
        "--arrange",
        "--enable-debug",
        "--disable-debug",
    ];
    let actions = [
        Action::Quit,
        Action::Reload,
        Action::Next,
        Action::Menu(true),
        Action::Menu(false),
        Action::Arrange,
        Action::Debug(true),
        Action::Debug(false),
    ];
    for mask in 0u16..256 {
        let input = (0..8)
            .rev()
            .filter(|i| mask & (1 << i) != 0)
            .map(|i| flags[i])
            .collect::<Vec<_>>();
        let expected = (0..8).find(|i| mask & (1 << i) != 0).map(|i| actions[i]);
        assert_eq!(run(&input).action, expected, "mask={mask}");
    }
    assert_eq!(run(&["-dRMQ"]).action, Some(Action::Quit));
}
#[test]
fn options_are_typed_and_reject_unbounded_unknown_or_malformed_inputs() {
    let options = run(&[
        "--backend=x11",
        "--display=:52",
        "--duration=3",
        "--config=/tmp/scales.json",
        "-D",
    ]);
    assert_eq!(options.backend, Some(Backend::X11));
    assert_eq!(options.display.as_deref(), Some(":52"));
    assert_eq!(options.duration, Some(3));
    assert!(options.disable_wm_check);
    for args in [
        vec!["--unknown"],
        vec!["--duration"],
        vec!["--duration", "0"],
        vec!["--duration", "86401"],
        vec!["--duration", "1.5"],
        vec!["--backend", "auto"],
        vec!["--display="],
        vec!["--config="],
        vec!["-x"],
        vec!["bad-operand"],
        vec!["--status-file", "/tmp/a\nb"],
    ] {
        assert!(parse(args.into_iter().map(String::from)).is_err());
    }
    assert!(parse(vec!["a".repeat(4097)]).is_err());
    assert!(parse(vec!["-R".to_owned(); 65]).is_err());
}
#[test]
fn help_and_version_do_not_select_or_claim_a_desktop() {
    assert!(matches!(
        parse(["--backend=wayland", "--version"].map(String::from)).unwrap(),
        Invocation::Version
    ));
    assert!(matches!(
        parse(["--help", "--quit"].map(String::from)).unwrap(),
        Invocation::Help
    ));
    assert!(Action::Quit.remote_only());
    assert!(!Action::Debug(true).remote_only());
}
