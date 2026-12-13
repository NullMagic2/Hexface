//! Visual screensaver. The session locker owns authentication.
use hex_power_management::manager::saver;
use hexface_core::{services::signals::Guard, utils};
fn main() -> std::process::ExitCode {
    utils::command("hex-screensaver", "[--daemon]", |args| {
        if args == ["--authenticate"] {
            return Ok(saver::lock::helper()?);
        }
        if args == ["--lock-worker"] {
            return Ok(saver::lock::run()?);
        }
        if let [flag, name, id] = args {
            if flag == "--visual" {
                return Ok(saver::play(id.parse()?, name)?);
            }
        }
        if let [flag, id] = args {
            if flag == "--preview" {
                return Ok(saver::preview(id)?);
            }
            if flag == "--popsquares" {
                return Ok(saver::popsquares(id.parse()?)?);
            }
        }
        if !args.is_empty() && args != ["--daemon"] {
            return Err("expected --daemon".into());
        }
        let guard = Guard::install(&[1, 2, 3, 15])?;
        Ok(saver::serve(|| guard.take().is_some())?)
    })
}
