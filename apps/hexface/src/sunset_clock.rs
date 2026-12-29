//! Module: hexface.sunset_clock
//! Purpose: Draw the sunset landscape of the panel clock, its time and the date below it.
//! Created: 2026-12-23
//! Architecture: The landscape is a drawing in assets. Time and date follow two arcs around one
//! pivot, after the Ocaso design, and share the middle of the visible time. The date uses the
//! installed sans font. This module knows no widget and no clock setting; the panel keeps the
//! rasters and decides when to draw them.

use crate::geometry::PixelDimensions;
use crate::image::ImagePixels;
use crate::local_time::{CivilDate, LocaleTime};
use crate::scaling::ScaleFactor;
use crate::svg::{SvgDocument, SvgError};
use crate::system_fonts::SystemFontIndex;
use crate::text_attributes::TextFontDescription;
use crate::vector_path::{FlattenOptions, PathCommand, PathPoint};
use hexface_core::utils::locale::Languages;
use std::fmt::Write;

const LANDSCAPE: &str = include_str!("../assets/sunset-clock.svg");

// The design has its own units: the landscape is this large, and the panel scales it.
const WIDTH: f64 = 384.0;
const HEIGHT: f64 = 116.0;
/// The transparent left part, which lies under the neighbours of the clock.
const UNDER_NEIGHBOURS: f64 = 110.0;
/// Logical widths are multiples of this, so that they are whole pixels at quarter scales too.
const WIDTH_STEP: f64 = 4.0;

// Both arcs turn around this point. Advances along the time are arc lengths before scaling.
const PIVOT: [f64; 2] = [372.0, 161.8];
const TIME_RADIUS: f64 = 132.0;
const TIME_SCALE: f64 = 0.9;
const TIME_TILT_DEGREES: f64 = -24.0;
const COLON_ADVANCE: f64 = -40.0;
const COLON: &str = r#"<circle cy="-4.3" r="2.3"/><circle cy="7" r="2.3"/>"#;

const DATE_RADIUS: f64 = 101.0;
const DATE_BASELINE: f64 = 7.5;
const DATE_FONT_SIZE: f64 = 22.0;
const DATE_WEIGHT: i32 = 500;
const DATE_LONGEST: f64 = 77.0;
const DATE_LARGEST_SCALE: f64 = 1.03;
const SPACE_ADVANCE: f64 = 7.0;
const ONE_ADVANCE: f64 = 9.3;
const LETTER_GAP: f64 = 0.65;

