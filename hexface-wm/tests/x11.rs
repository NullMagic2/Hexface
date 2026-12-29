//! Private X server only. The test runner owns the display, clients and manager.
use std::{
    process::{Child, Command},
    thread::sleep,
    time::{Duration, Instant},
};
use x11rb::{
    connection::Connection,
    protocol::{randr::ConnectionExt as _, xproto::*},
    wrapper::ConnectionExt as _,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
struct Stop(Child);
impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn wait(label: &str, mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "timeout waiting for {label}"
        );
        sleep(Duration::from_millis(20))
    }
}

#[test]
fn isolated_x11() -> Result<()> {
    let mut server = Stop(
        Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-nolisten",
                "tcp",
                "-screen",
                "0",
                "1024x768x24",
                "-noreset",
            ])
            .stdout(std::process::Stdio::piped())
            .spawn()?,
    );
    use std::io::BufRead;
    let mut number = String::new();
    std::io::BufReader::new(server.0.stdout.take().unwrap()).read_line(&mut number)?;
    let display = format!(":{}", number.trim().parse::<u16>()?);
    let (x, screen) = x11rb::connect(Some(&display))?;
    let root = x.setup().roots[screen].root;
    let atom = |name: &str| {
        x.intern_atom(false, name.as_bytes())
            .unwrap()
            .reply()
            .unwrap()
            .atom
    };
    let words = |w, name: &str| {
        x.get_property(false, w, atom(name), AtomEnum::ANY, 0, 64)
            .unwrap()
            .reply()
            .unwrap()
            .value32()
            .map(|v| v.collect::<Vec<_>>())
            .unwrap_or_default()
    };
    let wm = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_hexface-wm"));
        cmd.env("DISPLAY", &display).env("HEXFACE_VERANO", "ocaso");
        cmd
    };
    let _owner = Stop(wm().spawn()?);
    let input = |args: &str| {
        assert!(
            Command::new("xdotool")
                .env("DISPLAY", &display)
                .args(args.split_ascii_whitespace())
                .status()
                .unwrap()
                .success()
        );
    };
    wait("workarea", || {
        words(root, "_NET_WORKAREA").starts_with(&[0, 0, 1024, 768])
    });
    let check = words(root, "_NET_SUPPORTING_WM_CHECK");
    assert!(!wm().status()?.success());
    assert_eq!(words(root, "_NET_SUPPORTING_WM_CHECK"), check);
    let make = |title: &str, parent: Option<u32>| -> Result<u32> {
        let w = x.generate_id()?;
        x.create_window(
            0,
            w,
            root,
            140,
            150,
            400,
            270,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new(),
        )?;
        x.change_property8(
            PropMode::REPLACE,
            w,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            title.as_bytes(),
        )?;
        x.change_property32(
            PropMode::REPLACE,
            w,
            atom("WM_PROTOCOLS"),
            AtomEnum::ATOM,
            &[atom("WM_DELETE_WINDOW")],
        )?;
        if let Some(p) = parent {
            x.change_property32(
                PropMode::REPLACE,
                w,
                AtomEnum::WM_TRANSIENT_FOR,
                AtomEnum::WINDOW,
                &[p],
            )?;
        }
        Ok(w)
    };
    let dock = make("panel", None)?;
    x.change_property32(
        PropMode::REPLACE,
        dock,
        atom("_NET_WM_WINDOW_TYPE"),
        AtomEnum::ATOM,
        &[atom("_NET_WM_WINDOW_TYPE_DOCK")],
    )?;
    x.change_property32(
        PropMode::REPLACE,
        dock,
        atom("_NET_WM_STRUT"),
        AtomEnum::CARDINAL,
        &[0, 0, 0, 48],
    )?;
    // Keep the panel at the bottom edge, clear of the centered windows.
    x.configure_window(dock, &ConfigureWindowAux::new().x(0).y(704).width(1024).height(64))?;
    x.map_window(dock)?;
    wait("dock", || {
        words(root, "_NET_WORKAREA").starts_with(&[0, 0, 1024, 720])
    });
    x.change_property32(
        PropMode::REPLACE,
        dock,
        atom("_HEXFACE_PANEL_RESERVATION"),
        AtomEnum::CARDINAL,
        &[1, 4, 0, 704, 1024, 64],
    )?;
    wait("per-output reservation", || {
        words(root, "_HEXTK_OUTPUT_WORKAREAS") == [1, 0, 0, 1024, 768, 0, 0, 1024, 704]
    });
    let active = |w| words(root, "_NET_ACTIVE_WINDOW") == [w];
    let a = make("Window A", None)?;
    x.change_property8(
        PropMode::REPLACE,
        a,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        b"editor\0Editor\0",
    )?;
    x.change_property8(
        PropMode::REPLACE,
        a,
        AtomEnum::WM_COMMAND,
        AtomEnum::STRING,
        b"editor\0file.txt\0",
    )?;
    x.map_window(a)?;
    wait("first client", || active(a));
    let frame = x.query_tree(a)?.reply()?.parent;
    assert_ne!(frame, root);
    let geometry = || {
        let r = x.get_geometry(frame).unwrap().reply().unwrap();
        [r.x as u32, r.y as u32, r.width.into(), r.height.into()]
    };
    let original = geometry();
    // New windows open centered in the work area.
    assert_eq!(original, [312, 199, 400, 307]);
    let motif = atom("_MOTIF_WM_HINTS");
    x.change_property32(PropMode::REPLACE, a, motif, motif, &[2,0,0,0,0])?;
    wait("client titlebar", || geometry() == [312,236,400,270]);
    assert_eq!(words(a, "_NET_FRAME_EXTENTS"), [0,0,0,0]);
    assert_eq!(x.get_geometry(a)?.reply()?.y, 0);
    let gtk = atom("_GTK_FRAME_EXTENTS");
    x.change_property32(PropMode::REPLACE, a, gtk, AtomEnum::CARDINAL, &[0;4])?;
    x.delete_property(a, motif)?;
    x.configure_window(a, &ConfigureWindowAux::new().height(280))?;
    wait("zero GTK margins", || geometry() == [312,236,400,280]);
    x.configure_window(a, &ConfigureWindowAux::new().height(270))?;
    x.delete_property(a, gtk)?;
    wait("restore titlebar", || geometry() == original);
    assert_eq!(words(a, "_NET_FRAME_EXTENTS"), [0,0,hexface_wm::title_bar::HEIGHT as u32,0]);
    use hexface_wm::wm_session::{RESTORE, SNAPSHOT, transfer_layout};
    let mut book = transfer_layout(&display, 1, SNAPSHOT, None)?
        .unwrap()
        .book
        .unwrap();
    assert_eq!(book.windows.len(), 1);
    assert_eq!(book.windows[0].identity.command, ["editor", "file.txt"]);
    let before = book.clone();
    book.windows[0].normal = hextk::PixelRect::new(42, 65, 360, 280)?;
    assert!(transfer_layout(&display, 2, RESTORE, Some(book))?.is_some());
    wait("restored geometry", || geometry() == [42, 65, 360, 280]);
    assert!(transfer_layout(&display, 3, RESTORE, Some(before))?.is_some());
    wait("restored original layout", || geometry() == original);
    let b = make("Transient", Some(a))?;
    x.map_window(b)?;
    wait("transient", || active(b));
    x.destroy_window(b)?;
    wait("restore owner focus", || active(a));
    input("key super+2");
    wait("second workspace", || {
        words(root, "_NET_CURRENT_DESKTOP") == [1]
    });
    let c = make("Window C", None)?;
    x.map_window(c)?;
    wait("third client", || active(c));
    input("key alt+Tab");
    wait("Alt Tab", || {
        active(a) && words(root, "_NET_CURRENT_DESKTOP") == [0]
    });
    input("key super+Left");
    wait("left half", || geometry() == [0, 0, 512, 704]);
    input("key super+Down");
    wait("keyboard restore", || geometry() == original);
    for (key, target) in [
        ("super+Up", [0, 0, 1024, 704]),
        ("super+Right", [512, 0, 512, 704]),
        ("super+shift+Up", [512, 0, 512, 352]),
        ("super+shift+Left", [0, 0, 512, 352]),
        ("super+shift+Down", [0, 352, 512, 352]),
        ("super+Next", [512, 352, 512, 352]),
    ] {
        input(&format!("key {key}"));
        wait(key, || geometry() == target);
    }
    input("key super+Down");
    wait("original after multiple snaps", || geometry() == original);
    input("mousemove 580 217 mousedown 1 mousemove 680 267 mouseup 1");
    wait("free move", || geometry() == [412, 249, 400, 307]);
    input("mousemove 680 267 mousedown 1 mousemove 580 217 mouseup 1");
    wait("move back", || geometry() == original);
    input("mousemove 667 214 click 1");
    wait("maximize", || geometry() == [0, 0, 1024, 704]);
    input("mousemove 979 14 click 1");
    wait("restore", || geometry() == original);
    input("mousemove 580 217 mousedown 1 mousemove 1023 310");
    wait("preview", || {
        words(root, "_HEXTK_WM_SNAP_PREVIEW") == [512, 0, 512, 704]
    });
    // The Xvfb root is black. The center must show a blended Ocaso
    // accent, distinct from both the root and the opaque rim.
    let pixel = |xpos| {
        let image = x
            .get_image(ImageFormat::Z_PIXMAP, root, xpos, 340, 1, 1, u32::MAX)
            .unwrap()
            .reply()
            .unwrap();
        u32::from_ne_bytes(image.data.try_into().unwrap()) & 0xffffff
    };
    assert_eq!(pixel(513), 0xc1186c);
    assert_eq!(pixel(780), 0x30061b);
    input("key Escape mouseup 1");
    wait("cancel", || {
        words(root, "_HEXTK_WM_SNAP_PREVIEW").is_empty() && geometry() == original
    });
    input("mousemove 580 217 mousedown 1 mousemove 1023 310");
    wait("new preview", || {
        !words(root, "_HEXTK_WM_SNAP_PREVIEW").is_empty()
    });
    let preview = words(root, "_HEXTK_WM_SNAP_PREVIEW");
    input("mouseup 1");
    wait("commit", || {
        geometry().as_slice() == preview && words(root, "_HEXTK_WM_SNAP_PREVIEW").is_empty()
    });
    input("key super+Down");
    wait("drag restore", || geometry() == original);
    let randr = |args: &str| {
        assert!(
            Command::new("xrandr")
                .env("DISPLAY", &display)
                .args(args.split_ascii_whitespace())
                .status()
                .unwrap()
                .success()
        )
    };
    randr("--setmonitor Left 512/130x768/200+0+0 none");
    randr("--setmonitor Right 512/130x768/200+512+0 none");
    wait("monitor addition", || {
        words(root, "_HEXTK_OUTPUT_WORKAREAS").len() == 17
    });
    // The new right output keeps the window: its title bar starts at x 624.
    input("mousemove 700 217 mousedown 1 mousemove 1023 310");
    wait("other monitor", || {
        words(root, "_HEXTK_WM_SNAP_PREVIEW") == [768, 0, 256, 704]
    });
    input("mouseup 1");
    wait("second monitor snap", || geometry() == [768, 0, 256, 704]);
    input("key super+Down");
    wait("restore on new output", || {
        geometry() == [624, 199, 400, 307]
    });
    randr("--delmonitor Right");
    randr("--delmonitor Left");
    wait("monitor removal", || {
        words(root, "_HEXTK_OUTPUT_WORKAREAS").len() == 9
    });
    let before = geometry();
    let show = |on: u32| {
        let event = ClientMessageEvent::new(32, root, atom("_NET_SHOWING_DESKTOP"), [on, 0, 0, 0, 0]);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        x.send_event(false, root, mask, event).unwrap();
        x.flush().unwrap();
    };
    let shown = |on: u32, state: u32| {
        words(root, "_NET_SHOWING_DESKTOP") == [on]
            && words(a, "WM_STATE").first() == Some(&state)
            && active(if state == 1 { a } else { 0 })
    };
    show(1);
    wait("windows put away", || shown(1, 3));
    show(0);
    wait("windows brought back", || shown(0, 1) && geometry() == before);
    show(1);
    wait("put away again", || shown(1, 3));
    input("key alt+Tab");
    wait("picking a window ends the view", || shown(0, 1));
    let [x0, y0, _, _] = geometry();
    input(&format!("mousemove {} {} click 1", x0 + 325, y0 + 15));
    wait("minimized", || words(a, "WM_STATE").first() == Some(&3));
    input("key alt+Tab");
    wait("remap", || active(a) && words(a, "WM_STATE").first() == Some(&1));
    input(&format!(
        "mousemove {} {} mousedown 1 mousemove 1023 310",
        x0 + 110,
        y0 + 15
    ));
    wait("scale preview", || {
        !words(root, "_HEXTK_WM_SNAP_PREVIEW").is_empty()
    });
    let output = x.randr_get_screen_resources_current(root)?.reply()?.outputs[0];
    x.randr_change_output_property(
        output,
        atom("_HEX_TOOLKIT_SCALE"),
        AtomEnum::CARDINAL.into(),
        32,
        PropMode::REPLACE,
        2,
        &[5u32.to_ne_bytes(), 4u32.to_ne_bytes()].concat(),
    )?
    .check()?;
    wait("scale event", || {
        words(root, "_HEXTK_WM_SNAP_PREVIEW").is_empty()
            && words(a, "_NET_FRAME_EXTENTS") == [0, 0, 46, 0]
    });
    input("mouseup 1");
    // A window that opens under an open menu does not cover it, nor does raising it again.
    let menu = x.generate_id()?;
    x.create_window(
        0,
        menu,
        root,
        300,
        300,
        90,
        90,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new().override_redirect(1),
    )?;
    x.map_window(menu)?;
    let late = make("Late", None)?;
    x.map_window(late)?;
    wait("late window", || active(late));
    let late_frame = x.query_tree(late)?.reply()?.parent;
    let order = || {
        let tree = x.query_tree(root).unwrap().reply().unwrap().children;
        [frame, late_frame, dock, menu].map(|w| tree.iter().position(|t| *t == w).unwrap())
    };
    assert!(order().is_sorted(), "{:?}", order());
    input("key alt+Tab");
    wait("first window again", || active(a));
    let [first, second, panel, top] = order();
    assert!(second < first && first < panel && panel < top);
    x.destroy_window(late)?;
    x.destroy_window(menu)?;
    // A click on the desktop gives it the keyboard and still reaches it, for its own keys such as
    // Delete, and leaves it below the windows.
    let icons = make("Icons", None)?;
    x.change_property32(
        PropMode::REPLACE,
        icons,
        atom("_NET_WM_WINDOW_TYPE"),
        AtomEnum::ATOM,
        &[atom("_NET_WM_WINDOW_TYPE_DESKTOP")],
    )?;
    x.configure_window(icons, &ConfigureWindowAux::new().x(0).y(0).width(1024).height(768))?;
    let clicks = ChangeWindowAttributesAux::new().event_mask(EventMask::BUTTON_PRESS);
    x.change_window_attributes(icons, &clicks)?;
    x.map_window(icons)?;
    wait("desktop shown", || {
        let look = x.get_window_attributes(icons).unwrap().reply().unwrap();
        look.map_state == MapState::VIEWABLE
    });
    assert!(active(a));
    input("mousemove 5 600 click 1");
    wait("desktop has the keyboard", || {
        active(icons) && x.get_input_focus().unwrap().reply().unwrap().focus == icons
    });
    wait("desktop sees the click", || {
        matches!(x.poll_for_event().unwrap(),
            Some(x11rb::protocol::Event::ButtonPress(e)) if e.event == icons)
    });
    assert_eq!(x.query_tree(root)?.reply()?.children[0], icons);
    input("key alt+Tab");
    wait("window after the desktop", || active(a));
    x.destroy_window(icons)?;
    // A game covers the monitor without a title bar and without saying where. It stays whole when
    // the panel changes, and when it asks for other states while it is fullscreen.
    let whole = [0, 0, 1024, 768];
    let game = make("Game", None)?;
    x.configure_window(game, &ConfigureWindowAux::new().x(0).y(0).width(1024).height(768))?;
    x.change_property32(PropMode::REPLACE, game, motif, motif, &[2, 0, 0, 0, 0])?;
    x.map_window(game)?;
    wait("game", || active(game));
    let game_frame = x.query_tree(game)?.reply()?.parent;
    let place = || {
        let r = x.get_geometry(game_frame).unwrap().reply().unwrap();
        [r.x as u32, r.y as u32, r.width.into(), r.height.into()]
    };
    assert_eq!(place(), whole);
    let words_of = |name: &str| words(root, name);
    let reserve = |height: u32| {
        let words = [1, 4, 0, 768 - height, 1024, height];
        let name = atom("_HEXFACE_PANEL_RESERVATION");
        x.change_property32(PropMode::REPLACE, dock, name, AtomEnum::CARDINAL, &words).unwrap();
        wait("changed reservation", || {
            words_of("_HEXTK_OUTPUT_WORKAREAS").last() == Some(&(768 - height))
        });
    };
    reserve(32);
    assert_eq!(place(), whole);
    // The panel hides below the game, but the space for windows does not change.
    x.unmap_window(dock)?;
    x.flush()?;
    sleep(Duration::from_millis(200));
    assert_eq!(words_of("_HEXTK_OUTPUT_WORKAREAS").last(), Some(&736));
    x.map_window(dock)?;
    let ask = |action: u32, names: [&str; 2]| {
        let state = [action, atom(names[0]), atom(names[1]), 1, 0];
        let event = ClientMessageEvent::new(32, game, atom("_NET_WM_STATE"), state);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        x.send_event(false, root, mask, event).unwrap();
        x.flush().unwrap();
    };
    let maximize = ["_NET_WM_STATE_MAXIMIZED_VERT", "_NET_WM_STATE_MAXIMIZED_HORZ"];
    let fullscreen = ["_NET_WM_STATE_FULLSCREEN", "_NET_WM_STATE_FULLSCREEN"];
    let has = |name: &str| words(game, "_NET_WM_STATE").contains(&atom(name));
    ask(1, fullscreen);
    wait("fullscreen", || has(fullscreen[0]));
    ask(1, maximize);
    wait("maximized meanwhile", || has(maximize[0]));
    assert_eq!(place(), whole);
    ask(0, fullscreen);
    wait("maximized after that", || place() == [0, 0, 1024, 736]);
    ask(1, fullscreen);
    wait("fullscreen again", || place() == whole);
    ask(0, maximize);
    wait("not maximized", || !has(maximize[0]));
    assert_eq!(place(), whole);
    let settle = || {
        x.flush().unwrap();
        sleep(Duration::from_millis(200));
    };
    // It may take and drop its title bar while it is fullscreen.
    for (step, title) in [("title bar", 1), ("no title bar", 0)] {
        x.change_property32(PropMode::REPLACE, game, motif, motif, &[2, 0, title, 0, 0])?;
        settle();
        assert_eq!(place(), whole, "{step}");
    }
    // Another way to ask for the whole monitor is by size, also while maximized. Programs that
    // draw a title bar of their own stay above the panel.
    ask(0, fullscreen);
    ask(1, maximize);
    wait("maximized again", || place() == [0, 0, 1024, 736]);
    let size = ConfigureWindowAux::new().x(0).y(0).width(1024).height(768);
    let own_title = atom("_GTK_HIDE_TITLEBAR_WHEN_MAXIMIZED");
    x.change_property32(PropMode::REPLACE, game, own_title, AtomEnum::CARDINAL, &[1])?;
    x.configure_window(game, &size)?;
    settle();
    assert_eq!(place(), [0, 0, 1024, 736]);
    x.delete_property(game, own_title)?;
    x.configure_window(game, &size)?;
    wait("whole monitor by size", || place() == whole);
    x.destroy_window(game)?;
    wait("window below the game", || active(a));
    x.destroy_window(dock)?;
    wait("unreserve", || {
        words(root, "_NET_WORKAREA").starts_with(&[0, 0, 1024, 768])
    });
    let [left, top, width, _] = geometry();
    input(&format!(
        "mousemove {} {} click 1",
        left + width - 18,
        top + 16
    ));
    wait(
        "WM_DELETE_WINDOW",
        || matches!(x.poll_for_event().unwrap(),Some(x11rb::protocol::Event::ClientMessage(e)) if e.window==a&&e.data.as_data32()[0]==atom("WM_DELETE_WINDOW")),
    );
    Ok(())
}
