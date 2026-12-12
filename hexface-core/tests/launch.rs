use hexface_core::utils::{
    desktop::{Exec, Fields, parse_arguments, terminal_argv, unescape_value},
    files::{mkdir_hierarchy, shared_thumbnail_path},
    launch::{self, Feedback, Startup},
    text::{expand_current, expand_variables, prefix, quote_argument, remove_controls},
    trust::{Gvfs, checksum, is_trusted, set_trusted},
};
use std::{
    env, fs, io,
    ops::Deref,
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    time::Duration,
};
const PY: &str = "/usr/bin/python3";
const PROBE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/test_launch.py");
struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> io::Result<Self> {
        let p = env::temp_dir().join(format!("hexface-m07-{}-{name}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&p)?;
        Ok(Self(p))
    }
}
impl Deref for Temp {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn split(bytes: Vec<u8>) -> Vec<String> {
    String::from_utf8(bytes)
        .unwrap()
        .split_terminator('\0')
        .map(String::from)
        .collect()
}
fn reference(mode: &str, args: &[&str]) -> Vec<String> {
    let mut cmd = Command::new(PY);
    if mode != "approval" {
        cmd.env_clear()
            .env("HOME", "/tmp/home space")
            .env("VALUE", "inherited")
            .env("SECOND", "two")
            .env("LC_ALL", "C.UTF-8")
            .env("GIO_USE_VFS", "local");
    }
    let out = cmd.args(["-B", PROBE, mode]).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{mode} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    split(out.stdout)
}
#[test]
fn approval_metadata() -> io::Result<()> {
    if let Some(mode) = env::var_os("HEXFACE_M07_PRIVATE") {
        let root = PathBuf::from(env::var_os("HOME").unwrap());
        assert!(
            root.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("hexface-m07-")
        );
        let file = root.join("sample.desktop");
        let path = file.to_str().unwrap();
        fs::write(&file, b"example launcher")?;
        let digest = checksum(&file)?;
        if mode == "local" {
            assert_eq!(
                is_trusted(&Gvfs, &file).unwrap_err().kind(),
                io::ErrorKind::Unsupported
            );
            assert_eq!(
                set_trusted(&Gvfs, &file, Some(&digest)).unwrap_err().kind(),
                io::ErrorKind::Unsupported
            );
            return Ok(());
        }
        assert!(!is_trusted(&Gvfs, &file)?);
        set_trusted(&Gvfs, &file, Some(&digest))?;
        assert!(is_trusted(&Gvfs, &file)?);
        assert_eq!(reference("approval", &[path]), [digest.as_str(), "1"]);
        fs::write(&file, b"edited")?;
        assert!(!is_trusted(&Gvfs, &file)?);
        assert!(set_trusted(&Gvfs, &file, Some(&digest)).is_err());
        assert_eq!(reference("approval", &[path])[1], "0");
        assert_eq!(reference("approval", &[path, "1"])[1], "1");
        assert!(is_trusted(&Gvfs, &file)?);
        let replacement = root.join("replacement");
        fs::write(&replacement, b"replacement")?;
        fs::rename(replacement, &file)?;
        assert!(!is_trusted(&Gvfs, &file)?);
        assert_eq!(reference("approval", &[path])[1], "0");
        set_trusted(&Gvfs, &file, Some(&checksum(&file)?))?;
        set_trusted(&Gvfs, &file, None)?;
        assert_eq!(reference("approval", &[path])[1], "0");
        symlink(&file, root.join("alias"))?;
        assert!(!is_trusted(&Gvfs, &root.join("alias"))?);
        return Ok(());
    }
    for mode in ["local", "gvfs"] {
        let p = Temp::new(mode)?;
        let mut cmd = Command::new("dbus-run-session");
        cmd.arg("--")
            .arg(env::current_exe()?)
            .args(["--exact", "approval_metadata", "--nocapture"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LC_ALL", "C.UTF-8")
            .env("HOME", &p.0)
            .env("HEXFACE_M07_PRIVATE", mode)
            .env(
                "DBUS_SYSTEM_BUS_ADDRESS",
                "unix:path=/nonexistent-m07-system",
            );
        for (var, subdir) in [
            ("XDG_DATA_HOME", "data"),
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_CACHE_HOME", "cache"),
            ("XDG_RUNTIME_DIR", "runtime"),
        ] {
            mkdir_hierarchy(&p.join(subdir), 0o700)?;
            cmd.env(var, p.join(subdir));
        }
        if mode == "local" {
            cmd.env("GIO_USE_VFS", "local");
        }
        assert!(cmd.status()?.success(), "{mode}");
    }
    Ok(())
}
#[test]
fn home_and_variables() -> io::Result<()> {
    let cases = [
        r#"~/a $VALUE$SECOND "$VALUE" '$SECOND' \$SECOND"#,
        "~root/a dir=~/space ./~other ~missing-user/foo",
        "a$MISSING/b $$ $! $1 $VALUE_$SECOND",
        "~",
        "foo~ ~/dir/~",
        r#"work="~/hello world""#,
    ];
    let outputs = cases.map(|case| {
        expand_variables(
            case,
            "/tmp/home space",
            |k| match k {
                "VALUE" => Some("first value".into()),
                "SECOND" => Some("two".into()),
                _ => None,
            },
            |name| (name == "root").then(|| "/root".to_owned()),
        )
        .unwrap()
    });
    assert_eq!(outputs.to_vec(), reference("expand", &cases));
    assert_eq!(
        expand_current("~root/bin/$HOME", &[("HOME", "$literal")])?,
        "/root/bin/$literal"
    );
    assert!(
        expand_variables("$BIG", "/", |_| Some("x".repeat(1024 * 1024 + 1)), |_| None).is_err()
    );
    Ok(())
}
#[test]
fn unicode_and_quotes() -> io::Result<()> {
    let cases = [
        "",
        "🌿é\n世界\t!\u{7f}",
        "a\u{1}\u{1f}b",
        r#"a "quoted" 'word' \"#,
        "$x ; * %U",
    ];
    let mut result = vec![];
    for case in cases {
        for limit in [-1isize, 0, 2, 5] {
            result.push(remove_controls(case, usize::try_from(limit).ok()));
            result.push(prefix(case, limit).to_owned());
        }
        let quoted = quote_argument(case)?;
        result.push(quoted.clone());
        result.extend(parse_arguments(&quoted, None)?);
    }
    assert_eq!(result, reference("text", &cases));
    assert!(quote_argument("a\0b").is_err());
    Ok(())
}
#[test]
fn desktop_field_arguments() -> io::Result<()> {
    let escapes = [r"a\sb\nc\td\re\\f\q", r"\;\"];
    assert_eq!(
        escapes.map(unescape_value).to_vec(),
        reference("unescape", &escapes)
    );
    let uris = [
        "file:///tmp/o%27ne%20item".to_owned(),
        "https://example.org/a%20b".into(),
        "file:///tmp/second".into(),
    ];
    let (icon, name, uri) = ("icon name", "L'été %i", "file:///tmp/my%20app.desktop");
    for command in [
        r#"recorder "two words" '' %% --name=%c %i %k %F %U"#,
        "recorder %u %f %Z %x --end=%",
        "recorder %i %U %k",
    ] {
        let parsed = Exec::parse(command)?;
        for chosen in [&uris[..], &uris[1..], &uris[0..0]] {
            let (icon, name, uri) = if chosen.is_empty() {
                ("", "", "")
            } else {
                (icon, name, uri)
            };
            let fields = Fields {
                uris: chosen,
                icon: Some(icon),
                name: Some(name),
                location: Some(uri),
            };
            let mut input = vec![command, icon, name, uri];
            input.extend(chosen.iter().map(String::as_str));
            assert_eq!(parsed.expand(&fields)?, reference("desktop", &input));
        }
    }
    let fields = Fields {
        name: Some("x' --bad ; %i"),
        ..Default::default()
    };
    assert_eq!(
        Exec::parse("app \"%c\"")?.expand(&fields)?,
        ["app", "x' --bad ; %i"]
    );
    assert!(Exec::parse("app '").is_err());
    Ok(())
}
#[test]
fn directory_and_thumbnail_identity() -> io::Result<()> {
    let p = Temp::new("files")?;
    let dir = p.join("rust/a/b");
    let native = p.join("native/a/b");
    let uris = [
        "file:///tmp/a%20dir/test%20file.png",
        "file:///tmp/a%20dir/test%25.png",
        "sftp://server/a.jpg",
        "https://host/a.jpg",
    ];
    let mut args = vec![native.to_str().unwrap()];
    args.extend(uris);
    let mut result = vec![];
    for _ in 0..2 {
        mkdir_hierarchy(&dir, 0o700)?;
        result.push("1".to_owned());
    }
    for uri in uris {
        result.push(
            shared_thumbnail_path(uri, "normal")?
                .unwrap_or_default()
                .display()
                .to_string(),
        );
    }
    assert_eq!(result, reference("files", &args));
    assert_eq!(
        fs::metadata(&dir)?.permissions().mode(),
        fs::metadata(&native)?.permissions().mode()
    );
    fs::write(dir.join("file"), "")?;
    assert!(mkdir_hierarchy(&dir.join("file/nested"), 0o700).is_err());
    assert!(shared_thumbnail_path(uris[0], "../escape").is_err());
    Ok(())
}

#[test]
fn spawn_feedback_and_completion() -> io::Result<()> {
    let p = Temp::new("spawn")?;
    let output = p.join("argv");
    let cwd = p.join("working directory");
    mkdir_hierarchy(&cwd, 0o700)?;
    let terminal = p.join("xdg-terminal-exec");
    fs::write(&terminal, "#!/bin/sh\nexport MARK=terminal\nexec \"$@\"\n")?;
    fs::set_permissions(&terminal, fs::Permissions::from_mode(0o700))?;
    let timeout = Duration::from_secs(5);
    for in_terminal in [false, true] {
        let args = [
            "",
            "hé🌱",
            r#"an 'argument' in "quotes""#,
            "$HOME ; *",
            "one two",
        ];
        let mut argv = vec![
            PY.into(),
            PROBE.into(),
            "record".into(),
            if in_terminal {
                "wait".into()
            } else {
                "immediate".into()
            },
        ];
        argv.extend(args.map(String::from));
        if in_terminal {
            argv = terminal_argv(argv, |name| {
                (name == "xdg-terminal-exec").then(|| terminal.clone())
            })?;
        }
        let mut cmd = launch::command(&argv, Some(&cwd))?;
        cmd.env_clear()
            .env("OUTPUT", &output)
            .env("MARK", "direct")
            .env("DISPLAY", ":stale")
            .env("XDG_ACTIVATION_TOKEN", "stale")
            .env("DESKTOP_STARTUP_ID", "stale");
        let (send, recv) = mpsc::channel();
        let feedback = Feedback::new(move || {
            let _ = send.send(());
        });
        let (context, feedback, vars) = if in_terminal {
            (
                Startup::Wayland {
                    token: Some("seat-token".into()),
                },
                feedback.with_timeout(Duration::from_millis(5)),
                ["terminal", "", "", "seat-token"],
            )
        } else {
            (
                Startup::X11 {
                    display: ":43".into(),
                    id: Some("test_TIME2".into()),
                },
                feedback,
                ["direct", ":43", "test_TIME2", ""],
            )
        };
        let watch = launch::spawn(&mut cmd, context, Some(feedback))?;
        recv.recv_timeout(timeout).unwrap();
        assert!(recv.recv_timeout(timeout).is_err());
        if in_terminal {
            assert!(matches!(
                watch.completion.try_recv(),
                Err(mpsc::TryRecvError::Empty)
            ));
            fs::write(cwd.join("release"), b"")?;
        }
        let status = watch.completion.recv_timeout(timeout).unwrap()?;
        assert_eq!(status.code(), Some(7));
        assert!(matches!(
            watch.completion.recv_timeout(timeout),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
        let mut expected = vec![cwd.to_str().unwrap()];
        expected.extend(vars);
        expected.extend(args);
        assert_eq!(split(fs::read(&output)?), expected);
        fs::remove_file(&output)?;
    }
    let missing = p.join("missing");
    let mut cmd = launch::command(&[missing.display().to_string()], Some(&missing))?;
    assert!(cmd.get_current_dir().is_none());
    let (send, recv) = mpsc::channel();
    assert!(
        launch::spawn(
            &mut cmd,
            Startup::None,
            Some(Feedback::new(move || {
                let _ = send.send(());
            }))
        )
        .is_err()
    );
    assert_eq!(recv.iter().count(), 1);
    Ok(())
}