/// The figures of the time, in a box of 18 by 24 units.
const FIGURES: [&str; 10] = [
    "M.1 14.1 C.1 5.8 4.55 -.4 10.5 -.4 C15.5 -.4 18.1 3.15 18.1 9.85 C18.1 18 14.3 24.45 7.65 24.45 C2.9 24.45 .1 20.95 .1 14.1 Z M5.3 14.55 C5.3 18.65 6.05 20.45 8.1 20.45 C11.18 20.45 12.9 14.55 12.9 9.25 C12.9 5.5 12.1 3.7 10.1 3.7 C7.1 3.7 5.3 9.15 5.3 14.55 Z",
    "M1.55 5.1 Q5.35 3.6 8.65 .55 Q9.2 0 10.2 0 L13.25 0 Q13.95 0 13.84 .84 C12.9 8.9 12.54 16 13.18 23.08 Q13.28 23.89 12.35 23.97 L8.74 24.1 Q7.86 24.15 7.8 23.25 Q7.28 15.18 8.4 6.46 Q6.36 8.12 3.18 9.16 Q2.48 9.36 2.27 8.74 L1.12 6.16 Q.84 5.38 1.55 5.1 Z",
    "M.45 5.55 C2.4 1.6 5.75 -.35 10.15 -.35 C15.2 -.35 18 2.45 17.55 6.9 C16.95 12.7 9.1 14.6 6.15 19.85 Q11.85 19.9 17.25 19.1 L16.95 23.6 Q10.1 24.65 .05 23.85 C.1 16.2 11.7 11.8 12.2 6.95 C12.65 2.4 6.6 3.05 3.45 8.1 Q1.45 7 .45 5.55 Z",
    "M.6 2.95 C4.8 -.9 16.3 -2.5 16.6 5.5 Q16.85 9.7 11.9 11.3 C20.15 12.5 18.7 24.3 7.3 24.4 Q2.85 24.4 -.15 22.25 L1.1 18.5 C5.65 21.3 12.05 20.7 12.05 16.55 Q12.05 12.95 3.8 13.6 L4.15 10.05 C8.05 10.05 11.55 9.25 11.55 6 C11.55 2.5 6.6 2.9 2.6 6.1 Z",
    "M11.6 .1 Q13.8 -.25 16.25 0 Q15.1 7.8 14.8 14.85 L18.1 14.7 L17.95 18.45 L14.55 18.6 L14.55 23.75 L9.45 24.1 L9.7 18.75 Q4 19 -.7 18.85 L-.45 15.35 Q4.85 6.55 11.6 .1 Z M4.25 15.15 L9.9 14.95 L10.85 6.65 Q7.4 10.25 4.25 15.15 Z",
    "M3.4 .25 Q10.1 .6 17.6 -.35 L17.1 3.95 Q11.8 4.55 7.1 4.45 L6.45 8.75 C13.9 7.8 17.5 10.55 17.05 16.3 C16.6 23.95 6.95 26.7 -.25 22.35 L1.05 18.65 C6.5 21.45 11.65 20.55 11.9 16.55 C12.15 12.75 7.7 11.7 1.65 13 Z",
    "M16.8 -.45 L16.2 3.5 Q8.35 3.95 6.3 10 Q8.05 8.9 10.55 8.95 C15.5 8.95 17.9 12 17.5 16.25 C17.1 21.3 13.3 24.45 8.4 24.45 C2.8 24.45 -.2 20.8 .15 14.75 C.75 5.9 6.95 -.35 16.8 -.45 Z M5.4 14.1 C4.5 18.3 6.05 20.6 8.55 20.6 C10.8 20.6 12.3 18.75 12.45 16.4 C12.7 12.55 9.05 11.5 5.4 14.1 Z",
    "M1 .4 Q9.85 .8 18.5 -.1 L18.1 3.65 Q8.5 14.35 7.65 23.65 L1.9 24.25 Q3.9 13.8 12.1 4.45 Q5.85 5.05 .6 4.8 Z",
    "M4.8 11.15 C-1.95 6.3 3.7 -.35 10.25 -.35 C17.65 -.35 20.1 6.95 13.05 11.35 C20.75 15.4 17.5 24.4 8.45 24.4 C-1.4 24.4 -2.7 15.6 4.8 11.15 Z M9.4 9.7 C13.7 7.8 13.5 3.25 9.95 3.25 C6.3 3.25 5.45 7.45 9.4 9.7 Z M8.5 13.4 C3.8 15.5 3.75 20.7 8.55 20.7 C13.3 20.7 13.55 15.6 8.5 13.4 Z",
    "M1.05 24.4 L1.65 20.55 Q9.2 20.2 11.6 14 Q9.5 15.15 7.1 15.1 C2.35 15.1 .05 11.85 .45 7.85 C.95 2.85 4.9 -.35 9.85 -.35 C15.35 -.35 18.3 3.5 17.9 9.25 C17.3 18 11.45 24.15 1.05 24.4 Z M12.55 9.95 C13.5 5.95 12.05 3.55 9.55 3.55 C7.2 3.55 5.65 5.45 5.5 7.75 C5.2 11.55 9.25 12.6 12.55 9.95 Z",
];

// The visible edges of a first and a last figure, in radians from the middle of the figure.
const LEFT_EDGES: [f64; 3] = [-0.0614, -0.0511, -0.0655];
const RIGHT_EDGES: [f64; 10] = [
    0.0611, 0.0304, 0.0588, 0.0572, 0.0634, 0.0562, 0.0595, 0.0591, 0.0588, 0.0592,
];

