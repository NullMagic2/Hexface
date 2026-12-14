//! One activation request per live press on the launching window. Only the
//! resulting child process receives the compositor token.
use crate::wayland::{Client, input::InputReceipt};
use hexface_core::utils::launch::{self, Startup, Watch};
use std::{collections::BTreeMap, io, process::Command};

#[derive(Default)]
pub struct Activation(BTreeMap<u32, InputReceipt>);
impl Activation {
    pub fn launch(
        &mut self,
        client: &mut Client,
        surface: u32,
        receipt: Option<&InputReceipt>,
        cmd: &mut Command,
    ) -> io::Result<Watch> {
        self.0.retain(|_, r| client.input_current(r));
        let token = if let Some(r) = receipt.filter(|r| {
            r.surface() == surface && client.input_current(r) && self.0.get(&r.seat()) != Some(*r)
        }) {
            self.0.insert(r.seat(), r.clone());
            client
                .launch_token(r)?
                .filter(|s| !s.is_empty() && client.input_current(r))
        } else {
            None
        };
        launch::spawn(cmd, Startup::Wayland { token }, None)
    }
}
