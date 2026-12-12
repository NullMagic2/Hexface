use hex_power_management::manager::saver;
use hexface_core::{services::signals::Guard, utils};
fn main() -> std::process::ExitCode {
    utils::command(
        "hex-screensaver-command",
        "[--query] [--time] [--activate | --deactivate | --lock | --cycle | --poke | --exit] [--inhibit --application-name NAME --reason TEXT]",
        |args| {
            let guard = Guard::install(&[1, 2, 3, 15])?;
            Ok(saver::command(args, || guard.take().is_some())?)
        },
    )
}
