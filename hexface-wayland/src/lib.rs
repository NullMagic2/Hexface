//! Layer and application roles backed exclusively by the system Wayland add-on.
pub use hextk_wayland as wayland;
#[path = "../../hex-appfinder/activation.rs"]
pub mod activation;

use hextk::surface::RgbaPixel;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    time::Duration,
};
use wayland::{
    Client, Configure, Event,
    data_device::Transfer,
    input::{InputEvent, InputReceipt},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Background(u32),
    Notification(u32),
    Application,
    Menu { parent: u32, seat: u32 },
}
pub struct Session {
    client: Client,
    roles: BTreeMap<u32, Role>,
    dirty: BTreeSet<u32>,
    presses: BTreeMap<u32, InputReceipt>,
    activation: activation::Activation,
}
fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}
impl Session {
    pub fn connect(desktop: bool) -> io::Result<Self> {
        let wait = Duration::from_secs(2);
        let client = if desktop {
            Client::connect_environment(wait)?
        } else {
            Client::connect_application(wait)?
        };
        Ok(Self {
            client,
            roles: BTreeMap::new(),
            dirty: BTreeSet::new(),
            presses: BTreeMap::new(),
            activation: Default::default(),
        })
    }
    pub fn client(&self) -> &Client {
        &self.client
    }
    pub fn role(&self, id: u32) -> Option<Role> {
        self.roles.get(&id).copied()
    }
    pub fn background(&mut self, output: u32) -> io::Result<u32> {
        let id = self.wallpaper(output)?;
        if let Err(e) = self.client.interactive_surface(id) {
            self.close(id)?;
            return Err(e);
        }
        Ok(id)
    }
    pub fn wallpaper(&mut self, output: u32) -> io::Result<u32> {
        let id = self.client.create_background(output)?;
        self.roles.insert(id, Role::Background(output));
        Ok(id)
    }
    pub fn notification(&mut self, output: u32) -> io::Result<u32> {
        let id = self
            .client
            .create_overlay(output, "hexface-notifications")?;
        self.roles.insert(id, Role::Notification(output));
        Ok(id)
    }
    pub fn application(&mut self, title: &str, app_id: &str, size: [u32; 2]) -> io::Result<u32> {
        let id = self.client.create_toplevel(title, app_id, size)?;
        self.roles.insert(id, Role::Application);
        Ok(id)
    }
    pub fn press(&self, seat: u32) -> Option<&InputReceipt> {
        self.presses
            .get(&seat)
            .filter(|r| self.client.input_current(r))
    }
    pub fn menu(&mut self, seat: u32, anchor: [i32; 4], size: [u32; 2]) -> io::Result<u32> {
        let r = self
            .press(seat)
            .ok_or_else(|| invalid("Menu needs a current press"))?
            .clone();
        let ticket = self
            .client
            .configured(r.surface())
            .ok_or_else(|| invalid("Retired menu parent"))?;
        let id = self.client.create_popup(&ticket, &r, anchor, size)?;
        self.roles.insert(
            id,
            Role::Menu {
                parent: ticket.surface,
                seat,
            },
        );
        self.presses.remove(&seat);
        Ok(id)
    }
    pub fn launch(
        &mut self,
        surface: u32,
        seat: Option<u32>,
        cmd: &mut std::process::Command,
    ) -> io::Result<hexface_core::utils::launch::Watch> {
        let receipt = seat.and_then(|s| self.presses.remove(&s));
        self.activation
            .launch(&mut self.client, surface, receipt.as_ref(), cmd)
    }
    pub fn copy(&mut self, seat: u32, mime: BTreeMap<String, Vec<u8>>) -> io::Result<u32> {
        let r = self
            .press(seat)
            .ok_or_else(|| invalid("Copy needs a current press"))?
            .clone();
        self.client.set_selection(&r, mime)
    }
    pub fn paste(&mut self, seat: u32, mime: &str) -> io::Result<Transfer> {
        let offer = self
            .client
            .selection_offer(seat)
            .ok_or_else(|| invalid("No current clipboard offer"))?;
        if !offer.mime_types.iter().any(|v| v == mime) {
            return Err(invalid("Clipboard type unavailable"));
        }
        self.client.receive_offer(&offer.receipt, mime)
    }
    pub fn close(&mut self, id: u32) -> io::Result<()> {
        let children: Vec<_> = self
            .roles
            .iter()
            .filter_map(|(&i, r)| matches!(r,Role::Menu{parent,..} if *parent==id).then_some(i))
            .collect();
        for child in children {
            self.close(child)?;
        }
        self.dirty.remove(&id);
        self.presses.retain(|_, r| r.surface() != id);
        if self.roles.remove(&id).is_some() {
            self.client.retire_surface(id)?;
        }
        Ok(())
    }
    fn lost_seat(&mut self, seat: u32) -> io::Result<()> {
        self.presses.remove(&seat);
        let menus: Vec<_> = self
            .roles
            .iter()
            .filter_map(|(&id, role)| {
                matches!(role,Role::Menu{seat:s,..} if *s==seat).then_some(id)
            })
            .collect();
        for id in menus {
            self.close(id)?;
        }
        Ok(())
    }
    pub fn poll(&mut self) -> io::Result<Vec<Event>> {
        let events = self.client.poll()?;
        for e in &events {
            match e {
                Event::Configure(t) if self.client.is_current(t) => {
                    self.dirty.insert(t.surface);
                }
                Event::Color(_) => self.dirty.extend(self.roles.keys().copied()),
                Event::Closed(id) | Event::Input(InputEvent::PopupDone(id)) => self.close(*id)?,
                Event::Input(
                    InputEvent::Button {
                        receipt: Some(r), ..
                    }
                    | InputEvent::Key {
                        receipt: Some(r), ..
                    },
                ) => {
                    if self.client.input_current(r) {
                        self.presses.insert(r.seat(), r.clone());
                    }
                }
                Event::Removed(output) => {
                    let ids: Vec<_> = self
                        .roles
                        .iter()
                        .filter_map(|(&id, role)| {
                            matches!(role, Role::Background(o)|Role::Notification(o) if o==output)
                                .then_some(id)
                        })
                        .collect();
                    for id in ids {
                        self.close(id)?;
                    }
                }
                Event::Input(InputEvent::Removed(seat)) => self.lost_seat(*seat)?,
                Event::Input(InputEvent::Seat(s)) if !s.pointer && !s.keyboard => {
                    self.lost_seat(s.id)?
                }
                _ => {}
            }
        }
        self.presses.retain(|_, r| self.client.input_current(r));
        Ok(events)
    }
    pub fn pending(&self) -> Vec<Configure> {
        self.dirty
            .iter()
            .filter_map(|id| self.client.configured(*id))
            .collect()
    }
    /// The caller paints sRGB pixels in physical surface orientation. The
    /// compositor applies its output profile after alpha composition.
    pub fn present(
        &mut self,
        t: &Configure,
        regions: &[[u32; 4]],
        mut sample: impl FnMut(u32, u32) -> RgbaPixel,
    ) -> io::Result<bool> {
        let role = self
            .role(t.surface)
            .ok_or_else(|| invalid("Unknown surface"))?;
        if !self.client.is_current(t) {
            return Err(invalid("Stale configure"));
        }
        let color = self.client.color_receipt(t)?;
        let g = &t.geometry;
        let [bw, bh] = g.pixels;
        let [width, height] = surface_size(t);
        let count = bw as usize * bh as usize;
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(count).map_err(io::Error::other)?;
        pixels.resize(count, 0u32);
        for y in 0..height {
            for x in 0..width {
                let [u, v] = g.buffer_point(x, y)?;
                let p = sample(x, y);
                let a = u32::from(p.alpha);
                let mul = |c: u8| (u32::from(c) * a + 127) / 255;
                pixels[(v * bw + u) as usize] =
                    (a << 24) | (mul(p.red) << 16) | (mul(p.green) << 8) | mul(p.blue);
            }
        }
        if matches!(role, Role::Notification(_)) {
            self.client.set_overlay_input(t, regions)?;
        }
        match self.client.present_color(t, &color, &pixels) {
            Ok(()) => {
                self.dirty.remove(&t.surface);
                Ok(true)
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                self.dirty.insert(t.surface);
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }
}
pub fn surface_size(t: &Configure) -> [u32; 2] {
    let mut pixels = t.geometry.pixels;
    if t.geometry.transform % 2 == 1 {
        pixels.swap(0, 1);
    }
    pixels
}
impl Drop for Session {
    fn drop(&mut self) {
        self.client.shutdown();
    }
}
