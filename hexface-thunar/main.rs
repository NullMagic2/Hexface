//! Standalone file browser. Use the desktop host's installed HexTk frontends.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    hexface::configure_presentation();
    hexface::session_host::thunar::command(std::env::args_os().skip(1))
}
