//! Exercise the real shell on a private Xorg display and private bus.
//! A focused shortcut has a dashed edge even when the press is cancelled.
extern crate hexface as hex_toolkit;
#[allow(dead_code)]
mod wm_contracts_support;
use std::process::Stdio;
use wm_contracts_support::{Fixture, Process};

fn shell_id(f: &Fixture, pattern: &str) -> Option<u32> {
    let result = std::process::Command::new("xdotool")
        .env("DISPLAY", f.server.name())
        .args(["search", "--onlyvisible", "--name", pattern])
        .output()
        .ok()?;
    std::str::from_utf8(&result.stdout)
        .ok()?
        .lines()
        .next()?
        .parse()
        .ok()
}

fn key(f: &Fixture, name: &str) {
    f.server.tool_ok("xdotool", &["key", name]);
}

fn dashed(pixel: &impl Fn(usize, usize) -> [u8; 3], row: usize) -> bool {
    // At 100%, each 96x82 cell has a one-pixel inset and three-pixel dashes.
    let y = 36 + row * 88;
    (12..100)
        .filter(|&x| pixel(x, y)[1].abs_diff(pixel(x + 3, y)[1]) > 55)
        .count()
        > 55
}

fn blue_caption(pixel: &impl Fn(usize, usize) -> [u8; 3]) -> bool {
    (177..204).any(|y| (10..106).filter(|&x| pixel(x, y) == [0, 72, 224]).count() > 24)
}

#[test]
fn cancelled_click_keeps_one_outline_and_keyboard_moves_it_between_shortcuts() {
    let mut f = Fixture::new();
    f.start(90);
    let _session = Process(
        f.application("--session")
            .args(["--duration", "75"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    f.until("Shell windows mapped", |f| {
        shell_id(f, "^Hexface Desktop — ").is_some() && shell_id(f, "^Hexface Panel — ").is_some()
    });
    let desktop = shell_id(&f, "^Hexface Desktop — ").unwrap();
    let panel = shell_id(&f, "^Hexface Panel — ").unwrap();
    key(&f, "super+d");
    f.until("Desktop focus", |f| f.focus() == Some(desktop));
    f.until("First shortcut focused", |f| dashed(&f.capture(desktop), 0));
    f.server
        .tool_ok("xdotool", &["mousemove", "54", "144", "mousedown", "1"]);
    f.until("Blue caption while pressed", |f| {
        blue_caption(&f.capture(desktop))
    });
    f.server.tool_ok(
        "xdotool",
        &["mousemove", "282", "100", "mouseup", "1", "click", "1"],
    );
    f.until("Only Documents retains a dashed outline", |f| {
        let pixel = f.capture(desktop);
        !blue_caption(&pixel) && (0..4).all(|i| dashed(&pixel, i) == (i == 1))
    });
    for (name, row) in [("Down", 2), ("shift+Tab", 1), ("End", 3), ("Tab", 0)] {
        key(&f, name);
        f.until(name, |f| {
            let pixel = f.capture(desktop);
            (0..4).all(|i| dashed(&pixel, i) == (i == row))
        });
    }
    key(&f, "super+t");
    f.until("Panel focus", |f| f.focus() == Some(panel));
    key(&f, "super+t");
    f.until("Return to desktop", |f| f.focus() == Some(desktop));
}
