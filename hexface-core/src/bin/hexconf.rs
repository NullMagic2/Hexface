use hexface_core::{config::query, utils};
use std::process::ExitCode;

fn main() -> ExitCode {
    utils::command("hexconf", query::USAGE, query::run)
}
