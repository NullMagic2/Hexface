//! Module: hexface.tests.menu_caption_native
//! Purpose: Verify installed-SDK menu caption pixels and native child lifecycle at exact scales.
//! Created: 2026-12-09
//! Architecture: A private Xvfb runtime and independent XWD observer qualify real glyphs;
//! temporary output policy never touches a host display or user preferences.
use hexface::application::ApplicationRuntime;
use hexface::display_scaling::OutputScaleConfig;
use hexface::menu::{Menu, MenuEnvironment, MenuItem};
use hexface::scale_policy::{DisplayPolicy, ScalePolicyCommand};
use hexface::toolkit_init::GtkInitialization;
use hexface::{MenuButton, OwnedWidget, ScaleFactor, Window};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
const WAIT: Duration = Duration::from_secs(5);
const PUMP: Duration = Duration::from_millis(300);
struct Server {
    child: Child,
    display: String,
    root: PathBuf,
}
impl Server {
    fn new() -> Self {
        // Xvfb has no DRI3 presentation. Exercise the same native CPU path as the headless demo.
        hexface::set_gpu_preference(hexface::GpuPreference::Cpu);
        let root =
            std::env::temp_dir().join(format!("hexface-caption-native-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let mut child = Command::new("/usr/bin/Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                "800x600x24",
                "-nolisten",
                "tcp",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        Self {
            child,
            display: format!(":{}", line.trim()),
            root,
        }
    }
    fn input(&self, args: &[&str]) {
        assert!(
            Command::new("xdotool")
                .env("DISPLAY", &self.display)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    fn tooltip_pixels(&self, window: u32) -> (usize, usize) {
        let raw = Command::new("xwd")
            .env("DISPLAY", &self.display)
            .args(["-silent", "-id", &window.to_string()])
            .output()
            .unwrap();
        assert!(raw.status.success());
        let bytes = raw.stdout;
        let word = |i: usize| u32::from_be_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!(word(11), 32);
        let offset = word(0) as usize + word(19) as usize * 12;
        let stride = word(12) as usize;
        let (mut dark, mut light) = (0, 0);
        for y in 0..word(5) as usize {
            for x in 0..word(4) as usize {
                let i = offset + y * stride + x * 4;
                let pixel = u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
                let channels = [14, 15, 16].map(|n| {
                    let mask = word(n);
                    (pixel & mask) >> mask.trailing_zeros()
                });
                dark += usize::from(channels.iter().all(|c| *c < 128));
                light += usize::from(channels.iter().all(|c| *c > 220));
            }
        }
        (dark, light)
    }
    fn glyph_pixels(&self, window: u32) -> usize {
        let path = self.root.join("caption.xwd");
        assert!(
            Command::new("xwd")
                .env("DISPLAY", &self.display)
                .args(["-silent", "-id", &window.to_string(), "-out"])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let bytes = std::fs::read(path).unwrap();
        let word = |i: usize| u32::from_be_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!(word(11), 32);
        let offset = word(0) as usize + word(19) as usize * 12;
        let stride = word(12) as usize;
        let mut dark = 0;
        for y in 0..word(5) as usize / 2 {
            for x in 0..word(4) as usize {
                let i = offset + y * stride + x * 4;
                let pixel = u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
                if [14, 15, 16].into_iter().all(|n| {
                    let mask = word(n);
                    ((pixel & mask) >> mask.trailing_zeros()) < 128
                }) {
                    dark += 1;
                }
            }
        }
        dark
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn pump(runtime: &ApplicationRuntime) {
    let end = Instant::now() + PUMP;
    while Instant::now() < end {
        runtime.main_loop().main_iteration_do(false).unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn settle(runtime: &ApplicationRuntime, message: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + WAIT;
    while !ready() {
        assert!(Instant::now() < end, "{message}");
        pump(runtime);
    }
}
fn caption(item: &MenuItem) -> hexface::accelerator::AcceleratorLabel {
    item.button()
        .get_child()
        .unwrap()
        .downcast_ref::<hexface::accelerator::AcceleratorLabel>()
        .unwrap()
        .clone()
}
#[test]
fn native_menu_captions_paint_and_follow_map_unmap_at_five_exact_densities() {
    let server = Server::new();
    let runtime = ApplicationRuntime::default();
    let init = GtkInitialization::new(&runtime);
    let mut args = vec![
        "menu-caption-test".into(),
        "--display".into(),
        server.display.clone(),
    ];
    assert!(
        runtime
            .context()
            .wait_future(init.init_check(&mut args), WAIT)
            .unwrap()
    );
    let display = runtime.display_manager().get_default_display().unwrap();
    let styles = init.style_environment();
    let css = hexface::css::CssProvider::new();
    css.load_from_data("* { border: 0px solid transparent; color: #202020; } window, menu, menuitem { background-color: #ffffff; }",900).unwrap();
    styles.add_css_provider_for_screen(&display.get_default_screen().identity(), &css, 900);
    let environment = MenuEnvironment::default();
    environment.set_window_environment(&runtime.window_environment());
    let menu = Menu::new(&environment).unwrap();
    let item = MenuItem::new_with_label("Readable native caption").unwrap();
    let nested = MenuItem::new_with_label("Nested menu").unwrap();
    let submenu = Menu::new(&environment).unwrap();
    let child = MenuItem::new_with_label("Readable submenu caption").unwrap();
    submenu.shell().append(&child).unwrap();
    submenu.widget().show_all().unwrap();
    nested.set_submenu(Some(&submenu)).unwrap();
    menu.shell().append(&item).unwrap();
    menu.shell().append(&nested).unwrap();
    menu.widget().show_all().unwrap();
    let button = MenuButton::new();
    button.set_caption("Open menu").unwrap();
    button.set_popup(Some(&menu)).unwrap();
    let window = Window::with_environment(&runtime.window_environment()).unwrap();
    window.set_default_size(300, 180).unwrap();
    window.set_child(Some(&OwnedWidget::new(button))).unwrap();
    window.widget().show_all().unwrap();
    pump(&runtime);
    let output = display.get_primary_monitor().unwrap().snapshot().plug_name;
    let path = server.root.join("scales.json");
    for (n, d) in [(1, 1), (5, 4), (3, 2), (7, 4), (2, 1)] {
        let mut config = OutputScaleConfig::default();
        config
            .set(&output, Some(ScaleFactor::new(n, d).unwrap()))
            .unwrap();
        config.save(&path).unwrap();
        runtime
            .context()
            .wait_future(
                display.desktop_scale_policy(ScalePolicyCommand::Reconcile {
                    path: path.clone(),
                    claim: true,
                }),
                WAIT,
            )
            .unwrap()
            .unwrap();
        pump(&runtime);
        settle(&runtime, "window mapped before native input", || {
            window.widget().get_mapped()
        });
        let native = window.widget().get_window().unwrap();
        let geometry = runtime
            .context()
            .wait_future(native.get_geometry(), WAIT)
            .unwrap()
            .unwrap()
            .native
            .geometry;
        let origin = runtime
            .context()
            .wait_future(native.get_origin(), WAIT)
            .unwrap()
            .unwrap();
        let x = (i32::from(origin.native_x) + i32::from(geometry.width) / 2).to_string();
        let y = (i32::from(origin.native_y) + i32::from(geometry.height) / 2).to_string();
        server.input(&[
            "windowfocus",
            &native.native_window().id().to_string(),
            "mousemove",
            &x,
            &y,
            "click",
            "1",
        ]);
        settle(&runtime, "menu mapped after native input", || {
            menu.widget().get_mapped()
        });
        pump(&runtime);
        assert!(
            caption(&item).label().widget().get_mapped(),
            "caption not mapped at {n}/{d}"
        );
        assert!(caption(&item).label().take_render_error().is_none());
        let pixels = server.glyph_pixels(menu.widget().get_window().unwrap().native_window().id());
        assert!(pixels > 30, "missing caption pixels at {n}/{d}: {pixels}");
        server.input(&["key", "End", "Right"]);
        settle(&runtime, "submenu mapped after keyboard input", || {
            submenu.widget().get_mapped()
        });
        pump(&runtime);
        assert!(caption(&child).label().widget().get_mapped());
        server.input(&["key", "Escape", "Escape"]);
        settle(&runtime, "menus unmapped after escape", || {
            !menu.widget().get_mapped() && !submenu.widget().get_mapped()
        });
        pump(&runtime);
        assert!(!caption(&item).label().widget().get_mapped());
        assert!(!caption(&child).label().widget().get_mapped());
    }
    window.widget().destroy();
}

#[test]
fn native_tooltip_paints_caption_and_theme_at_five_exact_densities() {
    run_native_tooltip_scenario();
}

fn run_native_tooltip_scenario() {
    let server = Server::new();
    let runtime = ApplicationRuntime::default();
    let init = GtkInitialization::new(&runtime);
    let mut args = vec![
        "tooltip-paint-test".into(),
        "--display".into(),
        server.display.clone(),
    ];
    assert!(
        runtime
            .context()
            .wait_future(init.init_check(&mut args), WAIT)
            .unwrap()
    );
    let display = runtime.display_manager().get_default_display().unwrap();
    let css = hexface::css::CssProvider::new();
    css.load_from_data("window { background-color: #eeeeee; } tooltip { background-color: #ffffff; color: #202020; padding: 6px; border: 0px solid transparent; }", 900).unwrap();
    init.style_environment().add_css_provider_for_screen(
        &display.get_default_screen().identity(),
        &css,
        900,
    );
    let button = hexface::Button::new("Tooltip anchor");
    button
        .widget()
        .set_tooltip_text(Some("Readable tooltip caption"))
        .unwrap();
    let window = Window::with_environment(&runtime.window_environment()).unwrap();
    window.set_default_size(300, 180).unwrap();
    window
        .set_child(Some(&OwnedWidget::new(button.clone())))
        .unwrap();
    window.widget().show_all().unwrap();
    pump(&runtime);
    let output = display.get_primary_monitor().unwrap().snapshot().plug_name;
    let path = server.root.join("scales.json");
    for (n, d) in [(1, 1), (5, 4), (3, 2), (7, 4), (2, 1)] {
        let mut config = OutputScaleConfig::default();
        config
            .set(&output, Some(ScaleFactor::new(n, d).unwrap()))
            .unwrap();
        config.save(&path).unwrap();
        runtime
            .context()
            .wait_future(
                display.desktop_scale_policy(ScalePolicyCommand::Reconcile {
                    path: path.clone(),
                    claim: true,
                }),
                WAIT,
            )
            .unwrap()
            .unwrap();
        pump(&runtime);
        let native = window.widget().get_window().unwrap();
        let geometry = runtime
            .context()
            .wait_future(native.get_geometry(), WAIT)
            .unwrap()
            .unwrap()
            .native
            .geometry;
        server.input(&[
            "windowfocus",
            &native.native_window().id().to_string(),
            "mousemove",
            "--window",
            &native.native_window().id().to_string(),
            &(geometry.width / 2).to_string(),
            &(geometry.height / 2).to_string(),
        ]);
        let events = runtime.event_runtime().unwrap();
        settle(&runtime, "automatic tooltip maps", || {
            events
                .display_tooltip_service(&display.identity())
                .is_some_and(|s| s.is_visible())
        });
        let service = events.display_tooltip_service(&display.identity()).unwrap();
        pump(&runtime);
        let popup = service.tooltip_window();
        assert!(service.tooltip().label().widget().get_mapped());
        assert_eq!(
            popup.widget().get_window().unwrap().get_scale_factor(),
            ScaleFactor::new(n, d).unwrap()
        );
        let (dark, light) =
            server.tooltip_pixels(popup.widget().get_window().unwrap().native_window().id());
        assert!(
            dark > 30 && light > dark * 2,
            "tooltip must contain real caption ink over its theme background at {n}/{d}: dark={dark}, light={light}"
        );
        assert!(service.take_error().is_none());
        assert!(popup.widget().take_native_draw_error().is_none());
        service.hide();
        server.input(&["mousemove", "799", "599"]);
        pump(&runtime);
        assert!(!service.tooltip().label().widget().get_mapped());
    }
    window.widget().destroy();
}
