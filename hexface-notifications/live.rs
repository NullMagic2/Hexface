//! Module: hexface.notifications.live
//! Purpose: Keep the notices that a program can still close, replace or get an answer about.
//! Created: 2026-12-22
//! Architecture: A notice stays live after its sender has left the bus, because another program
//! may replace it by its number. Only its actions end then. The history has the text, under a row
//! that is known here from the start. This module neither uses the bus nor the database.
use super::*;

pub(super) struct Live {
    pub ticket: Ticket,
    /// The entry in the history. A gauge has none.
    pub row: Option<String>,
    /// The connection that gets the answers, until it leaves the bus.
    pub sender: Option<String>,
    pub actions: Vec<(String, String)>,
    /// What a screen reader announces. Silent notices are not announced.
    pub words: Option<[String; 2]>,
}

#[derive(Default)]
pub(super) struct Notices {
    live: BTreeMap<u32, Live>,
    next: u32,
    generation: u64,
}

impl Notices {
    pub fn iter(&self) -> impl Iterator<Item = &Live> {
        self.live.values()
    }

    /// A ticket for a new notice, or for the replacement of the one with this number.
    pub fn issue(&mut self, requested: u32) -> Ticket {
        let mut id = requested;
        while id == 0 || (requested == 0 && self.live.contains_key(&id)) {
            self.next = self.next.wrapping_add(1);
            id = self.next;
        }
        self.generation += 1;
        Ticket(id, self.generation)
    }

    pub fn get(&self, id: u32) -> Option<&Live> {
        self.live.get(&id)
    }

    pub fn by_row(&self, row: &str) -> Option<&Live> {
        self.iter().find(|live| live.row.as_deref() == Some(row))
    }

    pub fn insert(&mut self, live: Live) {
        self.live.insert(live.ticket.0, live);
    }

    pub fn take(&mut self, ticket: Ticket) -> Option<Live> {
        self.get(ticket.0).filter(|live| live.ticket == ticket)?;
        self.live.remove(&ticket.0)
    }

    /// The oldest notice, if there are more of them than this.
    pub fn surplus(&self, most: usize) -> Option<Ticket> {
        let oldest = self
            .iter()
            .map(|live| live.ticket)
            .min_by_key(|ticket| ticket.1);
        oldest.filter(|_| self.live.len() > most)
    }

    /// End the actions of a sender that left. Returns the rows whose buttons go away.
    pub fn depart(&mut self, sender: &str) -> Vec<String> {
        let mut rows = Vec::new();
        for live in self.live.values_mut() {
            if live.sender.as_deref() == Some(sender) {
                live.sender = None;
                if !std::mem::take(&mut live.actions).is_empty() {
                    rows.extend(live.row.clone());
                }
            }
        }
        rows
    }
}
