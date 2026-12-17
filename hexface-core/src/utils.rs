//! Shared headless facilities for Hexface.
pub mod desktop;
pub mod files;
pub mod kiosk;
pub mod launch;
pub mod locale;
pub mod rc;
pub mod resources;
pub mod text;
pub mod trust;
pub mod user_dirs;
use std::{env, process::ExitCode};

pub fn command(
    name: &str,
    usage: &str,
    run: impl FnOnce(&[String]) -> Result<(), Box<dyn std::error::Error>>,
) -> ExitCode {
    let Ok(args) = env::args_os()
        .skip(1)
        .map(|s| s.into_string())
        .collect::<Result<Vec<_>, _>>()
    else {
        eprintln!("{name} requires UTF-8 arguments");
        return ExitCode::from(2);
    };
    if let [option] = args.as_slice() {
        match option.as_str() {
            "-h" | "--help" => {
                println!(
                    "Usage: {name} {usage}\n  -h, --help     Show help\n  -V, --version  Show version"
                );
                return ExitCode::SUCCESS;
            }
            "-V" | "--version" => {
                println!("{name} (hexface-core) {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            _ => {}
        }
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{name}: {error}");
            ExitCode::FAILURE
        }
    }
}
