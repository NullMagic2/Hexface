use hexface_core::{config, utils};
use std::process::ExitCode;

fn main() -> ExitCode {
    utils::command(
        "hexconfd",
        "[--memory | -b BACKEND ...]\n  -b, --backends ID  Ordered provider (xfce-perchannel-xml by default, or memory)\n  --memory           Use temporary settings only",
        |args| config::serve(config::Providers::from_args(args)?),
    )
}
