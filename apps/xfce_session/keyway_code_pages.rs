//! The Windows code pages each layout's Alt codes use, and what Keyway's two example codes type
//! in them. Generated from Keyway's data/layout_code_pages.toml and data/code_pages.
use crate::keyway_config::{CodePage, KeywayConfig};

/// The pages for a layout: the configuration's own first, then the exact variant, then the
/// plain layout.
pub(super) fn of(id: &str, config: &KeywayConfig) -> CodePage {
    let base = id.split('+').next().unwrap_or(id);
    let custom = [id, base]
        .into_iter()
        .find_map(|key| config.alt_codes_code_pages.get(key));
    if let Some(pages) = custom {
        return *pages;
    }
    let (oem, ansi) = known(id).or_else(|| known(base)).unwrap_or((437, 1252));
    CodePage { oem, ansi }
}

/// Such as "Alt+130 = é    Alt+0225 = á".
pub(super) fn examples(pages: CodePage) -> String {
    let (oem, ansi) = (oem_130(pages.oem), ansi_225(pages.ansi));
    format!("Alt+130 = {oem}    Alt+0225 = {ansi}")
}

fn known(id: &str) -> Option<(u16, u16)> {
    Some(match id {
        "at" | "au" | "be" | "br" | "bw" | "ca" | "cd" | "ch" | "cm" | "de" | "dk" | "dz"
        | "es" | "fi" | "fo" | "fr" | "gb" | "gh" | "gn" | "id" | "ie" | "is" | "it" | "latam"
        | "ml" | "my" | "ng" | "nl" | "no" | "nz" | "pt" | "se" | "sn" | "tg" | "za" => (850, 1252),
        "al" | "ba" | "cz" | "hr" | "hu" | "md" | "me" | "pl" | "ro" | "rs+latin" | "si" | "sk"
        | "tm" => (852, 1250),
        "bg" | "by" | "kg" | "kz" | "mk" | "mn" | "ru" | "tj" | "ua" | "uz" => (866, 1251),
        "rs" => (855, 1251),
        "ee" | "lt" | "lv" => (775, 1257),
        "af" | "ara" | "eg" | "iq" | "ir" | "ma" | "pk" | "sy" => (720, 1256),
        "az" | "tr" => (857, 1254),
        "gr" => (737, 1253),
        "il" => (862, 1255),
        "th" => (874, 874),
        "vn" => (1258, 1258),
        _ => return None,
    })
}

fn oem_130(page: u16) -> char {
    match page {
        437 | 720 | 775 | 850 | 852 | 857 | 858 | 860 | 861 | 863 | 865 => '\u{e9}', // é
        737 => '\u{393}',                                                            // Γ
        855 => '\u{453}',                                                            // ѓ
        862 => '\u{5d2}',
        864 => '\u{2219}',
        866 => '\u{412}', // В
        1250 | 1251 | 1252 | 1253 | 1254 | 1255 | 1256 | 1257 | 1258 => '\u{201a}',
        _ => '–',
    }
}

fn ansi_225(page: u16) -> char {
    match page {
        437 | 775 | 850 | 852 | 857 | 858 | 860 | 861 | 862 | 863 | 865 => '\u{df}', // ß
        720 => '\u{637}',
        737 => '\u{3ac}', // ά
        855 => '\u{440}', // р
        864 => '\u{fed3}',
        866 => '\u{441}', // с
        869 => '\u{3b7}', // η
        874 => '\u{e41}',
        1250 | 1252 | 1254 | 1258 => '\u{e1}', // á
        1251 => '\u{431}',                     // б
        1253 => '\u{3b1}',                     // α
        1255 => '\u{5d1}',
        1256 => '\u{644}',
        1257 => '\u{12f}', // į
        _ => '–',
    }
}

#[cfg(test)]
#[test]
fn examples_come_from_the_layouts_code_pages() {
    let config = KeywayConfig::default();
    let shown = |id: &str| examples(of(id, &config));
    assert_eq!(shown("br"), "Alt+130 = é    Alt+0225 = á");
    assert_eq!(shown("gr+simple"), "Alt+130 = Γ    Alt+0225 = α");
}
