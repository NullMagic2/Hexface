use hexface_core::{
    ui::{
        Result,
        about::{About, License, SystemInfo},
        actions::{Actions, Descriptor},
        dialogs::{Notice, Prompt, Response},
        filename::{FilenameInput, Validity, validate},
        help::{self, Browser, Help, Status, Topic},
        placement::*,
    },
    utils::{launch::Startup, locale::Languages, resources::Resources},
};
use hextk::{
    Button, Label, MainContext, MainLoop, Window,
    accelerator::{ACCEL_CONTROL, ACCEL_SHIFT},
    accessibility::AccessibleRelationType,
    dialog::ResponseId,
};
use std::{
    cell::{Cell, RefCell},
    fs,
    ops::Deref,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

struct Tree(PathBuf);
impl Tree {
    fn new(id: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("hexface-ui-{}-{id}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
    fn put(&self, path: &str, value: &str) {
        let target = self.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, value).unwrap();
    }
}
impl Deref for Tree {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}
impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn confirmation_routes() -> Result<()> {
    let parent = Window::new();
    for severity in [Notice::Information, Notice::Warning, Notice::Error] {
        let p = Prompt::notice(Some(&parent), severity, "Notice", "Primary", "Details")?;
        let w = p.dialog().window();
        assert_eq!(
            w.widget().get_accessible()?.get_name().as_deref(),
            Some("Primary")
        );
        assert_eq!(w.get_default_button().unwrap().label(), "Close");
        p.dialog().response(ResponseId::CLOSE)?;
        assert_eq!(p.answer().unwrap().response, Response::Dismiss);
    }
    for (id, answer) in [
        (ResponseId::CANCEL, Response::Cancel),
        (ResponseId::DELETE_EVENT, Response::Cancel),
        (ResponseId::NONE, Response::Cancel),
        (ResponseId::CLOSE, Response::CloseTab),
        (ResponseId::YES, Response::CloseWindow),
    ] {
        let p = Prompt::close_tabs(Some(&parent), Some(3), Some(false))?;
        assert_eq!(
            p.choices().collect::<Vec<_>>(),
            [Response::Cancel, Response::CloseTab, Response::CloseWindow]
        );
        let w = p.dialog().window();
        assert_eq!(w.get_default_button().unwrap().label(), "Cancel");
        assert_eq!(
            w.get_focus()
                .unwrap()
                .downcast_ref::<Button>()
                .unwrap()
                .label(),
            "Cancel"
        );
        p.checkbox().unwrap().set_active(true)?;
        p.dialog().response(id)?;
        assert_eq!(p.answer().unwrap().response, answer);
        assert_eq!(p.answer().unwrap().checked, answer != Response::Cancel);
    }
    let p = Prompt::confirm(
        Some(&parent),
        "Delete",
        "Delete this?",
        "Permanent",
        "Delete",
    )?;
    p.dialog().close()?;
    assert_eq!(p.answer().unwrap().response, Response::Cancel);
    let p = Prompt::close_tabs(Some(&parent), None, None)?;
    parent.widget().destroy();
    assert_eq!(p.answer().unwrap().response, Response::Cancel);
    Ok(())
}

#[test]
fn help_redirect_and_preference() -> Result<()> {
    let root = Tree::new("help")?;
    let config = Resources::from_vars(&root, |key| {
        (key == "XDG_CONFIG_DIRS").then(|| root.join("system").into_os_string())
    })?;
    root.put(
        ".config/xfce4/help.rc",
        "auto-online=false\n[Other]\nKeep=1\n",
    );
    root.put(
        "browser",
        "#!/bin/sh\nprintf '%s\\n' \"$#\" \"$1\" > \"$0.capture\"\n",
    );
    let browser = root.join("browser");
    let capture = browser.with_extension("capture");
    fs::set_permissions(&browser, fs::Permissions::from_mode(0o700))?;
    let topic = Topic {
        component: Some("xfce4-panel"),
        page: Some("á & ?"),
        offset: Some("'#"),
        version: Some("4.20+dev"),
        locale: Some("pt_BR.UTF-8"),
    };
    assert_eq!(
        topic.uri(),
        "https://docs.xfce.org/help.php?version=4.20%2Bdev&locale=pt_BR&component=xfce4-panel&page=%C3%A1%20%26%20%3F&offset=%27%23"
    );
    let parent = Window::new();
    let start = || {
        Help::begin(
            Some(&parent),
            &config,
            &topic,
            Browser::Command(browser.clone()),
            Startup::None,
        )
    };
    let mut h = start()?;
    let prompt = h.prompt().unwrap();
    assert_eq!(
        prompt
            .dialog()
            .window()
            .get_default_button()
            .unwrap()
            .label(),
        "Read Online"
    );
    prompt.checkbox().unwrap().set_active(true)?;
    prompt.dialog().close()?;
    assert_eq!(h.poll()?, Status::Cancelled);
    assert!(!capture.exists() && !help::auto_online(&config)?);
    let mut h = start()?;
    let prompt = h.prompt().unwrap();
    prompt.checkbox().unwrap().set_active(true)?;
    prompt.dialog().response(ResponseId::YES)?;
    {
        wait_browser(&mut h, Status::Opened)?;
        assert_eq!(
            fs::read_to_string(&capture)?,
            format!("1\n{}\n", topic.uri())
        );
    }
    assert!(help::auto_online(&config)?);
    assert!(fs::read_to_string(root.join(".config/xfce4/help.rc"))?.contains("[Other]\nKeep=1"));
    let mut h = start()?;
    assert!(h.prompt().is_none());
    wait_browser(&mut h, Status::Opened)?;
    for handler in [Browser::Unavailable, Browser::Command("/bin/false".into())] {
        let mut h = Help::begin(Some(&parent), &config, &topic, handler, Startup::None)?;
        wait_browser(&mut h, Status::Failed)?;
        assert!(
            h.prompt()
                .unwrap()
                .dialog()
                .window()
                .widget()
                .get_accessible()?
                .get_name()
                .unwrap()
                .contains("manual")
        );
    }
    Ok(())
}
fn wait_browser(h: &mut Help, want: Status) -> Result<()> {
    let start = Instant::now();
    loop {
        let state = h.poll()?;
        if state != Status::Opening {
            assert_eq!(state, want);
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(4));
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}
#[test]
fn menu_and_toolbar() -> Result<()> {
    let w = Window::new();
    w.widget().show_all()?;
    let count = Rc::new(Cell::new(0));
    let c = count.clone();
    let item = Descriptor {
        id: "open",
        label: "Open",
        icon: Some("document-open"),
        tooltip: Some("Open a document"),
        accelerator: Some("<Control>o"),
        enabled: true,
    };
    let tab = Descriptor {
        id: "previous",
        label: "Previous tab",
        icon: None,
        tooltip: None,
        accelerator: Some("<Control><Shift>Tab"),
        enabled: true,
    };
    let actions = Actions::new(&w, None, &[item, tab], move |_| c.set(c.get() + 1))?;
    let key = w.accelerator_policy().parse("<Control>o").unwrap();
    let tool = actions.tool_button("open")?;
    let mut menu = actions.menu_item("open")?;
    for proxy in [&menu, &tool] {
        assert_eq!(
            proxy.widget_state().get_accessible()?.get_name().as_deref(),
            Some("Open")
        );
    }
    actions.set_enabled("open", false)?;
    for proxy in [&menu, &tool] {
        assert!(!proxy.widget_state().is_sensitive());
    }
    let _ = w.activate_accelerator(key)?;
    assert_eq!(count.get(), 0);
    actions.set_enabled("open", true)?;
    for i in 1..=3 {
        menu.widget_state().destroy();
        menu = actions.menu_item("open")?;
        assert!(w.activate_accelerator(key)?);
        assert_eq!(count.get(), i);
    }
    actions.set_label("open", "Open file")?;
    assert_eq!(
        tool.widget_state().get_accessible()?.get_name().as_deref(),
        Some("Open file")
    );
    assert!(actions.handle_tab(0xfe20, ACCEL_CONTROL));
    assert!(actions.handle_tab(0xff09, ACCEL_CONTROL | ACCEL_SHIFT));
    assert!(!actions.handle_tab(0xff09, 0));
    assert_eq!(count.get(), 5);
    menu.widget_state().show_all()?;
    tool.widget_state().show_all()?;
    menu.downcast_ref::<hextk::menu::ImageMenuItem>()
        .unwrap()
        .item()
        .activate()?;
    tool.downcast_ref::<hextk::tool_item::ToolButton>()
        .unwrap()
        .clicked()?;
    assert_eq!(count.get(), 7);
    drop(actions);
    assert!(!w.activate_accelerator(key)?);
    assert_eq!(count.get(), 7);
    Ok(())
}
#[test]
fn filename_edits() -> Result<()> {
    assert_eq!(validate("é🌿", Some(2)), Validity::Valid);
    assert_eq!(validate("é🌿x", Some(2)), Validity::TooLong);
    let main = MainLoop::new(MainContext::new());
    let label = Label::new("File name");
    let submit = Button::new("Save");
    let changes = Rc::new(RefCell::new(vec![]));
    let capture = changes.clone();
    let input = FilenameInput::new(&main, &label, &submit, Some("old"), Some(8), move |s| {
        capture.borrow_mut().push(s)
    })?;
    let entry = input.entry();
    assert_eq!(
        entry
            .widget()
            .get_accessible()?
            .relation_targets(AccessibleRelationType::LabelledBy)
            .len(),
        1
    );
    for (name, valid) in [
        ("", Validity::Empty),
        ("a/b", Validity::Separator),
        ("123456789", Validity::TooLong),
        ("  abc", Validity::Whitespace),
    ] {
        entry.set_text(name)?;
        assert_eq!(input.validity(), valid);
        assert_eq!(submit.widget().is_sensitive(), valid.allowed());
        assert_eq!(entry.activates_default(), valid.allowed());
    }
    assert!(input.warning_pending());
    assert_eq!(input.hint().text(), "");
    assert!(input.undo()?);
    assert_eq!(entry.get_text()?, "old");
    assert!(!input.warning_pending());
    entry.set_text("next ")?;
    let started = Instant::now();
    while input.warning_pending() {
        main.main_iteration_do(false)?;
        assert!(started.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(started.elapsed() >= Duration::from_millis(950));
    assert_eq!(input.hint().text(), Validity::Whitespace.message());
    entry.set_text(" x")?;
    assert!(input.warning_pending());
    entry.widget().destroy();
    assert!(!input.warning_pending());
    assert_eq!(changes.borrow().last(), Some(&Validity::Whitespace));
    Ok(())
}

#[test]
fn mixed_outputs() -> Result<()> {
    let dialog = Prompt::close_tabs(None, Some(4), None)?;
    dialog.show_on(Some(&hextk::application::ApplicationRuntime::default()))?;
    let w = dialog.dialog().window();
    for (n, d) in [(1, 1), (5, 4), (3, 2), (7, 4), (2, 1)] {
        let scale = hextk::ScaleFactor::new(n, d)?;
        let left = OutputViewport {
            name: "L".into(),
            output: physical_rect(-800., 0., 800., 600., scale)?,
            usable: physical_rect(-790., 30., 790., 570., scale)?,
            scale,
        };
        let right = OutputViewport {
            name: "R".into(),
            output: physical_rect(0., 0., 800., 600., scale)?,
            usable: physical_rect(0., 0., 800., 540., scale)?,
            scale,
        };
        let client = physical_rect(-820., 0., 460., 250., scale)?;
        let outputs = [left, right];
        assert_eq!(select_output(&outputs, client), Some(&outputs[0]));
        let survivor = select_output(&outputs[1..], client).unwrap();
        let rect = survivor.fit_client(client, client, (460., 250.), scale)?;
        assert_eq!(rect.intersection(survivor.usable), Some(rect));
        assert_eq!(rect.width(), 460 * n / d);
        assert_eq!(
            w.get_focus()
                .unwrap()
                .downcast_ref::<Button>()
                .unwrap()
                .label(),
            "Cancel"
        );
    }
    Ok(())
}

#[test]
fn about_and_system() -> Result<()> {
    let root = Tree::new("about")?;
    let languages = Languages::new("pt_BR");
    let empty = SystemInfo::collect(&root);
    assert!(empty.graphics.is_empty() && empty.os.is_none() && empty.vendor.is_none());
    root.put("usr/lib/os-release", "PRETTY_NAME=\"Example Linux\"\n");
    root.put("proc/cpuinfo", "model name : CPU A\n\nmodel name : CPU A\n");
    root.put("proc/meminfo", "MemTotal: 8388608 kB");
    root.put(
        "sys/class/drm/card2/device/uevent",
        "PCI_ID=abcd:0123\nDRIVER=test\n",
    );
    root.put("sys/class/drm/card0/device/product_name", "GPU Zero");
    root.put("sys/class/drm/card0-HDMI/device/product_name", "Ignore");
    let info = SystemInfo::collect(&root);
    assert_eq!(info.os.as_deref(), Some("Example Linux"));
    assert_eq!(info.processors["CPU A"], 2);
    assert_eq!(info.graphics, ["GPU Zero", "abcd:0123 (test)"]);
    assert!(
        info.summary(&languages.textdomain("hexface", &root))
            .contains("8.0 GiB")
    );
    // Two-entry GNU message catalog, independent of the host's installed languages.
    let keys = "Credits\0translator-credits\0";
    let first = "Créditos";
    let second = "Equipe de tradução";
    let translated = 60 + keys.len() as u32;
    let words = [
        0x950412de_u32,
        0,
        2,
        28,
        44,
        0,
        0,
        7,
        60,
        18,
        68,
        first.len() as u32,
        translated,
        second.len() as u32,
        translated + first.len() as u32 + 1,
    ];
    let mut catalog = words
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    catalog.extend(format!("{keys}{first}\0{second}\0").as_bytes());
    fs::create_dir_all(root.join("pt_BR/LC_MESSAGES"))?;
    fs::write(root.join("pt_BR/LC_MESSAGES/hexface.mo"), catalog)?;
    let parent = Window::new();
    let view = About::hexface(info).view(&parent, None, &languages, &root)?;
    present(
        &hextk::application::ApplicationRuntime::default(),
        &view.window(),
    )?;
    let stack = view.content().unwrap().stack.clone();
    assert_eq!(
        stack.child_by_name("credits").unwrap().title.as_deref(),
        Some(first)
    );
    assert_eq!(view.get_translator_credits().as_deref(), Some(second));
    stack.set_visible_child_name("credits")?;
    assert!(view.credits_initialized());
    for page in ["system", "license"] {
        stack.set_visible_child_name(page)?;
        assert!(
            stack
                .child_by_name(page)
                .unwrap()
                .object
                .downcast_ref::<hextk::ScrolledWindow>()
                .is_some()
        );
    }
    let domain = languages.textdomain("libxfce4util", &root);
    assert!(view.get_wrap_license());
    assert_eq!(
        view.get_license().as_deref(),
        Some(License::Lgpl.text(&domain).as_str())
    );
    for license in [License::Bsd, License::Gpl, License::Lgpl] {
        assert!(license.text(&domain).len() > 250);
    }
    view.window().widget().destroy();
    Ok(())
}
