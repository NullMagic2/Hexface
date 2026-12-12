use hexface_core::config::{XfconfChannel, XfconfValue};
use hexface_core::utils;
use std::process::ExitCode;

fn main() -> ExitCode {
    utils::command(
        "hexconf",
        "-c CHANNEL -p PROPERTY\nRead one setting through HexTk.",
        |args| {
            let [c, channel, p, property] = args else {
                return Err("expected -c CHANNEL -p PROPERTY (see --help)".into());
            };
            if !matches!(c.as_str(), "-c" | "--channel")
                || !matches!(p.as_str(), "-p" | "--property")
            {
                return Err("unknown option (see --help)".into());
            }
            let mut client = XfconfChannel::connect_session(channel)?;
            match client.get(property)? {
                None => return Err("property not found".into()),
                Some(XfconfValue::String(text)) => println!("{text}"),
                Some(value) => println!("{value:?}"),
            }
            Ok(())
        },
    )
}
