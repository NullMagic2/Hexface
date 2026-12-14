//! Module: hexface.bin.hex_appfinder
//! Purpose: Run the standalone finder or an xfrun4 compatibility link.
//! Created: 2026-12-12
fn main() -> Result<(), Box<dyn std::error::Error>> {
    hexface::configure_presentation();
    let exe = std::env::args_os().next().unwrap_or_default();
    let name = std::path::Path::new(&exe)
        .file_name()
        .and_then(|n| n.to_str());
    hexface::session_host::finder::command(
        name,
        std::env::args_os()
            .skip(1)
            .map(|arg| arg.into_string().map_err(|_| "Arguments must be UTF-8"))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter(),
    )
}
