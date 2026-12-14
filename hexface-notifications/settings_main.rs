//! Native notification preferences and history.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    hexface::configure_presentation();
    let args = std::env::args_os()
        .skip(1)
        .map(|s| s.into_string().map_err(|_| "Arguments must be UTF-8"))
        .collect::<Result<Vec<_>, _>>()?;
    hexface::session_host::notification_settings::command(args)
}
