//! Module: hexface.tests.notification_service
//! Purpose: Check the live notices of the notification service and the plain text of bodies.
//! Created: 2026-12-22
//! Architecture: The tested modules belong to the service. They are included here with the few
//! types of the service that they use.
extern crate hexface as hex_toolkit;

#[path = "."]
mod session_host {
    use std::collections::BTreeMap;

    #[path = "../../../hexface-notifications/content.rs"]
    mod content;
    #[path = "../../../hexface-notifications/live.rs"]
    mod live;

    use live::{Live, Notices};

    /// As in the service: the number of a notice and the generation of its replacements.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Ticket(u32, u64);

    fn add(notices: &mut Notices, requested: u32, sender: &str) -> Ticket {
        let ticket = notices.issue(requested);
        notices.insert(Live {
            ticket,
            row: Some(format!("row {}", ticket.0)),
            sender: Some(sender.into()),
            actions: vec![("open".into(), "Open".into())],
            words: None,
        });
        ticket
    }

    #[test]
    fn numbers_are_new_unless_a_program_names_one() {
        let mut notices = Notices::default();
        assert_eq!(notices.issue(0), Ticket(1, 1));
        assert_eq!(add(&mut notices, 2, "a"), Ticket(2, 2));
        assert_eq!(add(&mut notices, 0, "a"), Ticket(3, 3));
        assert_eq!(add(&mut notices, 3, "b"), Ticket(3, 4));
        assert_eq!(notices.iter().count(), 2);
    }

    #[test]
    fn an_old_ticket_does_not_end_a_replacement() {
        let mut notices = Notices::default();
        let old = add(&mut notices, 0, "a");
        let new = add(&mut notices, old.0, "a");
        assert!(notices.take(old).is_none());
        assert_eq!(notices.by_row("row 1").unwrap().ticket, new);
        assert!(notices.take(new).is_some() && notices.get(new.0).is_none());
    }

    #[test]
    fn the_oldest_change_makes_room() {
        let mut notices = Notices::default();
        let first = add(&mut notices, 0, "a");
        let second = add(&mut notices, 0, "a");
        assert_eq!(notices.surplus(2), None);
        assert_eq!(notices.surplus(1), Some(first));
        add(&mut notices, first.0, "a");
        assert_eq!(notices.surplus(1), Some(second));
    }

    #[test]
    fn a_sender_that_leaves_takes_only_its_answers() {
        let mut notices = Notices::default();
        let left = add(&mut notices, 0, ":1.5");
        let other = add(&mut notices, 0, ":1.6");
        assert_eq!(notices.depart(":1.5"), ["row 1"]);
        assert!(notices.depart(":1.5").is_empty());
        let gone = notices.get(left.0).unwrap();
        assert!(gone.sender.is_none() && gone.actions.is_empty());
        assert_eq!(notices.get(other.0).unwrap().actions.len(), 1);
    }

    #[test]
    fn bodies_lose_their_markup() {
        let text = |body| content::plain_text(body);
        assert_eq!(text("<b>Bold</b> &amp; <i>italic</i>"), "Bold & italic");
        assert_eq!(text("<a href=\"https://example.org\">Link</a>"), "Link");
        assert_eq!(text("1 < 2"), "1 < 2");
    }
}