/// The short months of the languages that the design covers, and whether the month comes first.
struct Months {
    names: [&'static str; 12],
    first: bool,
}

static PORTUGUESE: Months = Months {
    names: [
        "jan", "fev", "mar", "abr", "mai", "jun", "jul", "ago", "set", "out", "nov", "dez",
    ],
    first: false,
};

static GREEK: Months = Months {
    names: [
        "Ιαν", "Φεβ", "Μαρ", "Απρ", "Μαΐ", "Ιουν", "Ιουλ", "Αυγ", "Σεπ", "Οκτ", "Νοε", "Δεκ",
    ],
    first: false,
};

static SPANISH: Months = Months {
    names: [
        "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sept", "oct", "nov", "dic",
    ],
    first: false,
};

static BRITISH: Months = Months {
    names: [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sept", "Oct", "Nov", "Dec",
    ],
    first: false,
};

static AMERICAN: Months = Months {
    names: [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ],
    first: true,
};

/// The day and the short month in the first language of the user. A language outside the design
/// takes its month from the system, and English when that is missing or cannot stand on an arc.
pub fn date_label(date: CivilDate, languages: &Languages, system: &LocaleTime) -> String {
    let known = [
        ("pt", &PORTUGUESE),
        ("el", &GREEK),
        ("es", &SPANISH),
        ("en_US", &AMERICAN),
        ("en", &BRITISH),
    ];
    let index = date.month.clamp(1, 12) as usize - 1;
    let (month, first) = match languages.first().select(known.into_iter()) {
        Some(months) => (months.names[index], months.first),
        None => {
            let month = system.abbreviated_months[index]
                .trim()
                .trim_end_matches('.');
            if system.abbreviated_months == LocaleTime::c_locale().abbreviated_months
                || month.is_empty()
                || !month.chars().all(stands_alone)
            {
                (AMERICAN.names[index], AMERICAN.first)
            } else {
                // Chinese, Japanese and Korean number their months and name them first.
                (
                    month,
                    month.starts_with(|first: char| first.is_ascii_digit()),
                )
            }
        }
    };
    if first {
        format!("{month} {}", date.day)
    } else {
        format!("{} {month}", date.day)
    }
}

/// Letters of these scripts neither join nor combine, so each can turn by itself.
fn stands_alone(character: char) -> bool {
    matches!(character, ' '..='\u{58f}' | '\u{10a0}'..='\u{11ff}' | '\u{2e80}'..='\u{d7a3}')
}

fn logical_width(units: f64, height: i32) -> i32 {
    let width = units * f64::from(height.max(1)) / HEIGHT;
    ((width / WIDTH_STEP).ceil() * WIDTH_STEP) as i32
}

/// The width of the landscape on a panel of this height, in logical pixels.
pub fn landscape_width(height: i32) -> i32 {
    logical_width(WIDTH, height)
}

/// The width of the part that belongs to the clock alone.
pub fn clock_width(height: i32) -> i32 {
    logical_width(WIDTH - UNDER_NEIGHBOURS, height)
}

/// The landscape in device pixels, for an area of this logical size.
pub fn landscape(size: PixelDimensions, scale: ScaleFactor) -> Result<ImagePixels, SvgError> {
    render(LANDSCAPE, size, scale)
}

/// The time and the date in device pixels, for the right part of the landscape.
pub fn words(
    [hour, minute]: [u32; 2],
    date: &str,
    size: PixelDimensions,
    scale: ScaleFactor,
) -> Result<ImagePixels, SvgError> {
    let mut drawing = String::from(r#"<g fill="white" fill-rule="evenodd">"#);
    let hours = figures(hour, true);
    let minutes = figures(minute, false);
    for (figure, advance) in hours.into_iter().chain(minutes) {
        let figure = format!(
            r#"<path transform="translate(-9 -12)" d="{}"/>"#,
            FIGURES[figure]
        );
        place(
            &mut drawing,
            &figure,
            TIME_RADIUS,
            time_angle(advance),
            TIME_SCALE,
        );
    }
    let colon = time_angle(COLON_ADVANCE);
    place(&mut drawing, COLON, TIME_RADIUS, colon, TIME_SCALE);
    // The date stands around the middle between the outer edges of the time.
    let [(first, start), _] = hours;
    let [_, (last, end)] = minutes;
    let left = time_angle(start) + LEFT_EDGES[first.min(LEFT_EDGES.len() - 1)];
    let right = time_angle(end) + RIGHT_EDGES[last.min(RIGHT_EDGES.len() - 1)];
    date_marks(&mut drawing, date, (left + right) / 2.0);
    drawing.push_str("</g>");
    render(&drawing, size, scale)
}

/// Draws the right part of the design that has the proportions of `size`.
fn render(
    drawing: &str,
    size: PixelDimensions,
    scale: ScaleFactor,
) -> Result<ImagePixels, SvgError> {
    let (width, height) = (size.width(), size.height());
    let units = HEIGHT * f64::from(width) / f64::from(height);
    let document = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="{} 0 {units} {HEIGHT}">{drawing}</svg>"#,
        WIDTH - units
    );
    let device = scale
        .snap_rect(size.bounds())
        .map_err(|_| crate::ToolkitError::new(crate::ErrorDomain::Render, crate::ErrorKind::InvalidGeometry, "svg: invalid render size"))?;
    SvgDocument::parse(document.as_bytes())?.render(device.width(), device.height(), None)
}

fn time_angle(advance: f64) -> f64 {
    TIME_TILT_DEGREES.to_radians() + (advance - COLON_ADVANCE) * TIME_SCALE / TIME_RADIUS
}

/// Two figures and where they stand beside the colon. Round shoulders and the flare at the foot
/// of a neighbour need other gaps, which the design gives pair by pair.
fn figures(value: u32, hour: bool) -> [(usize, f64); 2] {
    let pair @ [a, b] = [value / 10 % 10, value % 10];
    let mut width;
    let [first, second] = if hour {
        width = if a == 1 { 18.25 } else { 22.7 };
        width += match pair {
            [2, 1] => 0.6 - 3.3,
            [_, 1] => -3.3,
            [2, 3] => 0.6,
            [_, 7] => -1.1,
            [1, 4 | 5] => 0.6,
            _ => 0.0,
        };
        let inner = if b == 1 { -56.75 } else { -58.0 };
        [inner - width, inner]
    } else {
        width = if a == 1 { 18.2 } else { 22.1 };
        width += match pair {
            [0 | 3, 1] => 0.55 - 2.6,
            [2, 1] => 0.55 + 0.65 - 2.6,
            [4, 1] => 0.65 - 2.6,
            [_, 1] => -2.6,
            [2 | 4, 4] => 0.65,
            _ => 0.0,
        };
        let inner = if a == 1 { -24.25 } else { -23.0 };
        [inner, inner + width]
    };
    [(a as usize, first), (b as usize, second)]
}

/// Adds a drawing around the origin, upright on an arc at this angle.
fn place(target: &mut String, drawing: &str, radius: f64, angle: f64, scale: f64) {
    let x = PIVOT[0] + radius * angle.sin();
    let y = PIVOT[1] - radius * angle.cos();
    let degrees = angle.to_degrees();
    let _ = write!(
        target,
        r#"<g transform="translate({x:.4} {y:.4}) rotate({degrees:.4}) scale({scale:.5})">{drawing}</g>"#
    );
}

/// A letter of the date around the middle of its advance.
struct Letter {
    advance: f64,
    path: String,
    points: Vec<[f64; 2]>,
}

impl Letter {
    fn space() -> Self {
        Self {
            advance: SPACE_ADVANCE,
            path: String::new(),
            points: Vec::new(),
        }
    }

