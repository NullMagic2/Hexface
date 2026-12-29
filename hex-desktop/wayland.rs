//! Module: hexface.hex_desktop.wayland
//! Purpose: Run native Wayland background/output adapters over the installed HexTk SDK.
//! Created: 2026-12-10
//! Architecture: Registry admission precedes surfaces; current configure receipts gate SHM
//! commits. Existing bounded image workers supply working pixels. Seat/popups/data/workspace
//! control remain separate adapters; typed working-color receipts fence compositor-owned output.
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
const POLL: Duration = hexface_display::pointer::POLL_INTERVAL;
/// Idle wait: compositor events wake the loop at once, other work is checked this often.
const IDLE: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, PartialEq, Eq)]
struct BackdropKey {
    logical: [u32; 2],
    pixels: [u32; 2],
    transform: u32,
    scale_120: u32,
    background: [u8; 4],
    image_ptr: Option<usize>,
}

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
    wallpapers: BTreeMap<u32, (BackdropKey, super::wayland_color::WorkingFrame)>,
    dirty: bool,
    pending: BTreeSet<u32>,
    quitting: bool,
    stopped: bool,
    error: Option<String>,
    image_errors: Vec<String>,
    commits: u64,
    /// Something happened in the last round, so keep the short poll interval.
    busy: bool,
    interaction: super::wayland_interaction::Interaction,
    last_status: Option<Vec<u8>>,
    debug: bool,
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
        self.wallpapers.clear();
        self.image_errors.clear();
        self.worker.submit(
            self.policy
                .backdrops
                .values()
                .filter_map(|b| b.current.clone())
                .collect(),
        )?;
        self.interaction.reload(
            &mut self.client,
            self.policy.clone(),
            preferences.desktop_directory.clone(),
        )?;
        self.dirty = true;
        Ok(())
    }
    fn execute(&mut self, action: Action) -> Result<()> {
        match action {
            Action::Quit => self.quitting = true,
            Action::Reload => self.reload()?,
            Action::Next => {
                let outputs = self
                    .client
                    .outputs()
                    .iter()
                    .filter(|o| o.complete)
                    .map(|o| o.name.clone())
                    .collect::<Vec<_>>();
                if self.policy.advance(&outputs) {
                    self.policy
                        .save(&super::policy::Policy::path_for(&self.config))?;
                    self.reload()?;
                }
            }
            Action::Menu(applications) => {
                let seat = self
                    .interaction
                    .any_seat(&self.client)
                    .ok_or("A fresh native desktop seat press is required to open a menu")?;
                self.interaction
                    .open(&mut self.client, seat, !applications)?;
                self.dirty = true;
            }
            Action::Debug(enabled) => self.debug = enabled,
            Action::Arrange => {
                self.interaction.arrange(&self.client)?;
                self.dirty = true;
            }
        }
        Ok(())
    }
    fn snapshot(&self) -> Value {
        let color = self.client.color_status();
        use super::capabilities::{Context, Feature as F, Manifest, Observation as O};
        let mut observations = self.interaction.observations(&self.client);
        observations.insert(
            F::Wayland,
            O::local(
                !self.stopped,
                "Admitted external native compositor connection; no DISPLAY dependency",
            ),
        );
        observations.insert(F::FractionalScale,O::local(!self.stopped&&self.client.fractional_supported(),"Observed fractional-scale and viewporter protocols; configure receipts gate presentation"));
        observations.insert(F::OutputColor,O::local(!self.stopped&&color.unified_available(),"Observed working declaration and compositor output descriptions; physical calibration is separate"));
        let mut manifest = Manifest::new(Context {
            backend: Some(super::Backend::Wayland),
            runtime: true,
            active: Some(!self.stopped),
            icon_mode: Some(self.interaction.icon_mode()),
            applications_menu: Some(self.policy.menu),
            window_menu: Some(self.policy.windowlist),
            observations,
            ..Default::default()
        })
        .value();
        let managed = std::env::var_os("HEXFACE_MANAGED_WAYLAND").is_some();
        manifest["managed_wayland_session"]["enabled"] = json!(managed);
        manifest["managed_wayland_session"]["available"] = json!(
            managed
                && !self.stopped
                && self.commits > 0
                && !self.tickets.is_empty()
                && super::wayland_session::admit(&self.client).is_ok()
        );
        json!({"component":"hex-desktop","process_id":std::process::id(),"backend":"wayland","role":"native-desktop","active":!self.stopped,"phase":if self.stopped{"stopped"}else if self.tickets.is_empty(){"waiting-for-outputs"}else if !self.pending.is_empty(){"waiting-for-buffers"}else{"active"},"display_dependency":false,"compositor_protocols":self.client.globals().iter().map(|g|json!({"name":g.interface,"version":g.version,"global":g.name})).collect::<Vec<_>>(),"outputs":self.client.outputs().iter().map(|o|json!({"id":o.global,"name":o.name,"logical_position":o.logical_position,"logical_size":o.logical_size,"mode_pixels":o.mode,"integer_scale":o.integer_scale,"transform":o.transform,"complete":o.complete})).collect::<Vec<_>>(),"surfaces":self.tickets.values().filter(|t|self.client.is_current(t)).map(|t|json!({"id":t.surface,"output":t.output,"generation":t.generation,"configure_serial":t.serial,"logical_size":t.geometry.logical,"buffer_pixels":t.geometry.pixels,"scale_120":t.geometry.scale_120,"transform":t.geometry.transform,"fractional":t.geometry.fractional})).collect::<Vec<_>>(),"commits":self.commits,"debug":self.debug,"interaction":self.interaction.snapshot(&self.client),"seats":self.client.seats().iter().map(|s|json!({"id":s.id,"name":s.name,"pointer":s.pointer,"keyboard":s.keyboard,"keymap_ready":s.keymap_ready,"keyboard_focus":s.keyboard_focus,"pointer_focus":s.pointer_focus})).collect::<Vec<_>>(),"native_windows":{"available":self.client.toplevels_supported(),"items":self.client.toplevels().iter().map(|t|json!({"id":t.receipt.identity(),"title":t.title,"app_id":t.app_id,"outputs":t.outputs,"states":t.states,"geometry":null,"workspace":null})).collect::<Vec<_>>()},"native_workspaces":{"available":self.client.workspaces_supported(),"items":self.client.workspaces().iter().map(|w|json!({"id":w.receipt.identity(),"persistent_id":w.persistent_id,"name":w.name,"coordinates":w.coordinates,"state":w.state,"capabilities":w.capabilities})).collect::<Vec<_>>(),"groups":self.client.workspace_groups().iter().map(|g|json!({"id":g.receipt.identity(),"outputs":g.outputs,"workspaces":g.workspaces,"capabilities":g.capabilities})).collect::<Vec<_>>()},"pending_buffers":self.pending,"lifecycle":{"stopped":self.stopped,"error":self.error,"owned_shutdown":self.stopped},"image_errors":self.image_errors,"capability_manifest":manifest,"unavailable":["general-native-preferences-toplevel","XWayland-bridge-unqualified","cross-output-spanning-placement"],"workarea_source":"compositor layer configure; no X11 root coordinates","wallpaper_placement":{"style":"zoomed","cross_output_spanning_available":false,"reason":"Per-output default placement; no compositor logical-union spanning policy is claimed"},"color":{"working_profile":"sRGB","buffer_format":"premultiplied ARGB8888","output_owner":"compositor","client_output_icc_encode":false,"x11_root_publication":false,"protocol":color.protocol,"capabilities_complete":color.capabilities_complete,"encoding":match color.encoding{crate::wayland::color::Encoding::CompositorDefault=>"compositor-default-unqualified",crate::wayland::color::Encoding::ExplicitSrgb=>"declared-sRGB-relative-colorimetric"},"working_generation":color.generation,"pending":color.pending,"error":color.error,"outputs":color.outputs.iter().map(|output|json!({"output":output.output,"generation":output.generation,"description_identity":output.identity,"error":output.error})).collect::<Vec<_>>(),"unified_available":!self.stopped && color.unified_available(),"physical_output_qualified":false}})
    }
    fn publish(&mut self) -> Result<()> {
        if let Some(path) = &self.status {
            let temporary = path.with_extension(format!("wayland-{}.tmp", std::process::id()));
            let bytes = serde_json::to_vec_pretty(&self.snapshot())?;
            if self.last_status.as_ref() == Some(&bytes) {
                return Ok(());
            }
            std::fs::write(&temporary, &bytes)?;
            if let Err(error) = std::fs::rename(&temporary, path) {
                let _ = std::fs::remove_file(temporary);
                return Err(error.into());
            }
            self.last_status = Some(bytes);
        }
        Ok(())
    }
    fn poll(&mut self) -> Result<()> {
        let events = self.client.poll()?;
        self.busy = !events.is_empty();
        for event in events {
            match event {
                Event::Configure(t) => {
                    if self.client.is_current(&t) {
                        self.interaction.configure(&self.client, &t)?;
                        let surface = t.surface;
                        self.tickets.insert(surface, t);
                        self.pending.insert(surface);
                    }
                }
                Event::Removed(output) => {
                    self.tickets.retain(|_, t| t.output != output);
                    self.assigned.remove(&output);
                    self.pending.retain(|id| self.tickets.contains_key(id));
                    self.wallpapers.retain(|id, _| self.tickets.contains_key(id));
                    self.dirty = true;
                }
                Event::Closed(id) => {
                    self.tickets.remove(&id);
                    self.pending.remove(&id);
                    self.wallpapers.remove(&id);
                }
                Event::Output(_) => (),
                Event::Color(_) => {
                    self.wallpapers.clear();
                    self.dirty = true;
                }
                Event::Input(event) => {
                    let target = match &event {
                        crate::wayland::input::InputEvent::Enter { surface, .. }
                        | crate::wayland::input::InputEvent::Motion { surface, .. }
                        | crate::wayland::input::InputEvent::Button { surface, .. }
                        | crate::wayland::input::InputEvent::Key { surface, .. }
                        | crate::wayland::input::InputEvent::Axis { surface, .. } => Some(*surface),
                        _ => None,
                    };
                    let hover = self.interaction.hover_only(&event);
                    match self.interaction.input(&mut self.client, event) {
                        Ok(Some(surface)) => {
                            if !hover {
                                self.pending.insert(surface);
                            }
                        }
                        Ok(None) => (),
                        Err(error) => {
                            self.interaction.error = Some(error.to_string());
                            if let Some(surface) = target {
                                self.pending.insert(surface);
                            } else {
                                self.dirty = true;
                            }
                        }
                    }
                }
                Event::Data(event) => {
                    let hovering = matches!(
                        event,
                        crate::wayland::data_device::DataEvent::DragMotion { .. }
                    );
                    if let Err(error) = self.interaction.data(&mut self.client, event) {
                        self.interaction.error = Some(error.to_string());
                    }
                    // The compositor moves the drag picture; hovering repaints nothing.
                    self.dirty |= !hovering;
                }
                Event::Desktop(_) => {
                    if self.interaction.reconcile(&self.client)? {
                        self.dirty = true;
                    }
                }
            }
        }
        let outputs = self.client.outputs();
        for output in outputs.iter().filter(|o| o.complete) {
            if !self.assigned.contains_key(&output.global) {
                let surface = self.client.create_background(output.global)?;
                self.assigned.insert(output.global, surface);
                if let Err(error) = self.client.interactive_surface(surface) {
                    if std::env::var_os("HEXFACE_MANAGED_WAYLAND").is_some() {
                        return Err(error.into());
                    }
                    self.interaction.error = Some(error.to_string());
                }
            }
        }
        if let Some(completion) = self.worker.poll() {
            self.images.clear();
            self.wallpapers.clear();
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
        self.dirty |= self.interaction.poll(&mut self.client)?;
        self.tickets
            .retain(|_, ticket| self.client.is_current(ticket));
        self.pending.retain(|id| self.tickets.contains_key(id));
        self.wallpapers.retain(|id, _| self.tickets.contains_key(id));
        // An icon was placed by hand, or the user chose it in the menu.
        let manual = self.interaction.manual_positions();
        if manual != self.policy.manual_positions {
            self.policy.manual_positions = manual;
            self.policy
                .save(&super::policy::Policy::path_for(&self.config))?;
            self.dirty = true;
        }
        if let Some(action) = self.interaction.requested.take()
            && let Err(error) = self.execute(action)
        {
            self.interaction.error = Some(error.to_string());
        }
        if self.dirty {
            self.pending.extend(self.tickets.keys().copied());
            self.dirty = false;
            self.busy = true;
        }
        self.busy |= !self.pending.is_empty();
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
                let popup_background = self.interaction.popup_background(ticket.surface);
                let backdrop = output.and_then(|o| self.policy.backdrop(&o.name));
                let image = match backdrop {
                    Some(b) => b.current.as_ref().and_then(|path| self.images.get(path)),
                    None if popup_background.is_none()
                        && self.background == RgbaPixel::new(0x25, 0x3b, 0x53, 255) =>
                    {
                        crate::panel_navigation::verano::image()
                    }
                    None => None,
                };
                let receipt = self.client.color_receipt(ticket)?;
                let mut frame = if let Some(bg) = popup_background {
                    super::wayland_color::render(ticket, bg, None, super::backdrop::ImageStyle::Zoomed)?
                } else {
                    let key = BackdropKey {
                        logical: ticket.geometry.logical,
                        pixels: ticket.geometry.pixels,
                        transform: ticket.geometry.transform,
                        scale_120: ticket.geometry.scale_120,
                        background: [
                            self.background.red,
                            self.background.green,
                            self.background.blue,
                            self.background.alpha,
                        ],
                        image_ptr: image.map(|p| std::sync::Arc::as_ptr(p) as usize),
                    };
                    if let Some((cached_key, cached_frame)) = self.wallpapers.get(&ticket.surface)
                        && *cached_key == key
                    {
                        cached_frame.clone()
                    } else {
                        let rendered = super::wayland_color::render(
                            ticket,
                            self.background,
                            image.map(|p| p.as_ref()),
                            super::backdrop::ImageStyle::Zoomed,
                        )?;
                        self.wallpapers.insert(ticket.surface, (key, rendered.clone()));
                        rendered
                    }
                };
                if let Err(error) = self.interaction.paint(&self.client, ticket, &mut frame) {
                    self.interaction.error = Some(format!("Native rendering failed: {error}"));
                }
                match self.client.present_color(ticket, &receipt, frame.pixels()) {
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
        self.interaction.shutdown(&mut self.client);
        self.client.shutdown();
        self.tickets.clear();
        self.pending.clear();
        self.wallpapers.clear();
        self.stopped = true;
        let _ = self.publish();
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) fn validate(options: &Options) -> Result<()> {
    if options.display.is_some() {
        return Err("Native Wayland does not accept an X11 --display override".into());
    }
    Ok(())
}

/// Connect as `Client::connect_environment` does, keeping a handle to wait on the socket.
fn connect() -> Result<(Client, std::os::unix::net::UnixStream)> {
    if std::env::var_os("WAYLAND_SOCKET").is_some() {
        return Err("Inherited WAYLAND_SOCKET is not admitted; use a named compositor socket".into());
    }
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").ok_or("Missing XDG_RUNTIME_DIR")?);
    let display = PathBuf::from(std::env::var_os("WAYLAND_DISPLAY").ok_or("Missing WAYLAND_DISPLAY")?);
    let path = if display.is_absolute() {
        display
    } else if display.components().count() == 1 {
        runtime.join(display)
    } else {
        return Err("Invalid Wayland socket name".into());
    };
    use std::os::unix::fs::FileTypeExt;
    if !std::fs::symlink_metadata(&path)?.file_type().is_socket() {
        return Err("Wayland endpoint is not a native Unix socket".into());
    }
    let stream = std::os::unix::net::UnixStream::connect(path)?;
    let watch = stream.try_clone()?;
    Ok((Client::from_stream(stream, runtime, IO_WAIT)?, watch))
}

/// Sleep until the compositor sends something or the timeout passes.
fn wait(watch: &std::os::unix::net::UnixStream, timeout: Duration) {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let mut fds = [PollFd::new(watch, PollFlags::IN)];
    let timeout = Timespec {
        tv_sec: timeout.as_secs() as _,
        tv_nsec: timeout.subsec_nanos() as _,
    };
    let _ = poll(&mut fds, Some(&timeout));
}

pub(super) fn run(options: Options, mut service: Service) -> Result<()> {
    validate(&options)?;
    let _signals = super::signals::Guard::install()?;
    let (client, watch) = connect()?;
    if std::env::var_os("HEXFACE_MANAGED_WAYLAND").is_some() {
        super::wayland_session::admit(&client)?;
    }
    let config = match options.config {
        Some(path) => path,
        None => OutputScaleConfig::user_path()?,
    };
    let preferences =
        DesktopComponentPreferences::load(&DesktopComponentPreferences::path_for(&config))?;
    let interaction =
        super::wayland_interaction::Interaction::new(&config, preferences.desktop_directory)?;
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
        wallpapers: BTreeMap::new(),
        dirty: true,
        pending: BTreeSet::new(),
        quitting: false,
        stopped: false,
        error: None,
        image_errors: vec![],
        commits: 0,
        busy: true,
        interaction,
        last_status: None,
        debug: false,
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
            service.poll(&mut host, Host::execute, |h| h.snapshot().to_string())?;
            if host.quitting {
                break;
            }
            host.poll()?;
            wait(&watch, if host.busy { POLL } else { IDLE });
        }
        Ok(())
    })();
    if let Err(error) = &run {
        host.error = Some(error.to_string());
    }
    host.stop();
    run
}
