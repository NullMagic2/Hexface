//! Module: hexface.tests.month_view
//! Purpose: Verify the weeks and the words of the calendar of the panel clock.
//! Created: 2026-12-23
//! Architecture: Dates and languages are fixed here, so neither the clock of the computer nor its
//! language matters.

use hexface::local_time::{CivilDate, LocaleTime};
use hexface::month_view::{MOST_WEEKS, Month, WEEK, Words};
use hexface_core::utils::locale::Languages;

const DECEMBER: Month = Month {
    year: 2026,
    month: 12,
};

fn words(languages: &str, system: &LocaleTime) -> Words {
    Words::new(&Languages::new(languages), system)
}

#[test]
fn a_month_has_only_the_weeks_that_it_touches() {
    const MONDAY: u32 = 1;
    for (year, month, weeks) in [(2026, 12, 5), (2027, 2, 4), (2027, 5, 6), (2028, 2, 5)] {
        assert_eq!(Month { year, month }.weeks().len(), weeks, "{year}-{month}");
    }
    let mut month = Month {
        year: 1999,
        month: 1,
    };
    for _ in 0..600 {
        let weeks = month.weeks();
        assert!(weeks.len() <= MOST_WEEKS);
        let days: Vec<_> = weeks.iter().flatten().copied().collect();
        assert_eq!(days[0].weekday(), MONDAY);
        for pair in days.windows(2) {
            assert_eq!(pair[1].days_since_epoch() - pair[0].days_since_epoch(), 1);
        }
        let own = days.iter().filter(|day| month.contains(**day)).count();
        assert_eq!(own as u32, CivilDate::month_length(month.year, month.month));
        // Neither the first nor the last week lies beside the month.
        for week in [weeks.first(), weeks.last()] {
            assert!(week.unwrap().iter().any(|day| month.contains(*day)));
        }
        month = month.after(1);
    }
    let december: Vec<_> = DECEMBER.weeks()[0].iter().map(|day| day.day).collect();
    assert_eq!(december, [30, 1, 2, 3, 4, 5, 6]);
}

#[test]
fn months_follow_each_other_over_the_years_and_end_with_them() {
    let at = |year, month| Month { year, month };
    assert_eq!(DECEMBER.after(1), at(2027, 1));
    assert_eq!(DECEMBER.after(-12), at(2025, 12));
    assert_eq!(at(2027, 1).after(-1), DECEMBER);
    assert_eq!(at(1, 1).after(-1), at(1, 1));
    assert_eq!(at(9999, 12).after(1), at(9999, 12));
    assert_eq!(at(2027, 2).day(31).day, 28);
}

#[test]
fn the_words_follow_the_first_language() {
    let system = LocaleTime::c_locale();
    let date = DECEMBER.day(23);
    for (languages, line, title, first) in [
        (
            "pt_BR.UTF-8",
            "quarta-feira, 23 de dezembro",
            "Dezembro 2026",
            "SEG",
        ),
        (
            "es_ES",
            "miércoles, 23 de diciembre",
            "Diciembre 2026",
            "LUN",
        ),
        ("el_GR", "Τετάρτη, 23 Δεκεμβρίου", "Δεκέμβριος 2026", "ΔΕΥ"),
        ("en_GB:pt", "Wednesday, 23 December", "December 2026", "MON"),
        ("en_US", "Wednesday, December 23", "December 2026", "MON"),
        ("", "Wednesday, December 23", "December 2026", "MON"),
        // This language is not installed.
        ("fr_FR", "Wednesday, December 23", "December 2026", "MON"),
    ] {
        let words = words(languages, &system);
        assert_eq!(words.date(date), line, "{languages}");
        assert_eq!(words.title(DECEMBER), title, "{languages}");
        assert_eq!(words.short_days[0], first, "{languages}");
    }
}

#[test]
fn another_language_takes_its_words_from_the_system() {
    let mut system = LocaleTime::c_locale();
    let days = [
        "dimanche", "lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi",
    ];
    system.days = days.map(String::from);
    system.abbreviated_days = days.map(|day| format!("{}.", &day[..3]));
    system.months[11] = "décembre".into();
    system.standalone_months[11] = "décembre".into();
    let french = words("fr_FR.UTF-8", &system);
    assert_eq!(french.date(DECEMBER.day(23)), "mercredi, 23 décembre");
    assert_eq!(french.date(DECEMBER.day(27)), "dimanche, 27 décembre");
    assert_eq!(french.title(DECEMBER), "Décembre 2026");
    assert_eq!(french.short_days[0], "LUN");
    assert_eq!(french.short_days[WEEK - 1], "DIM");
}
