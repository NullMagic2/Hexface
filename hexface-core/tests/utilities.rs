use hexface_core::utils::{
    kiosk::{KioskPolicy, PolicyIdentity},
    locale::{Languages, locale_match},
    rc::{Access::*, RcFile},
    resources::{
        Resource::{self, *},
        Resources,
    },
};
use std::{
    collections::BTreeMap,
    env, fs, io,
    ops::Deref,
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
};

struct Profile(PathBuf);
impl Deref for Profile {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
type Vars = BTreeMap<&'static str, String>;
impl Profile {
    fn new(name: &str) -> io::Result<Self> {
        let path = env::temp_dir().join(format!("hexface-utils-{}-{name}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
    fn vars(&self) -> Vars {
        let root = self.display();
        Vars::from([
            ("XDG_CONFIG_HOME", format!("{root}/user")),
            (
                "XDG_CONFIG_DIRS",
                format!("{root}/high/::{root}/high:relative:{root}/low"),
            ),
            ("XDG_DATA_DIRS", format!("{root}/data:/usr/share")),
            ("XDG_DATA_HOME", format!("{root}/local")),
        ])
    }
    fn resources(&self, vars: &Vars) -> io::Result<Resources> {
        Resources::from_vars(self, |k| vars.get(k).map(Into::into))
    }
    fn probe(&self, name: &str, vars: &Vars, args: &[&str]) -> String {
        let out = Command::new("/usr/bin/python3")
            .arg("-B")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("test_utilities.py"))
            .arg(&self.0)
            .arg(name)
            .args(args)
            .env_clear()
            .env("HOME", &self.0)
            .env("PATH", "/usr/bin:/bin")
            .env("LC_ALL", "C.UTF-8")
            .envs(vars)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }
    fn compare(&self, name: &str, vars: &Vars, observed: Vec<String>) {
        let reference = self.probe(name, vars, &[]);
        assert_eq!(
            observed,
            reference.split_terminator('\0').collect::<Vec<_>>(),
            "{name} {vars:?}"
        );
    }
    fn write(&self, file: &str, content: &str) -> io::Result<()> {
        let path = self.join(file);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, content)
    }
}
fn paths(out: &mut Vec<String>, paths: &[PathBuf]) {
    out.extend(paths.iter().map(|p| p.display().to_string()));
}
fn dirs(out: &mut Vec<String>, r: &Resources, kind: Resource) {
    paths(out, r.dirs(kind));
    out.push("|".into());
}
#[test]
fn ordered_resources_and_overrides() -> io::Result<()> {
    let p = Profile::new("resources")?;
    for f in [
        "user/hex-test/A.rc",
        "high/hex-test/A.rc",
        "low/hex-test/B.rc",
    ] {
        p.write(f, "")?;
    }
    for vars in [Vars::new(), p.vars()] {
        let mut r = p.resources(&vars)?;
        let mut out = vec![];
        for kind in [Data, Config, Cache, Icons, Themes] {
            dirs(&mut out, &r, kind);
        }
        {
            let mut first = r.push_path(Config, p.join("first"))?;
            dirs(&mut out, &first, Config);
            let second = first.push_path(Config, p.join("second"))?;
            dirs(&mut out, &second, Config);
            second.pop();
            dirs(&mut out, &first, Config);
        }
        dirs(&mut out, &r, Config);
        if !vars.is_empty() {
            paths(&mut out, &r.lookup_all(Config, "hex-test/A.rc")?);
            for unique in [false, true] {
                let mut list = r.matches(Config, "hex-test/?.rc", unique)?;
                list.sort();
                paths(&mut out, &list);
                out.push("|".into());
            }
            out.push(
                r.save_location(Config, "save/sub/file", false)?
                    .display()
                    .to_string(),
            );
        }
        p.compare("resources", &vars, out);
    }
    Ok(())
}
#[test]
fn user_saves_and_filtered_matches() -> io::Result<()> {
    let p = Profile::new("save")?;
    let r = p.resources(&p.vars())?;
    p.write("high/hex-test/local.rc", "system")?;
    p.write("user/hex-test/local.rc", "user")?;
    assert_eq!(
        r.lookup(Config, "hex-test/local.rc")?,
        Some(p.join("user/hex-test/local.rc"))
    );
    assert_eq!(
        r.lookup(Config, "hex-test/")?,
        Some(p.join("user/hex-test"))
    );
    assert!(r.lookup(Config, "hex-test/missing")?.is_none());
    assert_eq!(
        r.match_custom(Config, "hex-*/*.rc", true, |base, _| base.ends_with("high"))?,
        vec![PathBuf::from("hex-test/local.rc")]
    );
    let file = r.save_location(Config, "save/sub/file", false)?;
    assert!(!file.parent().unwrap().exists());
    assert_eq!(r.save_location(Config, "save/sub/file", true)?, file);
    let parent = file.parent().unwrap();
    assert_eq!(fs::metadata(parent)?.permissions().mode() & 0o777, 0o700);
    fs::set_permissions(parent, fs::Permissions::from_mode(0o555))?;
    assert_eq!(
        r.save_location(Config, "save/sub/file", true)
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    symlink(p.join("high"), p.join("user/redirect"))?;
    for name in [
        "redirect/bad/config",
        "../escape",
        "/etc/xdg/bad",
        "hex-test/local.rc/file",
    ] {
        assert!(r.save_location(Config, name, true).is_err());
    }
    assert!(!p.join("high/bad").exists());
    Ok(())
}

#[test]
fn typed_localized_rc() -> io::Result<()> {
    let p = Profile::new("rc")?;
    p.write("read.rc","[View]\nLabel=Base\nLabel[pt]=Idioma\nLabel[pt_BR]=Brasil\nLabel[fr]=Salut\nEmpty=\nEscaped=\\ leading\\nline\\tend\\ \nFlag=YeS\nOther=nonsense\nNumber=-42px\nBad=abc\nList=a\\nb;b;;c\\\\d;\n[Extra]\nKey=ok\n")?;
    for lang in ["pt_BR.UTF-8", "fr_CA", "zz:C:pt", "de:pt"] {
        let mut rc = RcFile::open(p.join("read.rc"), ReadOnly, Languages::new(lang))?;
        rc.set_group("View")?;
        assert!(rc.is_read_only() && rc.write("Flag", "no").is_err());
        assert!(rc.entries("Unknown").is_none());
        let mut out: Vec<_> = rc
            .groups()
            .into_iter()
            .chain(rc.entries("View").unwrap())
            .map(String::from)
            .collect();
        out.extend(
            [
                rc.read("Label").unwrap(),
                rc.untranslated("Label").unwrap(),
                rc.read("Empty").unwrap_or("fallback"),
                rc.read("Missing").unwrap_or("fallback"),
                rc.read("Escaped").unwrap(),
            ]
            .map(String::from),
        );
        out.extend(
            ["Flag", "Other", "Missing"].map(|key| u8::from(rc.boolean(key, true)).to_string()),
        );
        out.extend(["Number", "Bad", "Missing"].map(|key| rc.integer(key, 77).to_string()));
        out.extend(rc.list("List", ";").unwrap().into_iter().map(String::from));
        p.compare("rc", &Vars::from([("LANGUAGE", lang.to_string())]), out);
    }
    Ok(())
}
#[test]
fn layered_edits_and_rollback() -> io::Result<()> {
    let p = Profile::new("layered")?;
    let vars = p.vars();
    let r = p.resources(&vars)?;
    let high = "[View]\nMode=default\nOther=first\nFlag=no\n";
    let low = "[View]\nMode=backup\nOther=second\n";
    p.write("high/hex-test/app.rc", high)?;
    p.write("low/hex-test/app.rc", low)?;
    let open = |access| -> io::Result<RcFile> {
        let mut rc = RcFile::layered(&r, Config, "hex-test/app.rc", access, Languages::default())?;
        rc.set_group("View")?;
        Ok(rc)
    };
    let compare = |rc: &RcFile| {
        p.compare(
            "layered",
            &vars,
            ["Mode", "Other", "Flag"]
                .map(|key| rc.read(key).unwrap().to_owned())
                .to_vec(),
        )
    };
    compare(&open(ReadOnly)?);
    let mut rc = open(ReadWrite)?;
    rc.write("Mode", "custom")?;
    rc.close()?;
    let user = p.join("user/hex-test/app.rc");
    assert!(user.is_file());
    let untouched = "# keep\n[Extra]\nName=retain\nName[fr]=garder\n";
    fs::write(&user, format!("{untouched}[View]\nMode=custom\n"))?;
    let mut rc = open(ReadWrite)?;
    compare(&rc);
    rc.delete_group("Extra")?;
    rc.write("Mode", "dirty")?;
    assert!(rc.dirty() && !rc.has_group("Extra"));
    rc.rollback();
    assert!(!rc.dirty() && rc.has_group("Extra"));
    assert_eq!(rc.read("Mode"), Some("custom"));
    assert!(rc.delete_entry("Mode")?);
    assert_eq!(rc.read("Mode"), Some("default"));
    rc.write_bool("Flag", true)?;
    rc.write_int("Count", -700)?;
    rc.write_list("Items", &["a", "b", "", "c"], ";")?;
    let text = "  a\nb\t\\z  ";
    rc.write("Text", text)?;
    rc.flush()?;
    assert!(!rc.dirty());
    assert!(fs::read_to_string(&user)?.starts_with(untouched));
    let rc = open(ReadOnly)?;
    compare(&rc);
    assert!(rc.boolean("Flag", false));
    assert_eq!(rc.integer("Count", 0), -700);
    assert_eq!(rc.list("Items", ";").unwrap(), ["a", "b", "", "c"]);
    assert_eq!(rc.read("Text"), Some(text));
    let mut rc = open(ReadWrite)?;
    rc.write("Mode", "pending")?;
    fs::write(&user, "# external\n")?;
    assert!(rc.flush().is_err() && rc.dirty());
    assert_eq!(fs::read_to_string(&user)?, "# external\n");
    assert_eq!(fs::read_to_string(p.join("high/hex-test/app.rc"))?, high);
    assert_eq!(fs::read_to_string(p.join("low/hex-test/app.rc"))?, low);
    Ok(())
}
#[test]
fn language_paths_and_catalogs() -> io::Result<()> {
    let p = Profile::new("locale")?;
    p.write("file.pt_BR", "")?;
    fs::create_dir(p.join("dir.pt"))?;
    let reference = p.probe("catalogs", &Vars::new(), &[]);
    let mut out = vec![];
    for requested in ["pt_BR.UTF-8@desk", "pt_BR@desk", "pt", "C"] {
        for candidate in ["pt", "pt_BR", "pt_BR.UTF-8", "pt_BR@desk", "C"] {
            out.push(locale_match(requested, candidate).to_string());
        }
    }
    let lang = Languages::new("pt_BR.utf8");
    paths(
        &mut out,
        &[lang.file(&p.join("file")), lang.directory(&p.join("dir"))],
    );
    out.push(lang.textdomain("desk", &p).gettext("Open").to_owned());
    assert_eq!(out, reference.split_terminator('\0').collect::<Vec<_>>());
    assert_eq!(lang.textdomain("big", &p).gettext("Open"), "Abrir");
    p.write("pt/LC_MESSAGES/broken.mo", "junk")?;
    for domain in ["missing", "bad", "broken", "../desk"] {
        assert_eq!(lang.textdomain(domain, &p).gettext("Open"), "Open");
    }
    assert_eq!(
        Languages::new("C:pt")
            .textdomain("desk", &p)
            .gettext("Open"),
        "Open"
    );
    assert_eq!(
        lang.find_path(
            &format!("{}/%l/LC_MESSAGES/%N.%F", p.display()),
            "mo",
            "desk",
            false
        ),
        Some(p.join("pt/LC_MESSAGES/desk.mo"))
    );
    p.write("file.pt_BR@desk", "")?;
    assert_eq!(
        Languages::new("pt_BR@desk").file(&p.join("file")),
        p.join("file.pt_BR@desk")
    );
    Ok(())
}

#[test]
fn kiosk_query_and_real_identity() -> io::Result<()> {
    let p = Profile::new("kiosk")?;
    let id = PolicyIdentity::current()?;
    let user = &id.user;
    let group = id.groups.first().map_or("absent", String::as_str);
    assert!(KioskPolicy::load(&p, "panel")?.allows("Missing", user, &id.groups));
    p.write("kioskrc",&format!("[General]\nDefault=NONE\n[panel]\nNamed=somebody,{user}\nGroup=%{group}\nDenied=missing-user\nOverride=ALL\nEveryone=ALL\n"))?;
    p.write("panel.kioskrc", "Override=NONE\n")?;
    let caps = [
        "Named", "Group", "Denied", "Override", "Everyone", "Missing",
    ];
    let policy = KioskPolicy::load(&p, "panel")?;
    let mut output = String::from("MODULE \"panel\"\n");
    for capability in caps {
        let value = if policy.allows(capability, user, &id.groups) {
            "ALLOWED"
        } else {
            "DENIED"
        };
        output.push_str(&format!("  CAP \"{capability}\" = {value}\n"));
    }
    assert_eq!(output, p.probe("kiosk", &Vars::new(), &caps));
    assert!(!policy.allows("Group", user, &Default::default()));
    assert!(KioskPolicy::parse("panel", "[panel]\nBad=one\nBad=two", "").is_err());
    assert!(KioskPolicy::parse("../panel", "", "").is_err());
    assert!(KioskPolicy::parse("panel", "broken", "").is_err());
    symlink(p.join("panel.kioskrc"), p.join("alias.kioskrc"))?;
    assert!(KioskPolicy::load(&p, "alias").is_err());
    let cli = env!("CARGO_BIN_EXE_hexface-kiosk-query");
    let run = |exe: &str| {
        Command::new(exe)
            .env("USER", "imposter")
            .env("LOGNAME", "imposter")
            .args(["hexface-check", "Foo", "Bar"])
            .output()
    };
    let upstream = run("/usr/sbin/xfce4-kiosk-query")?;
    let actual = run(cli)?;
    assert!(actual.status.success() && upstream.status.success());
    assert_eq!(actual.stdout, upstream.stdout);
    assert!(
        !Command::new(cli)
            .args(["../panel", "Foo"])
            .output()?
            .status
            .success()
    );
    Ok(())
}
