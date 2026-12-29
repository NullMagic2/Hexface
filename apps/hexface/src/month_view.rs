//! Module: hexface.month_view
//! Purpose: Lay out the weeks of a month and name them for the calendar of the panel clock.
//! Created: 2026-12-23
//! Architecture: Weeks begin on Monday, as in the design. The words are those of the first
//! language of the user, like the date on the clock; other languages take theirs from the system.
//! This module knows no widget and no clock setting.

use crate::local_time::{CivilDate, LocaleTime};
use hexface_core::utils::locale::Languages;

pub const WEEK: usize = 7;
const MONTHS: i64 = 12;
/// The most weeks that a month can touch.
pub const MOST_WEEKS: usize = 6;
/// The years that a date of four figures can show.
const YEARS: std::ops::RangeInclusive<i64> = 1..=9999;

/// A month to look at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Month {
    pub year: i64,
    pub month: u32,
}

impl Month {
    pub fn of(date: CivilDate) -> Self {
        Self {
            year: date.year,
            month: date.month,
        }
    }

    /// The month so many months later, or this one where the years end.
    pub fn after(self, months: i64) -> Self {
        let count = self.year * MONTHS + i64::from(self.month) - 1 + months;
        let next = Self {
            year: count.div_euclid(MONTHS),
            month: count.rem_euclid(MONTHS) as u32 + 1,
        };
        if YEARS.contains(&next.year) {
            next
        } else {
            self
        }
    }

    pub fn contains(self, date: CivilDate) -> bool {
        self == Self::of(date)
    }

    /// A day of this month, or its last one when it is shorter.
    pub fn day(self, day: u32) -> CivilDate {
        CivilDate {
            year: self.year,
            month: self.month,
            day: day.clamp(1, CivilDate::month_length(self.year, self.month)),
        }
    }

    /// The weeks with a day of this month, each from Monday to Sunday.
    pub fn weeks(self) -> Vec<[CivilDate; WEEK]> {
        let first = self.day(1);
        // The weekday counts from Sunday.
        let before = (first.weekday() as usize + WEEK - 1) % WEEK;
        let start = first.days_since_epoch() - before as i64;
        let length = CivilDate::month_length(self.year, self.month) as usize;
        let date = |day: usize| CivilDate::from_days_since_epoch(start + day as i64);
        (0..(before + length).div_ceil(WEEK))
            .map(|week| std::array::from_fn(|day| date(week * WEEK + day)))
            .collect()
    }
}

