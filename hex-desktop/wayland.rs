//! Module: hexface.hex_desktop.wayland
//! Purpose: Run native Wayland background/output adapters over the installed HexTk SDK.
//! Created: 2026-12-10
//! Architecture: Registry admission precedes surfaces; current configure receipts gate SHM
//! commits. Existing bounded image workers supply working pixels. Seat/popups/data/workspace
//! control and color-management protocols remain explicit XD60–XD64 dependencies.
use super::{Action, Options, Result, Service};
use crate::{
    desktop_shell::DesktopComponentPreferences,
    display_scaling::OutputScaleConfig,
    surface::RgbaPixel,
    wayland::{Client, Configure, Event},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::{Duration, Instant},
};
const IO_WAIT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(10);

struct Host {
    client: Client,
    worker: super::backdrop_loader::Worker,
    policy: super::policy::Policy,
    config: PathBuf,
    status: Option<PathBuf>,
    background: RgbaPixel,
    tickets: BTreeMap<u32, Configure>,
    assigned: BTreeMap<u32, u32>,
    images: BTreeMap<PathBuf, std::sync::Arc<crate::image::ImagePixels>>,
    dirty: bool,
    pending: BTreeSet<u32>,
    quitting: bool,
    stopped: bool,
    error: Option<String>,
    image_errors: Vec<String>,
    commits: u64,
}

