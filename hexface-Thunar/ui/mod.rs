//! Both native windows use the same page, navigation worker and path semantics.
use super::*;
use hexface_thunar::{Action, Browser, display, local_path, uri};
use std::{
    ffi::OsString,
    path::Path,
    sync::mpsc::{self, Receiver, SyncSender},
};
mod wayland;

pub fn command(mut args: impl Iterator<Item = OsString>) -> Result<()> {
    let mut location = None;
    let mut options = true;
    let mut host = Vec::new();
    let mut show = false;
    let mut list = false;
    while let Some(arg) = args.next() {
        if options {
            match arg.to_str() {
                Some("--") => {
                    options = false;
                    continue;
                }
                Some("--help" | "-h") => {
                    println!(
                        "hexface-thunar [--show-hidden] [--list] [--display DISPLAY] [--] [PATH|file:///URI]\nBrowse one local folder or reveal a file. This preview is read-only."
                    );
                    return Ok(());
                }
                Some("--version" | "-V") => {
                    println!("hexface-thunar {}", env!("CARGO_PKG_VERSION"));
                    return Ok(());
                }
                Some("--show-hidden") => {
                    show = true;
                    continue;
                }
                Some("--list") => {
                    list = true;
                    continue;
                }
                Some("--duration" | "--display" | "--status-file") => {
                    host.push(arg.into_string().unwrap());
                    host.push(
                        args.next()
                            .and_then(|s| s.into_string().ok())
                            .ok_or("Missing option value")?,
                    );
                    continue;
                }
                Some(s) if s.starts_with('-') => {
                    return Err(format!("Unsupported option {s}").into());
                }
                _ => (),
            }
        }
        if location.replace(arg).is_some() {
            return Err("Only one location per window is supported".into());
        }
    }
    let cwd = std::env::current_dir()?;
    let path = local_path(&cwd, &location.unwrap_or_else(|| ".".into()))?;
    if list {
        let browser = Browser::open(&path, show)?;
        let folder = browser.folder();
        let rows=folder.entries.iter().map(|e|Ok(serde_json::json!({"name":display(&e.name),"uri":uri(&folder.path.join(&e.name))?,
            "directory":e.directory,"link":e.link,"size":e.size}))).collect::<std::io::Result<Vec<_>>>()?;
        println!(
            "{}",
            serde_json::json!({"folder":uri(&folder.path)?,"items":rows,"selected":browser.selected(),"skipped":folder.skipped})
        );
        return Ok(());
    }
    host.extend([
        if show { "--files-all" } else { "--files" }.into(),
        uri(&path)?,
    ]);
    run_host(host.into_iter(), None)
}
const TOOLBAR: [&str; 7] = [
    "Back", "Forward", "Up", "Reload", "Hidden", "Previous", "Next",
];
const ROWS: usize = 10;
#[derive(Clone, Copy)]
enum Request {
    Go(Action),
    Page(bool),
    Move(bool),
    Activate,
}
struct Page {
    path: String,
    rows: Vec<String>,
    controls: [bool; 7],
    selected: Option<usize>,
    hidden: bool,
    status: String,
}
impl Page {
    fn read(b: &Browser, top: usize) -> Self {
        let f = b.folder();
        let n = f.entries.len();
        let rows = f
            .entries
            .iter()
            .skip(top)
            .take(ROWS)
            .map(|e| {
                let kind = match (e.directory, e.link) {
                    (true, true) => "Folder link",
                    (true, false) => "Folder",
                    (_, true) => "Link",
                    _ => "File",
                };
                format!("{kind}    {}", display(&e.name))
            })
            .collect::<Vec<_>>();
        let mut status = if n == 0 {
            "Empty folder".to_owned()
        } else {
            format!("Items {}–{} of {n}", top + 1, top + rows.len())
        };
        if f.skipped != 0 {
            status.push_str(&format!("   ·   {} unreadable", f.skipped))
        }
        if let Some(i) = b.selected() {
            let e = &f.entries[i];
            status.push_str(&format!("   ·   {}", display(&e.name)));
            if let Some(bytes) = e.size {
                status.push_str(&format!("   ·   {bytes} bytes"))
            }
        }
        Self {
            path: display(f.path.as_os_str()),
            rows,
            controls: [
                b.can_back(),
                b.can_forward(),
                f.path.parent().is_some(),
                true,
                true,
                top > 0,
                top + ROWS < n,
            ],
            selected: b
                .selected()
                .and_then(|i| i.checked_sub(top))
                .filter(|&i| i < ROWS),
            hidden: b.hidden(),
            status,
        }
    }
    fn label(&self, i: usize) -> String {
        if i == 4 && self.hidden {
            return "Hide hidden".into();
        }
        if i < TOOLBAR.len() {
            return TOOLBAR[i].into();
        }
        self.rows
            .get(i - TOOLBAR.len())
            .cloned()
            .unwrap_or_default()
    }
    fn enabled(&self, i: usize) -> bool {
        self.controls
            .get(i)
            .copied()
            .unwrap_or(i < TOOLBAR.len() + self.rows.len())
    }
    fn selected(&self, i: usize) -> bool {
        self.selected.is_some_and(|row| row + TOOLBAR.len() == i)
    }
}
struct View {
    send: SyncSender<Request>,
    receive: Receiver<std::io::Result<Page>>,
    page: Page,
    busy: bool,
}
impl View {
    fn start(path: PathBuf, hidden: bool) -> Result<Self> {
        let (send, rx) = mpsc::sync_channel(1);
        let (tx, receive) = mpsc::sync_channel(1);
        let label = display(path.as_os_str());
        std::thread::Builder::new()
            .name("thunar-navigation".into())
            .spawn(move || {
                let mut browser = match Browser::open(&path, hidden) {
                    Ok(b) => b,
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        return;
                    }
                };
                let mut top = browser.selected().unwrap_or(0) / ROWS * ROWS;
                let mut error = None;
                loop {
                    let mut page = Page::read(&browser, top);
                    if let Some(message) = error.take() {
                        page.status = message
                    }
                    if tx.send(Ok(page)).is_err() {
                        break;
                    }
                    let Ok(request) = rx.recv() else { break };
                    let n = browser.folder().entries.len();
                    let action = match request {
                        Request::Page(next) => {
                            top = if next && top + ROWS < n {
                                top + ROWS
                            } else if !next {
                                top.saturating_sub(ROWS)
                            } else {
                                top
                            };
                            continue;
                        }
                        Request::Move(down) if n > 0 => {
                            let i = browser
                                .selected()
                                .filter(|i| (top..top + ROWS).contains(i))
                                .map_or(top, |i| {
                                    if down {
                                        (i + 1).min(n - 1)
                                    } else {
                                        i.saturating_sub(1)
                                    }
                                });
                            browser.select(i);
                            top = i / ROWS * ROWS;
                            continue;
                        }
                        Request::Move(_) => continue,
                        Request::Activate => {
                            match browser.selected().filter(|i| (top..top + ROWS).contains(i)) {
                                Some(i) => Action::Enter(i),
                                None => continue,
                            }
                        }
                        Request::Go(Action::Enter(i)) => Action::Enter(top + i),
                        Request::Go(a) => a,
                    };
                    if let Err(e) = browser.navigate(action) {
                        error = Some(e.to_string());
                        continue;
                    }
                    top = browser.selected().unwrap_or(0) / ROWS * ROWS;
                }
            })?;
        Ok(Self {
            send,
            receive,
            page: Page {
                path: label,
                rows: vec![],
                controls: [false; 7],
                selected: None,
                hidden,
                status: "Reading folder…".into(),
            },
            busy: true,
        })
    }
    fn request(&mut self, r: Request) {
        if !self.busy && self.send.try_send(r).is_ok() {
            self.busy = true;
        }
    }
    fn click(&mut self, i: usize) {
        if !self.page.enabled(i) {
            return;
        }
        self.request(match i {
            0 => Request::Go(Action::Back),
            1 => Request::Go(Action::Forward),
            2 => Request::Go(Action::Up),
            3 => Request::Go(Action::Refresh),
            4 => Request::Go(Action::Hidden),
            5 => Request::Page(false),
            6 => Request::Page(true),
            i => Request::Go(Action::Enter(i - TOOLBAR.len())),
        })
    }
    fn update(&mut self) -> bool {
        if !self.busy {
            return false;
        }
        match self.receive.try_recv() {
            Ok(Ok(page)) => self.page = page,
            Ok(Err(e)) => self.page.status = e.to_string(),
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(_) => self.page.status = "Directory reader stopped".into(),
        }
        self.busy = false;
        true
    }
}
pub(super) fn open(app: &Rc<App>, path: PathBuf, hidden: bool) -> Result<()> {
    let root = column();
    let location = Label::new("");
    let status = Label::new("");
    for l in [&location, &status] {
        l.set_xalign(0.)?;
        l.set_line_wrap(true)?;
    }
    let toolbar = WidgetBox::new(BoxOrientation::Horizontal, 4);
    add(&root, OwnedWidget::new(toolbar.clone()), false)?;
    add(&root, OwnedWidget::new(location.clone()), false)?;
    let model = Rc::new(RefCell::new(View::start(path, hidden)?));
    let mut buttons = vec![];
    for i in 0..TOOLBAR.len() + ROWS {
        let b = Button::new("");
        let tool = i < TOOLBAR.len();
        b.widget().set_name(Some(&format!("thunar-{i}")))?;
        if !tool {
            b.set_xalign(0.)?;
        }
        let m = Rc::clone(&model);
        b.connect_clicked(move |_| m.borrow_mut().click(i))?;
        add(
            if tool { &toolbar } else { &root },
            OwnedWidget::new(b.clone()),
            tool,
        )?;
        buttons.push(b)
    }
    add(&root, OwnedWidget::new(status.clone()), false)?;
    let render = move |page: &Page| -> Result<()> {
        location.set_text(&page.path)?;
        status.set_text(&page.status)?;
        for (i, b) in buttons.iter().enumerate() {
            let s = page.label(i);
            b.set_label(if page.selected(i) {
                format!("›  {s}")
            } else {
                s.clone()
            })?;
            settings_access::name(&b.widget(), &s)?;
            b.widget().set_sensitive(page.enabled(i))?;
        }
        Ok(())
    };
    render(&model.borrow().page)?;
    let window = app.dialog("Hexface Thunar", &root)?;
    app.session_application
        .main_loop()
        .timeout_add(50, move || {
            if closed_window(&window) {
                return false;
            }
            if model.borrow_mut().update() {
                if let Err(e) = render(&model.borrow().page) {
                    eprintln!("Thunar display: {e}");
                }
            }
            true
        })?;
    Ok(())
}
pub(super) fn run(
    location: String,
    hidden: bool,
    app: Option<&Rc<App>>,
    duration: Option<u64>,
    status: Option<PathBuf>,
) -> Result<()> {
    let path = local_path(Path::new("/"), OsString::from(location).as_os_str())?;
    if let Some(app) = app {
        open(app, path, hidden)
    } else {
        wayland::run(View::start(path, hidden)?, duration, status)
    }
}
