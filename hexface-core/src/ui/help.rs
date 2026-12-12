//! The redirect service describes the pinned upstream manuals. The URI
//! is a single argument throughout, including when using exo-open.
use super::{
    Result,
    dialogs::{Notice, Prompt, Response},
};
use crate::utils::{
    launch::{self, Startup, Watch},
    locale::Languages,
    rc::{Access, RcFile},
    resources::{Resource, Resources},
};
use hextk::{Window, window::WeakWindow};
use std::{
    env, io, os::unix::fs::PermissionsExt, path::PathBuf, process::Command,
    sync::mpsc::TryRecvError,
};

const RC: &str = "xfce4/help.rc";
#[derive(Default)]
pub struct Topic<'a> {
    pub component: Option<&'a str>,
    pub page: Option<&'a str>,
    pub offset: Option<&'a str>,
    pub version: Option<&'a str>,
    pub locale: Option<&'a str>,
}
fn encode(value: &str) -> String {
    use std::fmt::Write;
    let mut encoded = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            encoded.push(char::from(b));
        } else {
            let _ = write!(encoded, "%{b:02X}");
        }
    }
    encoded
}
impl Topic<'_> {
    pub fn uri(&self) -> String {
        let locale = self
            .locale
            .map(String::from)
            .or_else(|| {
                ["LC_ALL", "LC_MESSAGES", "LANG"]
                    .into_iter()
                    .find_map(|key| env::var(key).ok().filter(|s| !s.is_empty()))
            })
            .unwrap_or_else(|| "C".into());
        let locale = locale.split('.').next().unwrap_or("C");
        let mut uri = format!(
            "https://docs.xfce.org/help.php?version={}&locale={}",
            encode(self.version.unwrap_or("4.20")),
            encode(locale)
        );
        for (key, value) in [
            ("component", self.component),
            ("page", self.page),
            ("offset", self.offset),
        ] {
            if let Some(value) = value {
                uri.push_str(&format!("&{key}={}", encode(value)));
            }
        }
        uri
    }
}
pub fn auto_online(resources: &Resources) -> io::Result<bool> {
    let rc = RcFile::layered(
        resources,
        Resource::Config,
        RC,
        Access::ReadOnly,
        Languages::default(),
    )?;
    Ok(rc.boolean("auto-online", false))
}
pub fn set_auto_online(resources: &Resources, value: bool) -> io::Result<()> {
    let mut rc = RcFile::layered(
        resources,
        Resource::Config,
        RC,
        Access::ReadWrite,
        Languages::default(),
    )?;
    rc.write_bool("auto-online", value)?;
    rc.close()
}
pub enum Browser {
    Default,
    Command(PathBuf),
    Unavailable,
}
impl Browser {
    fn launch(&self, uri: &str, startup: Startup) -> io::Result<Watch> {
        let missing = || {
            io::Error::new(
                io::ErrorKind::NotFound,
                "No web browser handler is available",
            )
        };
        let mut cmd = match self {
            Self::Unavailable => return Err(missing()),
            Self::Command(path) => Command::new(path),
            Self::Default => {
                let dirs = env::var_os("PATH").ok_or_else(missing)?;
                let resolve = |program: &str| {
                    env::split_paths(&dirs)
                        .filter(|d| d.is_absolute())
                        .map(|d| d.join(program))
                        .find(|p| {
                            p.metadata()
                                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                        })
                };
                if let Some(exo) = resolve("exo-open") {
                    let mut cmd = Command::new(exo);
                    cmd.args(["--launch", "WebBrowser"]);
                    cmd
                } else {
                    Command::new(resolve("xdg-open").ok_or_else(missing)?)
                }
            }
        };
        cmd.arg(uri);
        launch::spawn(&mut cmd, startup, None)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Asking,
    Opening,
    Opened,
    Cancelled,
    Failed,
}
pub struct Help {
    runtime: Option<hextk::application::ApplicationRuntime>,
    uri: String,
    resources: Resources,
    parent: Option<WeakWindow>,
    prompt: Option<Prompt>,
    launch: Option<(Browser, Startup)>,
    watch: Option<Watch>,
    status: Status,
}
impl Help {
    pub fn begin(
        parent: Option<&Window>,
        resources: &Resources,
        topic: &Topic<'_>,
        browser: Browser,
        startup: Startup,
    ) -> Result<Self> {
        Self::begin_on(None, parent, resources, topic, browser, startup)
    }
    pub fn begin_on(
        runtime: Option<&hextk::application::ApplicationRuntime>,
        parent: Option<&Window>,
        resources: &Resources,
        topic: &Topic<'_>,
        browser: Browser,
        startup: Startup,
    ) -> Result<Self> {
        let mut help = Self {
            runtime: runtime.cloned(),
            uri: topic.uri(),
            resources: resources.clone(),
            parent: parent.map(Window::downgrade),
            prompt: None,
            launch: Some((browser, startup)),
            watch: None,
            status: Status::Asking,
        };
        if auto_online(resources)? {
            help.open()?;
        } else {
            let prompt = Prompt::online(parent)?;
            prompt.show_on(runtime)?;
            help.prompt = Some(prompt);
        }
        Ok(help)
    }
    pub fn uri(&self) -> &str {
        &self.uri
    }
    pub fn prompt(&self) -> Option<&Prompt> {
        self.prompt.as_ref()
    }
    fn fail(&mut self, text: &str) -> Result<()> {
        self.status = Status::Failed;
        let parent = self
            .parent
            .as_ref()
            .and_then(WeakWindow::upgrade)
            .filter(|w| !w.widget().is_destroyed());
        if parent.is_none() && self.parent.is_some() {
            return Ok(());
        }
        let prompt = Prompt::notice(
            parent.as_ref(),
            Notice::Error,
            "Online help",
            "Could not open the online manual",
            text,
        )?;
        prompt.show_on(self.runtime.as_ref())?;
        self.prompt = Some(prompt);
        Ok(())
    }
    fn open(&mut self) -> Result<()> {
        if self
            .parent
            .as_ref()
            .is_some_and(|p| p.upgrade().is_none_or(|w| w.widget().is_destroyed()))
        {
            self.status = Status::Cancelled;
            return Ok(());
        }
        let Some((browser, startup)) = self.launch.take() else {
            return Ok(());
        };
        match browser.launch(&self.uri, startup) {
            Ok(child) => {
                self.watch = Some(child);
                self.status = Status::Opening;
            }
            Err(e) => self.fail(&format!("Check your default web browser. {e}"))?,
        }
        Ok(())
    }
    /// Poll from the UI loop. Keep the handle alive while an error is displayed.
    pub fn poll(&mut self) -> Result<Status> {
        if self.status == Status::Asking {
            if let Some(answer) = self.prompt.as_ref().and_then(Prompt::answer) {
                self.prompt = None;
                if answer.response != Response::Confirm {
                    self.status = Status::Cancelled;
                    return Ok(self.status);
                }
                if answer.checked {
                    if let Err(error) = set_auto_online(&self.resources, true) {
                        self.fail(&format!("Could not save your help preference. {error}"))?;
                        return Ok(self.status);
                    }
                }
                self.open()?;
            }
        }
        if let Some(watch) = &self.watch {
            let result = watch.completion.try_recv();
            if matches!(result, Err(TryRecvError::Empty)) {
                return Ok(Status::Opening);
            }
            self.watch = None;
            if matches!(result,Ok(Ok(code)) if code.success()) {
                self.status = Status::Opened;
            } else {
                self.fail("The browser could not open the page. Check your default browser and try again.")?;
            }
        }
        Ok(self.status)
    }
}
