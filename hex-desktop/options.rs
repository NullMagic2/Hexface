//! Module: hexface.hex_desktop.options
//! Purpose: Admit typed startup options and the frozen xfdesktop CLI action precedence.
//! Created: 2026-12-09
//! Architecture: Parsing is pure; help/version do not inspect a bus, display or filesystem.
use super::Result;
use std::path::PathBuf;
const MAX_ARGUMENTS: usize = 64;
const MAX_TEXT_BYTES: usize = 4096;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    X11,
    Wayland,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Quit,
    Reload,
    Next,
    Menu(bool),
    Arrange,
    Debug(bool),
}
impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Self::Quit => "quit",
            Self::Reload => "reload",
            Self::Next => "next",
            Self::Menu(_) => "menu",
            Self::Arrange => "arrange",
            Self::Debug(_) => "debug",
        }
    }
    pub fn remote_only(self) -> bool {
        !matches!(self, Self::Debug(_))
    }
    pub fn parameter(self) -> Option<bool> {
        match self {
            Self::Menu(value) | Self::Debug(value) => Some(value),
            _ => None,
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Options {
    pub backend: Option<Backend>,
    pub display: Option<String>,
    pub config: Option<PathBuf>,
    pub duration: Option<u64>,
    pub status_file: Option<PathBuf>,
    pub disable_wm_check: bool,
    pub action: Option<Action>,
    pub required: Vec<super::capabilities::Feature>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Invocation {
    Help,
    Version,
    Capabilities(Option<Backend>),
    Run(Options),
}
pub fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Invocation> {
    let arguments = arguments.into_iter().collect::<Vec<_>>();
    if arguments.len() > MAX_ARGUMENTS
        || arguments
            .iter()
            .any(|a| a.len() > MAX_TEXT_BYTES || a.chars().any(char::is_control))
    {
        return Err("Too many, oversized or invalid hex-desktop arguments".into());
    }
    let mut expanded = Vec::new();
    for argument in arguments {
        if argument.starts_with("--") && argument.contains('=') {
            let (name, value) = argument.split_once('=').unwrap();
            if matches!(
                name,
                "--backend"
                    | "--display"
                    | "--config"
                    | "--status-file"
                    | "--duration"
                    | "--require-feature"
            ) {
                expanded.extend([name.to_owned(), value.to_owned()]);
            } else {
                expanded.push(argument);
            }
        } else if argument.starts_with('-') && !argument.starts_with("--") && argument.len() > 2 {
            if !argument[1..].chars().all(|c| "hVQRNMWAedD".contains(c)) {
                return Err(format!("Unknown hex-desktop argument {argument}").into());
            }
            expanded.extend(argument[1..].chars().map(|c| format!("-{c}")));
        } else {
            expanded.push(argument);
        }
    }
    if expanded.len() > MAX_ARGUMENTS * 2 {
        return Err("Too many expanded hex-desktop options".into());
    }
    let arguments = expanded;
    let mut options = Options {
        backend: None,
        display: None,
        config: None,
        duration: None,
        status_file: None,
        disable_wm_check: false,
        action: None,
        required: vec![],
    };
    let mut actions = [false; 8];
    let mut help = false;
    let mut version = false;
    let mut capabilities = false;
    let mut arguments = arguments.into_iter();
    while let Some(argument) = arguments.next() {
        let mut value = || {
            arguments
                .next()
                .ok_or_else(|| format!("Missing value for {argument}"))
        };
        match argument.as_str() {
            "--help" | "-h" => help = true,
            "--capabilities" => capabilities = true,
            "--require-feature" => options
                .required
                .push(super::capabilities::Feature::parse(&value()?)?),
            "--version" | "-V" => version = true,
            "--quit" | "-Q" => actions[0] = true,
            "--reload" | "-R" => actions[1] = true,
            "--next" | "-N" => actions[2] = true,
            "--menu" | "-M" => actions[3] = true,
            "--windowlist" | "-W" => actions[4] = true,
            "--arrange" | "-A" => actions[5] = true,
            "--enable-debug" | "-e" => actions[6] = true,
            "--disable-debug" | "-d" => actions[7] = true,
            "--disable-wm-check" | "-D" => options.disable_wm_check = true,
            "--backend" => {
                options.backend = Some(match value()?.as_str() {
                    "x11" => Backend::X11,
                    "wayland" => Backend::Wayland,
                    _ => return Err("Backend must be x11 or wayland".into()),
                })
            }
            "--display" => {
                let text = value()?;
                if text.is_empty() {
                    return Err("Display must not be empty".into());
                }
                options.display = Some(text);
            }
            "--config" => {
                let text = value()?;
                if text.is_empty() {
                    return Err("Configuration path must not be empty".into());
                }
                options.config = Some(text.into());
            }
            "--status-file" => {
                let text = value()?;
                if text.is_empty() {
                    return Err("Status path must not be empty".into());
                }
                options.status_file = Some(text.into());
            }
            "--duration" => {
                let seconds = value()?.parse::<u64>()?;
                if seconds == 0 || seconds > 86400 {
                    return Err("Duration must be 1–86400 seconds".into());
                }
                options.duration = Some(seconds);
            }
            _ => return Err(format!("Unknown hex-desktop argument {argument}").into()),
        }
    }
    if help {
        return Ok(Invocation::Help);
    }
    if version {
        return Ok(Invocation::Version);
    }
    if capabilities {
        return Ok(Invocation::Capabilities(options.backend));
    }
    options.action = actions.iter().position(|a| *a).map(|i| {
        [
            Action::Quit,
            Action::Reload,
            Action::Next,
            Action::Menu(true),
            Action::Menu(false),
            Action::Arrange,
            Action::Debug(true),
            Action::Debug(false),
        ][i]
    });
    Ok(Invocation::Run(options))
}
