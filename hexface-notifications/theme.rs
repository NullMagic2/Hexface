//! Translate the notification color roles without loading arbitrary GTK CSS.
use super::*;
use hex_toolkit::css::CssProvider;

fn source(theme: &str, dirs: &DesktopDirectories) -> Option<String> {
    if theme.is_empty() || matches!(theme, "." | "..") || theme.contains('/') || theme.len() > 128 {
        return None;
    }
    let home = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".themes"));
    for root in home
        .into_iter()
        .chain(dirs.data.iter().map(|d| d.join("themes")))
    {
        let path = root.join(theme).join("xfce-notify-4.0/gtk.css");
        if path
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= 65536)
        {
            if let Ok(css) = std::fs::read_to_string(path) {
                return Some(css);
            }
        }
    }
    None
}

fn color(css: &str, selector: &str, key: &str) -> Option<String> {
    for rule in css.split('}') {
        let Some((names, values)) = rule.split_once('{') else {
            continue;
        };
        if !names.split(',').any(|s| s.trim().ends_with(selector)) {
            continue;
        }
        for pair in values.split(';') {
            let Some((name, value)) = pair.split_once(':') else {
                continue;
            };
            if name.trim() != key {
                continue;
            }
            let Some(hex) = value.trim().strip_prefix('#') else {
                continue;
            };
            if hex.bytes().all(|c| c.is_ascii_hexdigit()) {
                match hex.len() {
                    3 => return Some(hex.chars().flat_map(|c| [c, c]).collect()),
                    6 => return Some(hex.into()),
                    _ => (),
                }
            }
        }
    }
    None
}

fn luminance(rgb: &str) -> f64 {
    [0.2126, 0.7152, 0.0722]
        .into_iter()
        .enumerate()
        .map(|(i, weight)| {
            let v =
                u8::from_str_radix(&rgb[i * 2..i * 2 + 2], 16).unwrap_or_default() as f64 / 255.;
            weight
                * if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
        })
        .sum()
}
fn contrast(background: &str, foreground: &str) -> String {
    let a = luminance(background);
    let b = luminance(foreground);
    if (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5 {
        foreground.into()
    } else if a > 0.179 {
        "000000".into()
    } else {
        "ffffff".into()
    }
}

pub(super) fn palette(theme: &str, dirs: &DesktopDirectories) -> [String; 4] {
    let css = source(theme, dirs).unwrap_or_default();
    let bg =
        color(&css, "#XfceNotifyWindow", "background-color").unwrap_or_else(|| "f8fafc".into());
    let fg = contrast(
        &bg,
        &color(&css, "#XfceNotifyWindow label", "color").unwrap_or_else(|| "162434".into()),
    );
    let button = color(&css, "#XfceNotifyWindow button", "background-color")
        .unwrap_or_else(|| "dae6f4".into());
    let caption = contrast(
        &button,
        &color(&css, "#XfceNotifyWindow button", "color").unwrap_or_else(|| fg.clone()),
    );
    [bg, fg, button, caption]
}

pub(super) fn provider(theme: &str, dirs: &DesktopDirectories) -> Result<CssProvider> {
    let [bg, fg, button, caption] = palette(theme, dirs);
    provider_for([bg, fg, button, caption])
}

pub(super) fn provider_for([bg, fg, button, caption]: [String; 4]) -> Result<CssProvider> {
    let (track, fill) = if luminance(&bg) < 0.179 {
        ("50647c", "87d6ff")
    } else {
        ("b3bfd1", "055ec4")
    };
    let p = CssProvider::new();
    p.load_from_data(&format!("#notification-window, #notification-viewport, #notification-content, #notification-summary, #notification-body {{ background-color: #{bg}; color: #{fg}; }}
.notification-frame {{ border: 1px solid #{track}; }}
#notification-summary {{ font-weight: bold; }}
#notification-progress trough {{ background-color: #{track}; min-height: 12px; }}
#notification-progress trough progress {{ background-color: #{fill}; min-height: 12px; }}
#notification-action {{ background-color: #{button}; color: #{caption}; }}"),STYLE_PRIORITY+1)?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn colors_are_scoped_and_readable() {
        assert_eq!(
            color(
                "#XfceNotifyWindow { background-color:#abc; }",
                "#XfceNotifyWindow",
                "background-color"
            )
            .as_deref(),
            Some("aabbcc")
        );
        assert_eq!(contrast("ffffff", "eeeeee"), "000000");
        assert_eq!(contrast("101010", "101010"), "ffffff");
    }
}