    /// The outline in a font, or in another one that has this letter.
    fn new(index: &'static SystemFontIndex, character: char) -> Option<Self> {
        if character == ' ' {
            return Some(Self::space());
        }
        let description = TextFontDescription {
            family: Some("sans-serif".into()),
            weight: DATE_WEIGHT,
            ..Default::default()
        };
        let mut font = index.resolve(&description)?.font();
        if font.glyph_for_char(character).ok()?.is_none() {
            font = index.covering_font(&font, character)?;
        }
        let outline = font
            .glyph_outline(font.glyph_for_char(character).ok()??)
            .ok()?;
        let unit = DATE_FONT_SIZE / f64::from(font.units_per_em());
        let width = f64::from(outline.metrics().advance_width) * unit;
        let position = |point: PathPoint| {
            [
                point.x() * unit - width / 2.0,
                DATE_BASELINE - point.y() * unit,
            ]
        };
        let mut path = String::new();
        for command in outline.path().commands() {
            let (name, points) = match *command {
                PathCommand::Move(to) => ('M', vec![to]),
                PathCommand::Line(to) => ('L', vec![to]),
                PathCommand::Quadratic { control, end } => ('Q', vec![control, end]),
                PathCommand::Cubic {
                    control_one,
                    control_two,
                    end,
                } => ('C', vec![control_one, control_two, end]),
                PathCommand::Close => ('Z', Vec::new()),
            };
            path.push(name);
            for [x, y] in points.into_iter().map(position) {
                let _ = write!(path, "{x:.3} {y:.3} ");
            }
        }
        let flat = outline.path().flatten(FlattenOptions::default()).ok()?;
        Some(Self {
            advance: if character == '1' {
                ONE_ADVANCE
            } else {
                width + LETTER_GAP
            },
            path,
            points: flat.points().iter().copied().map(position).collect(),
        })
    }

    /// The angles of the visible edges on the arc of the date, from the middle of the letter.
    fn edges(&self, scale: f64) -> [f64; 2] {
        let angles = self
            .points
            .iter()
            .map(|[x, y]| (x * scale).atan2(DATE_RADIUS - y * scale));
        [
            angles.clone().fold(0.0, f64::min),
            angles.fold(0.0, f64::max),
        ]
    }
}

/// Adds the date with the middle of its visible part at this angle.
fn date_marks(target: &mut String, date: &str, middle: f64) {
    let index = SystemFontIndex::installed();
    let letters: Vec<_> = date
        .chars()
        .filter_map(|character| Letter::new(index, character))
        .collect();
    let (Some(first), Some(last)) = (letters.first(), letters.last()) else {
        return;
    };
    let length: f64 = letters.iter().map(|letter| letter.advance).sum();
    if length <= 0.0 {
        return;
    }
    let scale = DATE_LARGEST_SCALE.min(DATE_LONGEST / length);
    let angle = |advance: f64| advance * scale / DATE_RADIUS;
    let left = angle((first.advance - length) / 2.0) + first.edges(scale)[0];
    let right = angle((length - last.advance) / 2.0) + last.edges(scale)[1];
    let mut start = middle - (left + right) / 2.0 - angle(length / 2.0);
    for letter in &letters {
        let width = angle(letter.advance);
        if !letter.path.is_empty() {
            let path = format!(r#"<path fill-rule="nonzero" d="{}"/>"#, letter.path);
            place(target, &path, DATE_RADIUS, start + width / 2.0, scale);
        }
        start += width;
    }
}