impl Host {
    fn reload(&mut self) -> Result<()> {
        self.policy = super::policy::Policy::load(&super::policy::Policy::path_for(&self.config))?;
        let preferences = DesktopComponentPreferences::load(
            &DesktopComponentPreferences::path_for(&self.config),
        )?;
        let rgb = u32::from_str_radix(&preferences.desktop_color[1..], 16)?;
        self.background = RgbaPixel::new((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255);
        self.worker.cancel();
        self.images.clear();
        self.image_errors.clear();
        self.worker.submit(
            self.policy
                .backdrops
                .values()
                .filter_map(|b| b.current.clone())
                .collect(),
        )?;
        self.dirty = true;
        Ok(())
    }
    fn execute(&mut self, action: Action) -> Result<()> {
        match action {
            Action::Quit => self.quitting = true,
            Action::Reload => self.reload()?,
            _ => return Err(
                "Wayland seat/menu/file/workspace adapters remain XD60–XD63; action unavailable"
                    .into(),
            ),
        }
        Ok(())
    }
    fn snapshot(&self) -> Value {
        let mut manifest =
            super::capabilities::Manifest::pure(Some(super::Backend::Wayland)).value();
        manifest["runtime"] = json!(true);
        if let Some(features) = manifest["features"].as_array_mut() {
            for f in features {
                let id = f["id"].as_str().unwrap_or("");
                let observed = match id {
                    "wayland" => Some(!self.stopped),
                    "fractional-scale" => Some(!self.stopped && self.client.fractional_supported()),
                    _ => None,
                };
                if let Some(value) = observed {
                    f["available"] = json!(value);
                    f["reason"] = json!(
                        "Admitted compositor protocol observation; configure receipts authorize buffer commits"
                    );
                }
            }
        }
        json!({"component":"hex-desktop","backend":"wayland","role":"background-and-outputs","active":!self.stopped,"phase":if self.stopped{"stopped"}else if self.tickets.is_empty(){"waiting-for-outputs"}else if !self.pending.is_empty(){"waiting-for-buffers"}else{"active"},"display_dependency":false,"compositor_protocols":self.client.globals().iter().map(|g|json!({"name":g.interface,"version":g.version,"global":g.name})).collect::<Vec<_>>(),"outputs":self.client.outputs().iter().map(|o|json!({"id":o.global,"name":o.name,"logical_position":o.logical_position,"logical_size":o.logical_size,"mode_pixels":o.mode,"integer_scale":o.integer_scale,"transform":o.transform,"complete":o.complete})).collect::<Vec<_>>(),"surfaces":self.tickets.values().filter(|t|self.client.is_current(t)).map(|t|json!({"id":t.surface,"output":t.output,"generation":t.generation,"configure_serial":t.serial,"logical_size":t.geometry.logical,"buffer_pixels":t.geometry.pixels,"scale_120":t.geometry.scale_120,"transform":t.geometry.transform,"fractional":t.geometry.fractional})).collect::<Vec<_>>(),"commits":self.commits,"pending_buffers":self.pending,"lifecycle":{"stopped":self.stopped,"error":self.error,"owned_shutdown":self.stopped},"image_errors":self.image_errors,"capability_manifest":manifest,"unavailable":["seat-input-and-popups-XD60","data-transfer-XD61","workspace-window-protocols-XD62","settings-policy-XD63","output-color-XD64"],"workarea_source":"compositor layer configure; no X11 root coordinates","color":"working sRGB; native compositor color protocol remains XD64"})
    }
    fn publish(&self) -> Result<()> {
        if let Some(path) = &self.status {
            let temporary = path.with_extension(format!("wayland-{}.tmp", std::process::id()));
            std::fs::write(&temporary, serde_json::to_vec_pretty(&self.snapshot())?)?;
            if let Err(error) = std::fs::rename(&temporary, path) {
                let _ = std::fs::remove_file(temporary);
                return Err(error.into());
            }
        }
        Ok(())
    }
    fn poll(&mut self) -> Result<()> {
        for event in self.client.poll()? {
            match event {
                Event::Configure(t) => {
                    self.tickets.insert(t.surface, t);
                    self.dirty = true;
                }
                Event::Removed(output) => {
                    self.tickets.retain(|_, t| t.output != output);
                    self.assigned.remove(&output);
                    self.pending.retain(|id| self.tickets.contains_key(id));
                    self.dirty = true;
                }
                Event::Closed(id) => {
                    self.tickets.remove(&id);
                    self.pending.remove(&id);
                }
                Event::Output(_) => (),
            }
        }
        let outputs = self.client.outputs();
        for output in outputs.iter().filter(|o| o.complete) {
            if !self.assigned.contains_key(&output.global) {
                let surface = self.client.create_background(output.global)?;
                self.assigned.insert(output.global, surface);
            }
        }
        if let Some(completion) = self.worker.poll() {
            self.images.clear();
            self.image_errors.clear();
            for image in completion.images {
                match image.result {
                    Ok(pixels) => {
                        self.images.insert(image.path, pixels);
                    }
                    Err(error) => self.image_errors.push(error.message),
                }
            }
            self.dirty = true;
        }
        if self.dirty {
            self.pending.extend(self.tickets.keys().copied());
            self.dirty = false;
        }
        // Successful outputs leave the queue so buffer backpressure cannot starve later outputs.
        if !self.pending.is_empty() {
            for ticket in self.tickets.values() {
                if !self.pending.contains(&ticket.surface) {
                    continue;
                }
                if !self.client.is_current(ticket) {
                    self.pending.remove(&ticket.surface);
                    continue;
                }
                let output = outputs.iter().find(|o| o.global == ticket.output);
                let image = output
                    .and_then(|o| self.policy.backdrops.get(&o.name))
                    .and_then(|b| b.current.as_ref())
                    .and_then(|path| self.images.get(path));
                let pixels = render(ticket, self.background, image.map(|p| p.as_ref()))?;
                match self.client.present(ticket, &pixels) {
                    Ok(()) => {
                        self.commits += 1;
                        self.pending.remove(&ticket.surface);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => (),
                    Err(e) => return Err(e.into()),
                }
            }
        }
        self.publish()
    }
    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.quitting = true;
        self.worker.cancel();
        if let Err(error) = self.worker.shutdown() {
            self.error = Some(error.to_string());
        }
        self.client.shutdown();
        self.tickets.clear();
        self.pending.clear();
        self.stopped = true;
        let _ = self.publish();
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        self.stop();
    }
}

fn render(
    ticket: &Configure,
    background: RgbaPixel,
    image: Option<&crate::image::ImagePixels>,
) -> Result<Vec<u32>> {
    let g = &ticket.geometry;
    let [w, h] = if g.transform % 2 == 1 {
        [g.pixels[1], g.pixels[0]]
    } else {
        g.pixels
    };
    let mut buffer = vec![0u32; g.pixels[0] as usize * g.pixels[1] as usize];
    let placement = image
        .map(|i| {
            super::backdrop::Placement::solve(
                super::backdrop::ImageStyle::Zoomed,
                [i.dimensions().width(), i.dimensions().height()],
                [w, h],
            )
        })
        .transpose()?
        .flatten();
    for y in 0..h {
        for x in 0..w {
            let mut pixel = background;
            if let (Some(image), Some(p)) = (image, placement) {
                let sx = ((i64::from(x) - p.x) * i64::from(image.dimensions().width())
                    / i64::from(p.width))
                .clamp(0, i64::from(image.dimensions().width() - 1))
                    as u32;
                let sy = ((i64::from(y) - p.y) * i64::from(image.dimensions().height())
                    / i64::from(p.height))
                .clamp(0, i64::from(image.dimensions().height() - 1))
                    as u32;
                if let Some(source) = image.surface().pixel(sx, sy) {
                    pixel = source.source_over(pixel);
                }
            }
            let [bx, by] = g.buffer_point(x, y)?;
            let a = u32::from(pixel.alpha);
            let channel = |v: u8| (u32::from(v) * a + 127) / 255;
            buffer[by as usize * g.pixels[0] as usize + bx as usize] = (a << 24)
                | (channel(pixel.red) << 16)
                | (channel(pixel.green) << 8)
                | channel(pixel.blue);
        }
    }
    Ok(buffer)
}

pub(super) fn validate(options: &Options) -> Result<()> {
    if options.display.is_some() {
        return Err("Native Wayland does not accept an X11 --display override".into());
    }
    if options
        .action
        .is_some_and(|action| !matches!(action, Action::Quit | Action::Reload))
    {
        return Err("Wayland interactive actions remain XD60–XD64; only reload/quit are currently available".into());
    }
    Ok(())
}

pub(super) fn run(options: Options, mut service: Service) -> Result<()> {
    validate(&options)?;
    let _signals = super::signals::Guard::install()?;
    let client = Client::connect_environment(IO_WAIT)?;
    let config = match options.config {
        Some(path) => path,
        None => OutputScaleConfig::user_path()?,
    };
    let mut host = Host {
        client,
        worker: super::backdrop_loader::Worker::new(),
        policy: Default::default(),
        config,
        status: options.status_file,
        background: RgbaPixel::BLACK,
        tickets: BTreeMap::new(),
        assigned: BTreeMap::new(),
        images: BTreeMap::new(),
        dirty: true,
        pending: BTreeSet::new(),
        quitting: false,
        stopped: false,
        error: None,
        image_errors: vec![],
        commits: 0,
    };
    host.reload()?;
    host.publish()?;
    let start = Instant::now();
    let run = (|| -> Result<()> {
        while !host.quitting {
            if super::signals::pending().is_some()
                || options
                    .duration
                    .is_some_and(|n| start.elapsed() >= Duration::from_secs(n))
            {
                host.quitting = true;
                break;
            }
            service.check_owner()?;
            let snapshot = host.snapshot().to_string();
            service.poll(|action| host.execute(action), &snapshot)?;
            if host.quitting {
                break;
            }
            host.poll()?;
            std::thread::sleep(POLL);
        }
        Ok(())
    })();
    if let Err(error) = &run {
        host.error = Some(error.to_string());
    }
    host.stop();
    run
}
