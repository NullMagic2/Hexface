fn main() -> Result<(), Box<dyn std::error::Error>> {
    hexface::configure_presentation();
    hexface::session_host::power_settings::command("saver")
}
