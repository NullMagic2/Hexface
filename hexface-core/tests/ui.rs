use hexface_core::ui::accessibility::{AccessibleRelationType, WidgetAccessibility};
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
            w.widget().desktop_accessible()?.get_name().as_deref(),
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
                .desktop_accessible()?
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
            proxy.widget_state().desktop_accessible()?.get_name().as_deref(),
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
        tool.widget_state().desktop_accessible()?.get_name().as_deref(),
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
    tool.downcast_ref::<hextk::action::ActionProxy>()
        .unwrap()
        .activate()?;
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
            .desktop_accessible()?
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
    let credits = view.page("credits").unwrap();
    assert_eq!(credits.button.label(), first);
    assert!(credits.label.text().contains(second));
    credits.button.clicked()?;
    assert!(credits.scrolled.widget().is_visible());
    assert!(!view.page("main").unwrap().scrolled.widget().is_visible());
    for key in ["system", "license"] {
        let page = view.page(key).unwrap();
        page.button.clicked()?;
        assert!(page.scrolled.widget().is_visible());
        assert!(!credits.scrolled.widget().is_visible());
        assert!(page.label.line_wrap());
    }
    let domain = languages.textdomain("libxfce4util", &root);
    assert_eq!(
        view.page("license").unwrap().label.text(),
        License::Lgpl.text(&domain)
    );
    for license in [License::Bsd, License::Gpl, License::Lgpl] {
        assert!(license.text(&domain).len() > 250);
    }
    view.close()?;
    assert!(view.window().widget().is_destroyed());
    Ok(())
}

#[test]
fn live_controls() -> Result<()> {
    use hexface_core::ui::{
        accessibility,
        layout::{Grid, GridAttachment},
    };
    use hextk::OwnedWidget;
    let win = Window::new();
    win.set_title(Some("Hexface control test"))?;
    let grid = Grid::new();
    let label = Label::new("Save settings");
    let button = Button::new("Apply");
    label_control(&label, &button.widget())?;
    let name = label.widget().desktop_accessible()?;
    let control = button.widget().desktop_accessible()?;
    let label_id = grid.attach_object(
        OwnedWidget::new(label.clone()),
        GridAttachment::new(0, 0, 1, 1)?,
    )?;
    grid.attach_object(
        OwnedWidget::new(button.clone()),
        GridAttachment::new(1, 0, 1, 1)?,
    )?;
    let next = Button::new_with_mnemonic("_Cancel");
    grid.attach_object(
        OwnedWidget::new(next.clone()),
        GridAttachment::new(2, 0, 1, 1)?,
    )?;
    win.set_child(Some(&OwnedWidget::new(grid.clone())))?;
    win.widget().show_all()?;
    grid.widget().size_allocate(hextk::GdkRectangle {
        x: 0,
        y: 0,
        width: 180,
        height: 32,
    })?;
    assert!(button.widget().allocated_width() > 0);
    assert!(next.widget().allocated_width() > 0);
    button.widget().grab_focus()?;
    use hextk::widget::WidgetFocusDirection;
    assert!(
        grid.widget()
            .child_focus(WidgetFocusDirection::TabForward)?
    );
    assert!(next.widget().is_focus());
    assert!(
        grid.widget()
            .child_focus(WidgetFocusDirection::TabBackward)?
    );
    assert!(button.widget().is_focus());
    let tree = accessibility::snapshot(&win);
    let (id, node) = tree
        .nodes
        .iter()
        .find(|(_, n)| n.role() == accesskit::Role::Button)
        .unwrap();
    assert_eq!(tree.focus, *id);
    assert_eq!(node.label(), Some("Save settings"));
    assert_eq!(node.labelled_by().len(), 1);
    if std::env::var_os("HEXFACE_TEST_ATSPI").is_some() {
        let main = MainLoop::new(MainContext::new());
        let activated = Rc::new(Cell::new(false));
        let clicked = activated.clone();
        button.connect_clicked(move |_| clicked.set(true))?;
        accessibility::install(&main, &win)?;
        let mut reader = std::process::Command::new("/usr/bin/python3")
            .arg("-c")
            .arg(include_str!("read_atspi.py"))
            .spawn()?;
        let start = Instant::now();
        loop {
            main.main_iteration_do(false)?;
            if let Some(status) = reader.try_wait()? {
                assert!(status.success());
                break;
            }
            if start.elapsed() > Duration::from_secs(12) {
                let _ = reader.kill();
                let _ = reader.wait();
                return Err("AT-SPI reader timed out".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        while !activated.get() && start.elapsed() < Duration::from_secs(4) {
            main.main_iteration_do(false)?;
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            activated.get(),
            "AT-SPI button activation did not reach the widget"
        );
    }
    grid.remove(label_id)?;
    label.widget().destroy();
    assert!(name.is_defunct());
    assert!(
        control
            .relation_targets(AccessibleRelationType::LabelledBy)
            .is_empty()
    );
    win.widget().destroy();
    Ok(())
}
