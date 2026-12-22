//! Module: hexface.hex_desktop.wayland_transfer
//! Purpose: Connect native clipboard/DND transport to shared literal file-operation policy.
//! Created: 2026-12-11
//! Architecture: Installed SDK receipts fence bounded reads. One joined worker qualifies the
//! file-manager owner and dispatches once; DND finishes only after descriptor-backed filesystem
//! postconditions prove completion. Admission, uncertainty and completion remain distinct.
use super::{
    clipboard, dnd,
    file_actions::Target,
    transfer_completion::Witness,
    transfers::{Plan, Report, Worker},
};
use crate::{
    desktop_bus::DesktopBusConnection,
    wayland::{
        Client,
        data_device::{COPY, DataEvent, DataReceipt, DragIcon, MOVE, Offer, Transfer},
        input::InputReceipt,
    },
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
const MAX_CONSUMED: usize = 64;
const COMPLETION_TIMEOUT: Duration = Duration::from_secs(120);
const COMPLETION_POLL: Duration = Duration::from_millis(100);

fn bad(message: impl ToString) -> io::Error {
    io::Error::other(message.to_string())
}

fn representations(offer: &clipboard::Offer) -> io::Result<BTreeMap<String, Vec<u8>>> {
    let mut mime = BTreeMap::new();
    for (name, kind) in [
        (clipboard::COPIED, clipboard::COPIED),
        (clipboard::URI_LIST, clipboard::URI_LIST),
        ("text/plain;charset=utf-8", clipboard::UTF8),
    ] {
        mime.insert(name.into(), offer.representation(kind)?);
    }
    Ok(mime)
}

struct ReadOffer {
    transfer: Transfer,
    mime: String,
    destination: Target,
    action: Option<dnd::Action>,
}

pub struct NativeTransfers {
    read: Option<ReadOffer>,
    worker: Worker,
    job: Option<DataReceipt>,
    valid: Arc<AtomicBool>,
    /// What each seat hovers; no target means a place on the desktop itself.
    destination: BTreeMap<u32, (Offer, Option<Target>)>,
    consumed: Vec<DataReceipt>,
    owned: BTreeMap<u32, (u32, clipboard::Offer)>,
    pub state: String,
    pub error: Option<String>,
}

impl Default for NativeTransfers {
    fn default() -> Self {
        Self {
            read: None,
            worker: Worker::default(),
            job: None,
            valid: Arc::new(AtomicBool::new(false)),
            destination: BTreeMap::new(),
            consumed: vec![],
            owned: BTreeMap::new(),
            state: "idle".into(),
            error: None,
        }
    }
}

impl NativeTransfers {
    pub fn status(&self, client: &Client) -> Value {
        json!({"available":client.data_supported(),"state":self.state,"error":self.error,"pending_read":self.read.is_some(),"pending_operation":self.worker.busy(),"dnd_completion":"independent local filesystem postconditions; backend admission alone never finishes a drop","source_deletion":false,"directsave":false,"privileged_clipboard":false,"xwayland_bridge_qualified":false})
    }

    pub fn copy(
        &mut self,
        client: &mut Client,
        receipt: &InputReceipt,
        targets: Vec<Target>,
        cut: bool,
    ) -> io::Result<()> {
        let offer = clipboard::Offer::new(targets, cut)?;
        let source = client.set_selection(receipt, representations(&offer)?)?;
        self.owned.insert(receipt.seat(), (source, offer));
        self.state = if cut { "cut" } else { "copied" }.into();
        self.error = None;
        Ok(())
    }

    /// Start dragging icons. Returns the drag's identity and whether folders can take
    /// them; icons that are no plain files, such as the trash, only move about.
    pub fn drag(
        &mut self,
        client: &mut Client,
        receipt: &InputReceipt,
        targets: Vec<Target>,
        icon: Option<DragIcon>,
    ) -> io::Result<(u32, bool)> {
        let mut mime = BTreeMap::from([(dnd::INTERNAL.into(), vec![])]);
        let offer = clipboard::Offer::new(targets, false).ok();
        if let Some(offer) = &offer {
            mime.extend(representations(offer)?);
        }
        let source = client.start_drag_with_icon(receipt, mime, icon)?;
        let files = offer.is_some();
        if let Some(offer) = offer {
            self.owned.insert(receipt.seat(), (source, offer));
        }
        self.state = "dragging".into();
        self.error = None;
        Ok((source, files))
    }

    /// Accept a drag that this desktop finishes itself, without any file transfer.
    pub fn hold(&mut self, client: &mut Client, offer: &Offer) -> io::Result<()> {
        client.accept_drag(&offer.receipt, dnd::INTERNAL, MOVE)?;
        self.destination
            .insert(offer.receipt.seat(), (offer.clone(), None));
        Ok(())
    }

    pub fn finish(&mut self, client: &mut Client, offer: &Offer) -> io::Result<()> {
        self.destination.remove(&offer.receipt.seat());
        if client.finish_drop(&offer.receipt).is_err() {
            client.cancel_offer(&offer.receipt)?;
        }
        self.state = "completed".into();
        Ok(())
    }

    pub fn paste(&mut self, client: &mut Client, seat: u32, destination: Target) -> io::Result<()> {
        let offer = client
            .selection_offer(seat)
            .ok_or_else(|| bad("No native clipboard selection"))?;
        let mime = if offer.mime_types.iter().any(|m| m == clipboard::COPIED) {
            clipboard::COPIED
        } else {
            clipboard::URI_LIST
        };
        self.begin(client, &offer, mime, destination, None)
    }

    pub fn accept(
        &mut self,
        client: &mut Client,
        offer: &Offer,
        destination: Target,
        move_requested: bool,
    ) -> io::Result<()> {
        self.destination.remove(&offer.receipt.seat());
        let result = (|| -> io::Result<()> {
            destination.current()?;
            if !destination.directory
                || !destination.path.as_ref().is_some_and(|p| dnd::writable(p))
            {
                return Err(bad(
                    "Native drop destination is not a writable local directory",
                ));
            }
            if !offer.mime_types.iter().any(|m| m == clipboard::URI_LIST) {
                return Err(bad("Native drop offers no literal URI list"));
            }
            let action = if move_requested && offer.source_actions & MOVE != 0 {
                MOVE
            } else if offer.source_actions & COPY != 0 {
                COPY
            } else if offer.source_actions & MOVE != 0 {
                MOVE
            } else {
                return Err(bad("Native copy/move action unavailable"));
            };
            client.accept_drag(&offer.receipt, clipboard::URI_LIST, action)?;
            self.destination
                .insert(offer.receipt.seat(), (offer.clone(), Some(destination)));
            Ok(())
        })();
        if result.is_err() {
            let _ = client.cancel_offer(&offer.receipt);
        }
        result
    }

    pub fn drag_offer(&self, seat: u32) -> Option<Offer> {
        self.destination.get(&seat).map(|(o, _)| o.clone())
    }

    pub fn validate_destination(&self, seat: u32, target: &Target) -> io::Result<()> {
        let Some((_, Some(old))) = self.destination.get(&seat) else {
            return Err(bad("Native drop has no current hover destination"));
        };
        old.current()?;
        target.current()?;
        if old.uri != target.uri || old.path != target.path {
            return Err(bad(
                "Native drop hit target changed without admitted motion",
            ));
        }
        Ok(())
    }

    pub fn reject(&mut self, client: &mut Client, seat: u32) -> io::Result<()> {
        if let Some((offer, _)) = self.destination.remove(&seat) {
            client.cancel_offer(&offer.receipt)?;
        }
        Ok(())
    }

    pub fn event(&mut self, client: &mut Client, event: &DataEvent) -> io::Result<()> {
        match event {
            DataEvent::Drop(offer) => {
                let (admitted, destination) = self
                    .destination
                    .remove(&offer.receipt.seat())
                    .and_then(|(offer, target)| Some((offer, target?)))
                    .ok_or_else(|| bad("Drop has no admitted destination"))?;
                if admitted.receipt != offer.receipt {
                    return Err(bad("Drop destination receipt changed"));
                }
                let action = match offer.selected_action {
                    COPY => dnd::Action::Copy,
                    MOVE => dnd::Action::Move,
                    _ => return Err(bad("Drop action is not a negotiated copy/move")),
                };
                self.begin(
                    client,
                    offer,
                    clipboard::URI_LIST,
                    destination,
                    Some(action),
                )?;
            }
            DataEvent::DragLeave(seat) => {
                self.destination.remove(seat);
            }
            DataEvent::SourceCancelled(source) | DataEvent::SourceFinished(source) => {
                self.owned.retain(|_, (id, _)| id != source);
            }
            _ => (),
        }
        Ok(())
    }

    fn begin(
        &mut self,
        client: &mut Client,
        offer: &Offer,
        mime: &str,
        destination: Target,
        action: Option<dnd::Action>,
    ) -> io::Result<()> {
        self.consumed.retain(|r| client.offer_current(r));
        if self.read.is_some()
            || self.worker.busy()
            || self.consumed.contains(&offer.receipt)
            || self.consumed.len() >= MAX_CONSUMED
        {
            return Err(bad("Native transfer is already consumed or busy"));
        }
        destination.current()?;
        let transfer = client.receive_offer(&offer.receipt, mime)?;
        if offer.receipt.is_drag() {
            self.consumed.push(offer.receipt.clone());
        }
        self.read = Some(ReadOffer {
            transfer,
            mime: mime.into(),
            destination,
            action,
        });
        self.state = "receiving".into();
        self.error = None;
        Ok(())
    }

    pub fn poll(&mut self, client: &mut Client) -> io::Result<bool> {
        let mut changed = false;
        if let Some(receipt) = &self.job {
            self.valid
                .store(client.offer_current(receipt), Ordering::SeqCst);
        }
        if let Some(mut read) = self.read.take() {
            match read.transfer.poll(client) {
                Ok(None) => self.read = Some(read),
                Err(error) => {
                    if read.transfer.receipt().is_drag() {
                        let _ = client.cancel_offer(read.transfer.receipt());
                    }
                    self.state = "cancelled".into();
                    self.error = Some(error.to_string());
                    changed = true;
                }
                Ok(Some(bytes)) => {
                    let receipt = read.transfer.receipt().clone();
                    let result = (|| -> io::Result<()> {
                        if !client.offer_current(&receipt) {
                            return Err(bad("Offer retired before dispatch"));
                        }
                        let contents = if read.mime == clipboard::COPIED {
                            clipboard::parse(&bytes)?
                        } else {
                            clipboard::Contents {
                                cut: false,
                                uris: dnd::decode_uris(&bytes)?,
                            }
                        };
                        if let Some((_, owned)) = self.owned.get(&receipt.seat()) {
                            if owned.contents.uris == contents.uris {
                                owned.current()?;
                            }
                        }
                        let sources = contents
                            .uris
                            .iter()
                            .map(|uri| super::transfers::capture(uri))
                            .collect::<io::Result<Vec<_>>>()?;
                        let action = read.action.unwrap_or(if contents.cut {
                            dnd::Action::Move
                        } else {
                            dnd::Action::Copy
                        });
                        let plan = Plan::new(sources, read.destination, action)?;
                        let drop = receipt.is_drag();
                        let current = self.valid.clone();
                        current.store(true, Ordering::SeqCst);
                        self.worker.submit(move |alive| {
                            let until=Instant::now()+COMPLETION_TIMEOUT;
                            let admitted=||alive()&&current.load(Ordering::SeqCst)&&Instant::now()<until;
                            let mut issued=false;
                            let run=(||->io::Result<Report> {
                                let mut witness=if drop{Some(Witness::capture(plan.clone(),admitted)?)}else{None};
                                let wire=plan.wire("",0)?;let mut bus=DesktopBusConnection::connect_session().map_err(bad)?;
                                let report=super::transfers::dispatch(&mut bus,None,&wire,||{if !admitted(){return Err(bad("Native transfer retired before dispatch"));}if let Some(w)=&witness{w.before_dispatch(admitted)?;}plan.current()});
                                if !report.admitted()||!drop {return Ok(report);}
                                issued=true;
                                while admitted() {
                                    if witness.as_mut().ok_or_else(||bad("Missing completion authority"))?.ready(admitted)? {return Ok(Report{state:"completed",error:None});}
                                    std::thread::sleep(COMPLETION_POLL);
                                }
                                Ok(Report{state:"uncertain",error:Some("Backend admitted the request; completion was not proven before cancellation/timeout. No retry or source deletion.".into())})
                            })();run.unwrap_or_else(|e|Report{state:if issued{"uncertain"}else{"rejected"},error:Some(e.to_string())})
                        })?;
                        if contents.cut && !receipt.is_drag() {
                            self.consumed.push(receipt.clone());
                        }
                        self.job = Some(receipt.clone());
                        self.state = "dispatching".into();
                        Ok(())
                    })();
                    if let Err(error) = result {
                        self.state = "rejected".into();
                        self.error = Some(error.to_string());
                        if receipt.is_drag() {
                            let _ = client.cancel_offer(&receipt);
                        }
                    }
                    changed = true;
                }
            }
        }
        if let Some(mut report) = self.worker.poll() {
            if let Some(receipt) = self.job.take() {
                if receipt.is_drag() {
                    if report.state == "completed" && client.offer_current(&receipt) {
                        if let Err(error) = client.finish_drop(&receipt) {
                            let _ = client.cancel_offer(&receipt);
                            report.state = "uncertain";
                            report.error = Some(format!(
                                "Local postconditions complete; native finish failed: {error}"
                            ));
                        }
                    } else {
                        let _ = client.cancel_offer(&receipt);
                        if report.state == "completed" {
                            report.state = "uncertain";
                            report.error = Some(
                                "Local postconditions complete; native offer retired before finish"
                                    .into(),
                            );
                        }
                    }
                } else if report.state == "rejected" {
                    self.consumed.retain(|old| old != &receipt);
                }
            }
            self.state = report.state.into();
            self.error = report.error;
            changed = true;
        }
        Ok(changed)
    }

    pub fn shutdown(&mut self) {
        self.valid.store(false, Ordering::SeqCst);
        if self.read.is_some() || self.job.is_some() {
            self.error =
                Some("Transfer retired; an admitted backend operation may still complete".into());
        }
        self.state = "stopped".into();
        self.read = None;
        self.worker.cancel();
        self.worker.shutdown();
        self.destination.clear();
        self.job = None;
        self.owned.clear();
    }
}

impl Drop for NativeTransfers {
    fn drop(&mut self) {
        self.shutdown();
    }
}