/// The names in one language. Days begin with Monday.
struct Language {
    days: [&'static str; WEEK],
    short_days: [&'static str; WEEK],
    /// The months as titles.
    months: [&'static str; 12],
    /// The months after a day.
    dated: [&'static str; 12],
    /// What stands between the day and the month. Without it the month comes first.
    joint: Option<&'static str>,
    earlier: &'static str,
    later: &'static str,
}

static PORTUGUESE: Language = Language {
    days: [
        "segunda-feira",
        "terça-feira",
        "quarta-feira",
        "quinta-feira",
        "sexta-feira",
        "sábado",
        "domingo",
    ],
    short_days: ["SEG", "TER", "QUA", "QUI", "SEX", "SÁB", "DOM"],
    months: [
        "Janeiro",
        "Fevereiro",
        "Março",
        "Abril",
        "Maio",
        "Junho",
        "Julho",
        "Agosto",
        "Setembro",
        "Outubro",
        "Novembro",
        "Dezembro",
    ],
    dated: [
        "janeiro",
        "fevereiro",
        "março",
        "abril",
        "maio",
        "junho",
        "julho",
        "agosto",
        "setembro",
        "outubro",
        "novembro",
        "dezembro",
    ],
    joint: Some(" de "),
    earlier: "Mês anterior",
    later: "Próximo mês",
};

static GREEK: Language = Language {
    days: [
        "Δευτέρα",
        "Τρίτη",
        "Τετάρτη",
        "Πέμπτη",
        "Παρασκευή",
        "Σάββατο",
        "Κυριακή",
    ],
    short_days: ["ΔΕΥ", "ΤΡΙ", "ΤΕΤ", "ΠΕΜ", "ΠΑΡ", "ΣΑΒ", "ΚΥΡ"],
    months: [
        "Ιανουάριος",
        "Φεβρουάριος",
        "Μάρτιος",
        "Απρίλιος",
        "Μάιος",
        "Ιούνιος",
        "Ιούλιος",
        "Αύγουστος",
        "Σεπτέμβριος",
        "Οκτώβριος",
        "Νοέμβριος",
        "Δεκέμβριος",
    ],
    dated: [
        "Ιανουαρίου",
        "Φεβρουαρίου",
        "Μαρτίου",
        "Απριλίου",
        "Μαΐου",
        "Ιουνίου",
        "Ιουλίου",
        "Αυγούστου",
        "Σεπτεμβρίου",
        "Οκτωβρίου",
        "Νοεμβρίου",
        "Δεκεμβρίου",
    ],
    joint: Some(" "),
    earlier: "Προηγούμενος μήνας",
    later: "Επόμενος μήνας",
};

static SPANISH: Language = Language {
    days: [
        "lunes",
        "martes",
        "miércoles",
        "jueves",
        "viernes",
        "sábado",
        "domingo",
    ],
    short_days: ["LUN", "MAR", "MIÉ", "JUE", "VIE", "SÁB", "DOM"],
    months: [
        "Enero",
        "Febrero",
        "Marzo",
        "Abril",
        "Mayo",
        "Junio",
        "Julio",
        "Agosto",
        "Septiembre",
        "Octubre",
        "Noviembre",
        "Diciembre",
    ],
    dated: [
        "enero",
        "febrero",
        "marzo",
        "abril",
        "mayo",
        "junio",
        "julio",
        "agosto",
        "septiembre",
        "octubre",
        "noviembre",
        "diciembre",
    ],
    joint: Some(" de "),
    earlier: "Mes anterior",
    later: "Mes siguiente",
};

const ENGLISH_MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

const AMERICAN: Language = Language {
    days: [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ],
    short_days: ["MON", "TUE", "WED", "THU", "FRI", "SAT", "SUN"],
    months: ENGLISH_MONTHS,
    dated: ENGLISH_MONTHS,
    joint: None,
    earlier: "Previous month",
    later: "Next month",
};

const BRITISH: Language = Language {
    joint: Some(" "),
    ..AMERICAN
};

/// The words of the calendar for one user.
#[derive(Clone, Debug)]
pub struct Words {
    days: [String; WEEK],
    pub short_days: [String; WEEK],
    months: [String; 12],
    dated: [String; 12],
    joint: Option<&'static str>,
    pub earlier: &'static str,
    pub later: &'static str,
}

impl From<&Language> for Words {
    fn from(language: &Language) -> Self {
        Self {
            days: language.days.map(String::from),
            short_days: language.short_days.map(String::from),
            months: language.months.map(String::from),
            dated: language.dated.map(String::from),
            joint: language.joint,
            earlier: language.earlier,
            later: language.later,
        }
    }
}

impl Words {
    pub fn new(languages: &Languages, system: &LocaleTime) -> Self {
        let known = [
            ("pt", &PORTUGUESE),
            ("el", &GREEK),
            ("es", &SPANISH),
            ("en_US", &AMERICAN),
            ("en", &BRITISH),
        ];
        if let Some(language) = languages.first().select(known.into_iter()) {
            return language.into();
        }
        let missing = system.days == LocaleTime::c_locale().days;
        if missing
            || system
                .days
                .iter()
                .chain(&system.months)
                .any(String::is_empty)
        {
            return (&AMERICAN).into();
        }
        // The system counts from Sunday.
        let monday_first = |names: &[String; WEEK]| {
            std::array::from_fn(|day| names[(day + 1) % WEEK].trim().to_owned())
        };
        let short_days: [String; WEEK] = monday_first(&system.abbreviated_days);
        // Chinese, Japanese and Korean number their months and name them first.
        let numbered = system.months[0]
            .trim()
            .starts_with(|c: char| c.is_ascii_digit());
        Self {
            days: monday_first(&system.days),
            short_days: short_days.map(|day| day.trim_end_matches('.').to_uppercase()),
            months: system
                .standalone_months
                .clone()
                .map(|month| capital(month.trim())),
            dated: system.months.clone().map(|month| month.trim().to_owned()),
            joint: (!numbered).then_some(" "),
            earlier: AMERICAN.earlier,
            later: AMERICAN.later,
        }
    }

    /// The weekday, the day and the month.
    pub fn date(&self, date: CivilDate) -> String {
        let day = &self.days[(date.weekday() as usize + WEEK - 1) % WEEK];
        let month = &self.dated[index(date.month)];
        match self.joint {
            Some(joint) => format!("{day}, {}{joint}{month}", date.day),
            None => format!("{day}, {month} {}", date.day),
        }
    }

    pub fn title(&self, month: Month) -> String {
        format!("{} {}", self.months[index(month.month)], month.year)
    }
}

fn index(month: u32) -> usize {
    month.clamp(1, MONTHS as u32) as usize - 1
}

fn capital(name: &str) -> String {
    let mut letters = name.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    first.chain(letters).collect()
}
