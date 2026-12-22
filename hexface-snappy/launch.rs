//! Module: hexface.snappy.launch
//! Purpose: Open Hexface's Snappy wherever the desktop would start a screenshot program.
//! Created: 2026-12-22
//! Architecture: Launchers, menus and shortcuts all pass their command through here, so pinned
//! icons and saved shortcuts keep working and no user setting is rewritten. Commands with any
//! other argument run the program they name.
use std::path::Path;

/// The entry of the separate GTK program and the one Hexface installs.
pub const STANDALONE_ENTRY: &str = "io.github.snappy.Capture.desktop";
pub const ENTRY: &str = "org.hexface.Snappy.desktop";
/// What Xfce binds to Print Screen until the user chooses something else.
const STOCK: [&[&str]; 3] = [
    &["xfce4-screenshooter"],
    &["xfce4-screenshooter", "-w"],
    &["xfce4-screenshooter", "-r"],
];

fn is_snappy(command: &[String]) -> bool {
    let Some((program, arguments)) = command.split_first() else {
        return false;
    };
    Path::new(program)
        .file_name()
        .is_some_and(|name| name == "snappy")
        && (arguments.is_empty() || arguments == ["--capture"])
}

fn own(command: Vec<String>) -> Vec<String> {
    let program = std::env::current_exe()
        .map(|path| path.with_file_name("hextk-desktop-session"))
        .ok()
        .filter(|path| path.is_file())
        .and_then(|path| path.into_os_string().into_string().ok());
    match program {
        Some(program) => vec![program, "--snappy".into()],
        None => command,
    }
}

/// The command a launcher starts.
pub fn application(command: Vec<String>) -> Vec<String> {
    if is_snappy(&command) {
        own(command)
    } else {
        command
    }
}

/// The command a keyboard shortcut starts. The desktop's stock one counts as Snappy here.
pub fn shortcut(command: Vec<String>) -> Vec<String> {
    if is_snappy(&command) || STOCK.iter().any(|stock| command == *stock) {
        own(command)
    } else {
        command
    }
}
