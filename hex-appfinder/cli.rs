//! Module: hexface.hex_appfinder.cli
//! Purpose: Normalize the finder and legacy session entry points before opening any display.
//! Created: 2026-12-12
use super::Result;

pub(super) const HELP: &str = "hex-appfinder [OPTIONS]  —  Hexface application finder (HexTk)
  -c, --collapsed     Start in compact Run mode (the xfrun4 default)
  -t, --toggle-window Toggle a single service window
  -q, --quit          Stop the current service
  -r, --replace       Accepted for 4.20 compatibility, never displaces the owner
      --daemon        Keep the catalog ready without opening a window
      --disable-server  Open independently of the finder service
      --display NAME  Select an X11 display
      --config PATH   Use the Hexface display configuration
      --duration SEC  Limit the local process lifetime
      --status-file PATH  Write private dialog observations
  -V, --version       Print version information
  -h, --help          Show this help";

#[derive(Default, Debug, PartialEq)]
pub(super) struct Options {
    pub collapsed: bool,
    pub toggle: bool,
    pub daemon: bool,
    pub independent: bool,
    pub quit: bool,
    pub help: bool,
    pub version: bool,
    pub host: Vec<String>,
}

impl Options {
    pub fn parse(name: Option<&str>, args: impl Iterator<Item = String>) -> Result<Self> {
        let mut options = Self {
            collapsed: name == Some("xfrun4"),
            ..Self::default()
        };
        let mut args = args.peekable();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--applications" | "--replace" => (),
                "--help" | "--help-all" => options.help = true,
                "--version" => options.version = true,
                "--quit" => options.quit = true,
                "--collapsed" => options.collapsed = true,
                "--toggle-window" => options.toggle = true,
                "--daemon" => options.daemon = true,
                "--disable-server" => options.independent = true,
                "--" if args.peek().is_none() => break,
                _ if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 => {
                    for flag in arg[1..].chars() {
                        match flag {
                            'h' | '?' => options.help = true,
                            'V' => options.version = true,
                            'q' => options.quit = true,
                            't' => options.toggle = true,
                            'c' => options.collapsed = true,
                            'r' => (),
                            _ => return Err(format!("Unknown finder option -{flag}").into()),
                        }
                    }
                }
                _ => {
                    let (key, value) = arg
                        .split_once('=')
                        .map_or((arg.as_str(), None), |(k, v)| (k, Some(v.to_owned())));
                    if !matches!(
                        key,
                        "--display"
                            | "--config"
                            | "--prefix"
                            | "--status-file"
                            | "--duration"
                            | "--desktop-dir"
                    ) {
                        return Err(format!("Unexpected finder argument {arg}").into());
                    }
                    let value = value
                        .or_else(|| args.next())
                        .filter(|v| !v.is_empty() && !v.starts_with("--"))
                        .ok_or_else(|| format!("Missing value for {key}"))?;
                    if key == "--duration" && !(1..=86400).contains(&value.parse::<u64>()?) {
                        return Err("Finder duration must be 1 to 86400 seconds".into());
                    }
                    options.host.extend([key.to_owned(), value]);
                }
            }
        }
        Ok(options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn basename_and_short_flags_are_independent_of_option_values() {
        let opts = Options::parse(
            Some("xfrun4"),
            ["-rt", "--display=:42"].map(String::from).into_iter(),
        )
        .unwrap();
        assert!(opts.collapsed && opts.toggle);
        assert_eq!(opts.host, ["--display", ":42"]);
        let opts = Options::parse(
            Some("xfce4-appfinder"),
            ["--config", "xfrun4"].map(String::from).into_iter(),
        )
        .unwrap();
        assert!(!opts.collapsed);
    }
    #[test]
    fn invalid_options_do_not_start_a_service() {
        for arg in [
            "-x",
            "--display",
            "--daemon=no",
            "--duration=0",
            "--duration=abc",
            "xfrun4",
            "--install",
        ] {
            assert!(Options::parse(None, std::iter::once(arg.into())).is_err());
        }
    }
}
