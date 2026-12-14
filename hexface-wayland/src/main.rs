//! Native Wayland background host and output inventory.
use hexface_display::color::WorkingImage;
use hexface_wayland::{Session, surface_size};
use std::{collections::BTreeMap, io::Read, time::Duration};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mut host = Session::connect(true)?;
    let file = match args.as_slice() {
        [arg] if arg == "--outputs" => {
            // wl_output.scale is an integer hint. Ask for an output-bound
            // configure without mapping a buffer or taking input focus.
            let mut probes = BTreeMap::new();
            for output in host.client().outputs().into_iter().filter(|o| o.complete) {
                probes.insert(host.wallpaper(output.global)?, output);
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !probes.is_empty() {
                host.poll()?;
                probes.retain(|id, _| host.role(*id).is_some());
                for t in host.pending() {
                    if let Some(o) = probes.remove(&t.surface) {
                        println!(
                            "{} {}x{} transform={} scale={}",
                            o.name,
                            o.mode[0],
                            o.mode[1],
                            t.geometry.transform,
                            f64::from(t.geometry.scale_120) / 120.
                        );
                        host.close(t.surface)?;
                    }
                }
                if !probes.is_empty() {
                    if std::time::Instant::now() >= deadline {
                        return Err("Timed out waiting for output scale".into());
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            return Ok(());
        }
        [arg, path] if arg == "--wallpaper" => path,
        _ => return Err("Usage: hexface-wayland --outputs | --wallpaper FILE.png".into()),
    };
    let mut png = Vec::new();
    std::fs::File::open(file)?
        .take(64 * 1024 * 1024 + 1)
        .read_to_end(&mut png)?;
    if png.len() > 64 * 1024 * 1024 {
        return Err("Wallpaper exceeds 64 MiB".into());
    }
    let image = WorkingImage::decode(&png)?;
    drop(png);
    let mut layers = BTreeMap::new();
    loop {
        host.poll()?;
        layers.retain(|_, id| host.role(*id).is_some());
        for output in host.client().outputs().into_iter().filter(|o| o.complete) {
            if let std::collections::btree_map::Entry::Vacant(entry) = layers.entry(output.global) {
                entry.insert(host.wallpaper(output.global)?);
            }
        }
        for t in host.pending() {
            let [w, h] = surface_size(&t);
            let scale = (image.width as f64 / w as f64).min(image.height as f64 / h as f64);
            let offset_x = (image.width as f64 - w as f64 * scale) * 0.5;
            let offset_y = (image.height as f64 - h as f64 * scale) * 0.5;
            host.present(&t, &[], |x, y| {
                let col = ((offset_x + x as f64 * scale) as u32).min(image.width - 1);
                let row = ((offset_y + y as f64 * scale) as u32).min(image.height - 1);
                image.pixels()[row as usize * image.width as usize + col as usize]
            })?;
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}
