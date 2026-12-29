//! Module: hexface.tests.notification_center
//! Purpose: Check how saved notifications are grouped, dated and counted, and the sender rules.
//! Created: 2026-12-22
//! Architecture: The tested modules belong to the panel. They are included here below the same
//! path, with small stand-ins for the parts of the service and the settings that they use.
extern crate hexface as hex_toolkit;

#[path = "."]
mod session_host {
    mod notifications {
        pub mod content {
            pub fn plain_text(body: &str) -> String {
                body.to_owned()
            }
        }
    }
    mod notification_settings {
        pub mod prefs {
            pub const MUTED: &str = "muted";
            pub const DENIED: &str = "denied";
            pub const EXCLUDED: &str = "excluded";
        }
    }
    #[path = "../../../hexface-notifications/recent.rs"]
    mod recent;
    #[path = "../../../hexface-notifications/rules.rs"]
    mod rules;

    use hex_toolkit::desktop_bus::BusValue as B;
    use recent::{Row, badge, day, groups, now, plain, short_time, stamp};
    use rules::{Rules, Treatment, lists, product};

    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    const WORDS: [&str; 2] = ["now", "Yesterday"];

    fn saved(id: &str, app_id: &str, name: &str) -> B {
        saved_with(id, app_id, name, Vec::new())
    }

    fn saved_with(id: &str, app_id: &str, name: &str, actions: Vec<B>) -> B {
        let text = |text: &str| B::String(text.into());
        B::Struct(vec![
            text(id),
            B::I64(5_000_000),
            text("UTC"),
            text(app_id),
            text(name),
            text("icon"),
            text("Summary"),
            text("Body"),
            B::Array {
                element_signature: "(ss)".into(),
                values: actions,
            },
            B::I32(-1),
            B::Bool(false),
        ])
    }

    fn row(id: &str, sender: &str) -> Row {
        Row::parse(&saved(id, sender, "")).unwrap()
    }

    #[test]
    fn a_row_keeps_the_exact_sender() {
        let sender = "  Mail   client ";
        let named = Row::parse(&saved("1", sender, "Mail")).unwrap();
        assert_eq!(
            [named.sender.as_str(), named.app.as_str()],
            [sender, "Mail"]
        );
        assert_eq!((named.seconds, named.unread), (5, true));
        let unnamed = Row::parse(&saved("1", "", "Mail")).unwrap();
        assert_eq!(unnamed.sender, "Mail");
        assert!(Row::parse(&saved("", "a", "a")).is_none());
    }

    #[test]
    fn a_row_keeps_the_answers_in_order() {
        let action = |name: &str, label: &str| {
            B::Struct(vec![B::String(name.into()), B::String(label.into())])
        };
        let actions = vec![action("default", ""), action("reply", "  Reply\nnow ")];
        let row = Row::parse(&saved_with("1", "a", "", actions)).unwrap();
        let expected = [("default", ""), ("reply", "Reply now")];
        assert_eq!(
            row.actions,
            expected.map(|(name, label)| (name.to_owned(), label.to_owned()))
        );
        let broken = vec![B::Struct(vec![B::String("reply".into())])];
        assert!(Row::parse(&saved_with("1", "a", "", broken)).is_none());
    }

    #[test]
    fn senders_are_ordered_by_their_newest_notification() {
        let rows = [row("5", "b"), row("4", "a"), row("3", "b"), row("2", "c")];
        let groups = groups(&rows);
        let shown: Vec<(_, Vec<_>)> = groups
            .iter()
            .map(|group| {
                let ids = group.rows.iter().map(|row| row.id.as_str());
                (group.sender, ids.collect())
            })
            .collect();
        assert_eq!(
            shown,
            [("b", vec!["5", "3"]), ("a", vec!["4"]), ("c", vec!["2"])]
        );
    }

    #[test]
    fn times_get_coarser_with_age() {
        // A moment late in the local day leaves hours before it on the same day.
        let today = day(now());
        let late = (0..DAY)
            .step_by(MINUTE as usize)
            .map(|later| now() + later)
            .take_while(|time| day(*time) == today)
            .last()
            .unwrap();
        let ago = |seconds| short_time(late - seconds, late, WORDS);
        assert_eq!(ago(-MINUTE), "now");
        assert_eq!(ago(MINUTE - 1), "now");
        assert_eq!(ago(MINUTE), "1 min");
        assert_eq!(ago(HOUR - 1), "59 min");
        assert_eq!(ago(3 * HOUR), "3 h");
        assert_eq!(ago(DAY), "Yesterday");
        let older = ago(5 * DAY);
        assert!(older != "Yesterday" && !older.ends_with(" h") && !older.is_empty());
        assert_eq!(stamp(0, 0, "custom", "%%"), "%");
        assert_eq!(plain("a  b c", 3), "a b…");
    }

    #[test]
    fn the_badge_stops_at_its_limit() {
        assert_eq!([badge(1, 100), badge(99, 100)], ["1", "99"]);
        assert_eq!(badge(100, 100), "99+");
    }

    #[test]
    fn rules_tell_each_treatment_apart() {
        let list = |senders: &[&str]| senders.iter().map(|sender| sender.to_string()).collect();
        let rules = Rules::new(
            true,
            [
                list(&["quiet", "gone", "Ünique náme"]),
                list(&["gone", "unlogged"]),
                list(&["gone"]),
            ],
        );
        assert!(rules.quiet());
        assert_eq!(rules.treatment("quiet"), Treatment::Silence);
        assert_eq!(rules.treatment("Ünique náme"), Treatment::Silence);
        assert_eq!(rules.treatment("gone"), Treatment::Ignore);
        assert_eq!(rules.treatment("unlogged"), Treatment::Show);
        assert_eq!(rules.treatment("other"), Treatment::Show);
        assert_eq!([rules.urgent("quiet"), rules.urgent("gone")], [true, false]);
        assert_eq!(rules.restricted().count(), 3);
        assert!(!Rules::default().quiet());
    }

    #[test]
    fn a_treatment_becomes_list_entries() {
        let of = |treatment, urgent| lists(treatment, urgent).map(|(_, present)| present);
        assert_eq!(of(Treatment::Show, true), [false; 3]);
        assert_eq!(of(Treatment::Silence, true), [true, false, false]);
        assert_eq!(of(Treatment::Ignore, false), [true; 3]);
        assert_eq!(of(Treatment::Ignore, true), [true, true, false]);
    }

    #[test]
    fn any_sender_has_its_own_product() {
        assert_eq!(
            product("org.example.Mail").unwrap().as_str(),
            "org.example.Mail"
        );
        let [one, two] = ["Ünique náme", ""].map(|sender| product(sender).unwrap());
        assert!(one.as_str().starts_with("sender-") && one != two);
    }
}
