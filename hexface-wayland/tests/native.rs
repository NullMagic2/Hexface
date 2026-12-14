use hexface_wayland::{Role, Session};
use hextk::surface::RgbaPixel;
use std::{
    env, fs,
    path::PathBuf,
    process::{Child, Command},
    thread::sleep,
    time::{Duration, Instant},
};
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
fn tick(host: &mut Session) -> Result {
    host.poll()?;
    for t in host.pending() {
        let overlay = matches!(host.role(t.surface), Some(Role::Notification(_)));
        let [w, h] = hexface_wayland::surface_size(&t);
        host.present(&t, if overlay { &[[0, 0, 30, 30]] } else { &[] }, |x, y| {
            RgbaPixel::new(
                if x < w / 2 { 60 } else { 210 },
                if y < h / 2 { 120 } else { 20 },
                190,
                if overlay && (x >= 30 || y >= 30) {
                    0
                } else {
                    255
                },
            )
        })?;
    }
    sleep(Duration::from_millis(8));
    Ok(())
}
#[track_caller]
fn until(host: &mut Session, cond: impl Fn(&Session) -> bool) -> Result {
    let start = Instant::now();
    loop {
        tick(host)?;
        if cond(host) {
            return Ok(());
        }
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "Timed out at {:?}, seats {:?}",
            std::panic::Location::caller(),
            host.client().seats()
        );
    }
}
fn control(arg: &str) -> Result {
    assert!(
        Command::new(env::var("HEXTK_SWAYMSG")?)
            .arg(arg)
            .status()?
            .success()
    );
    Ok(())
}
struct Peer(Child, PathBuf);
impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Peer {
    fn start() -> Result<Self> {
        let path = PathBuf::from(env::var("XDG_RUNTIME_DIR")?).join("peer");
        let child = Command::new("python3")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../apps/hexface/tests/fixtures/wayland_input_peer.py"
            ))
            .arg(&path)
            .spawn()?;
        Ok(Self(child, path))
    }
    fn send(&self, n: u32, op: &str) -> Result {
        let temp = self.1.join("new.json");
        fs::write(
            &temp,
            format!(r#"{{"sequence":{n},"op":"{op}","x":110,"y":110}}"#),
        )?;
        fs::rename(temp, self.1.join("command.json"))?;
        for _ in 0..100 {
            if fs::read_to_string(self.1.join("status.json"))?
                .contains(&format!(r#""command": {n}"#))
            {
                return Ok(());
            }
            sleep(Duration::from_millis(10));
        }
        Err("Input peer timed out".into())
    }
}
fn launch(host: &mut Session, id: u32, seat: Option<u32>, token: bool) -> Result {
    let mut cmd = Command::new("/bin/sh");
    let check = if token {
        r#"test -n "$XDG_ACTIVATION_TOKEN" && test "$XDG_ACTIVATION_TOKEN" != inherited"#
    } else {
        r#"test -z "$XDG_ACTIVATION_TOKEN""#
    };
    cmd.env("XDG_ACTIVATION_TOKEN", "inherited")
        .env("DESKTOP_STARTUP_ID", "old")
        .args([
            "-c",
            &format!(r#"test -z "$DESKTOP_STARTUP_ID$DISPLAY" && {check}"#),
        ]);
    let watch = host.launch(id, seat, &mut cmd)?;
    assert!(
        watch
            .completion
            .recv_timeout(Duration::from_secs(2))??
            .success(),
        "Unexpected launch environment, expected token {token}"
    );
    Ok(())
}
#[test]
#[ignore = "Use tools/check_hexface_wayland.sh with a private compositor"]
fn native() -> Result {
    assert_eq!(env::var("HEXTK_WAYLAND_PRIVATE")?, "1");
    assert!(env::var_os("DISPLAY").is_none());
    let inventory = Command::new(env!("CARGO_BIN_EXE_hexface-wayland"))
        .arg("--outputs")
        .output()?;
    assert!(inventory.status.success());
    let outputs = String::from_utf8(inventory.stdout)?;
    assert!(
        outputs
            .lines()
            .any(|s| s.starts_with("HEADLESS-2 ") && s.ends_with("scale=1.5")),
        "{outputs}"
    );
    let mut h = Session::connect(true)?;
    let out = |name: &str| {
        h.client()
            .outputs()
            .into_iter()
            .find(|o| o.name == name)
            .unwrap()
            .global
    };
    let (one, two) = (out("HEADLESS-1"), out("HEADLESS-2"));
    let a = h.background(one)?;
    let b = h.background(two)?;
    let overlay = h.notification(one)?;
    until(&mut h, |h| {
        [a, b, overlay]
            .iter()
            .all(|&i| h.client().configured(i).is_some())
            && h.client().configured(b).unwrap().geometry.scale_120 == 180
    })?;
    for scale in [120, 150, 180, 210, 240, 120, 180] {
        control(&format!(
            "output HEADLESS-2 scale {}",
            f64::from(scale) / 120.
        ))?;
        until(&mut h, |h| {
            h.client()
                .configured(b)
                .is_some_and(|t| t.geometry.scale_120 == scale)
        })?;
        assert_eq!(h.client().configured(a).unwrap().geometry.scale_120, 120);
    }
    let before = h.client().configured(b).unwrap();
    control("output HEADLESS-2 transform flipped-90")?;
    until(&mut h, |h| {
        h.client()
            .configured(b)
            .is_some_and(|t| t.geometry.transform % 2 == 1)
    })?;
    assert!(h.present(&before, &[], |_, _| unreachable!()).is_err());
    // Sample actual screen pixels to catch transposition or reflection errors
    // that cannot be detected from the buffer dimensions alone.
    for _ in 0..8 {
        tick(&mut h)?;
    }
    let image = Command::new(env::var("HEXTK_GRIM")?)
        .args(["-o", "HEADLESS-2", "-s", "1", "-t", "ppm", "-"])
        .output()?;
    assert!(image.status.success());
    let mut parts = image.stdout.splitn(4, |&b| b == b'\n');
    assert_eq!(parts.next(), Some(b"P6".as_slice()));
    let dims: Vec<usize> = std::str::from_utf8(parts.next().unwrap())?
        .split_whitespace()
        .map(str::parse)
        .collect::<std::result::Result<_, _>>()?;
    assert!(dims[0] < dims[1]);
    assert_eq!(parts.next(), Some(b"255".as_slice()));
    let pixels = parts.next().unwrap();
    for (x, r) in [(1, 60), (3, 210)] {
        for (y, g) in [(1, 120), (3, 20)] {
            let pos = 3 * ((dims[1] * y / 4) * dims[0] + dims[0] * x / 4);
            assert_eq!(&pixels[pos..pos + 3], &[r, g, 190]);
        }
    }
    let peer = Peer::start()?;
    until(&mut h, |h| {
        h.client().seats().iter().any(|s| s.pointer && s.keyboard)
            && peer.1.join("status.json").exists()
    })?;
    let seat = h
        .client()
        .seats()
        .into_iter()
        .find(|s| s.pointer)
        .unwrap()
        .id;
    peer.send(1, "press")?;
    until(&mut h, |h| h.press(seat).is_some_and(|r| r.surface() == a))?;
    let popup = h.menu(seat, [110, 110, 1, 1], [120, 80])?;
    until(&mut h, |h| h.client().configured(popup).is_some())?;
    peer.send(2, "release")?;
    h.close(popup)?;
    h.close(overlay)?;
    control("focus output HEADLESS-1")?;
    let app = h.application("App Finder", "org.hexface.AppFinder", [320, 200])?;
    until(&mut h, |h| {
        h.client().configured(app).is_some()
            && h.client()
                .seats()
                .iter()
                .any(|s| s.keyboard_focus == Some(app))
    })?;
    launch(&mut h, app, None, false)?;
    peer.send(3, "press")?;
    until(&mut h, |h| {
        h.press(seat).is_some_and(|r| r.surface() == app)
    })?;
    h.copy(seat, [("text/plain".into(), b"Hexface".to_vec())].into())?;
    launch(&mut h, app, Some(seat), true)?;
    launch(&mut h, app, Some(seat), false)?;
    peer.send(4, "release")?;
    until(&mut h, |h| h.client().selection_offer(seat).is_some())?;
    let mut transfer = h.paste(seat, "text/plain")?;
    let start = Instant::now();
    loop {
        tick(&mut h)?;
        if let Some(bytes) = transfer.poll(h.client())? {
            assert_eq!(bytes, b"Hexface");
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(2));
    }
    peer.send(5, "press")?;
    until(&mut h, |h| h.press(seat).is_some())?;
    sleep(Duration::from_millis(2100));
    assert!(h.press(seat).is_none());
    launch(&mut h, app, Some(seat), false)?;
    peer.send(6, "release")?;
    h.close(app)?;
    peer.send(7, "press")?;
    until(&mut h, |h| h.press(seat).is_some_and(|r| r.surface() == a))?;
    let menu = h.menu(seat, [110, 110, 1, 1], [120, 80])?;
    until(&mut h, |h| h.client().configured(menu).is_some())?;
    drop(peer);
    until(&mut h, |h| !h.client().seats().iter().any(|s| s.pointer))?;
    until(&mut h, |h| h.role(menu).is_none())?;
    control("output HEADLESS-2 disable")?;
    until(&mut h, |h| h.role(b).is_none())?;
    h.close(a)?;
    Ok(())
}
