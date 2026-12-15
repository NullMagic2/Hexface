//! Typed settings controls shared by the panel and display editors.
use crate::{
    ComboBoxText, RadioButton, SpinButton, SpinButtonUpdatePolicy,
    desktop_panel::{
        layout::{PanelEdge, PanelMode},
        visibility::AutohideMode,
    },
    panel_plugins::SeparatorStyle,
    panel_tasks::TaskSort,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn choice(
    name: &str,
    label: &str,
    options: impl IntoIterator<Item = (&'static str, &'static str)>,
    current: &str,
) -> Result<ComboBoxText> {
    let c = ComboBoxText::new()?;
    c.widget().set_name(Some(name))?;
    c.widget().get_accessible()?.set_name(Some(label));
    for (key, title) in options {
        c.append(Some(key), title)?;
    }
    if !c.set_active_id(Some(current))? {
        return Err(format!("Unknown {label}").into());
    }
    Ok(c)
}

fn orientations(mode: &ComboBoxText, edge: PanelEdge, previous: PanelMode) -> Result<()> {
    use PanelMode::*;
    let options: &[_] = match edge {
        PanelEdge::Top | PanelEdge::Bottom => &[(Horizontal, "Horizontal")],
        PanelEdge::Left | PanelEdge::Right => &[(Vertical, "Vertical"), (Deskbar, "Deskbar")],
        PanelEdge::Floating => &[
            (Horizontal, "Horizontal"),
            (Vertical, "Vertical"),
            (Deskbar, "Deskbar"),
        ],
    };
    mode.remove_all();
    for (value, label) in options {
        mode.append(Some(value.key()), label)?;
    }
    mode.set_active(Some(
        options
            .iter()
            .position(|(m, _)| *m == previous)
            .unwrap_or(0),
    ))?;
    mode.widget().set_sensitive(options.len() > 1)?;
    Ok(())
}

pub(crate) fn placement(
    current: PanelEdge,
    orientation: PanelMode,
) -> Result<(ComboBoxText, ComboBoxText)> {
    use PanelEdge::*;
    let edge = choice(
        "panel-edge",
        "Panel position",
        [
            (Top, "Top"),
            (Bottom, "Bottom"),
            (Left, "Left"),
            (Right, "Right"),
            (Floating, "Floating"),
        ]
        .map(|(e, t)| (e.key(), t)),
        current.key(),
    )?;
    let mode = ComboBoxText::new()?;
    mode.widget().set_name(Some("panel-mode"))?;
    mode.widget()
        .get_accessible()?
        .set_name(Some("Orientation"));
    orientations(&mode, current, orientation)?;
    let target = mode.clone();
    edge.connect_changed(move |combo| {
        if let Ok(Some(id)) = combo.get_active_id()
            && let Ok(edge) = PanelEdge::parse(&id)
        {
            let old = target
                .get_active_id()
                .and_then(|id| PanelMode::parse(&id).ok())
                .unwrap_or(orientation);
            if let Err(e) = orientations(&target, edge, old) {
                eprintln!("Panel orientation: {e}");
            }
        }
    });
    Ok((edge, mode))
}

pub(crate) fn autohide(current: AutohideMode) -> Result<ComboBoxText> {
    use AutohideMode::*;
    choice(
        "panel-autohide-mode",
        "Autohide",
        [
            (Never, "Never"),
            (Always, "Always"),
            (Intelligent, "Intelligent"),
        ]
        .map(|(mode, label)| (mode.key(), label)),
        current.key(),
    )
}
fn group<T: Copy + Eq>(
    name: &str,
    current: T,
    options: impl IntoIterator<Item = (T, &'static str, &'static str)>,
) -> Result<Vec<(T, RadioButton)>> {
    let mut radios = Vec::new();
    for (value, key, title) in options {
        let button = match radios.first() {
            None => RadioButton::new(title),
            Some((_, first)) => RadioButton::new_from(title, first)?,
        };
        button.widget().set_name(Some(&format!("{name}-{key}")))?;
        button.widget().get_accessible()?.set_name(Some(title));
        radios.push((value, button));
    }
    // Connect live handlers only after the entire group reflects disk state.
    let (_, selected) = radios
        .iter()
        .find(|(value, _)| *value == current)
        .ok_or("Unknown radio selection")?;
    selected.set_active(true)?;
    Ok(radios)
}

pub(crate) fn sorting(current: TaskSort) -> Result<Vec<(TaskSort, RadioButton)>> {
    group(
        "panel-task-sort",
        current,
        TaskSort::ALL.map(|s| {
            (
                s,
                s.key(),
                match s {
                    TaskSort::Creation => "Creation time",
                    TaskSort::ApplicationCreation => "Application and creation time",
                    TaskSort::Title => "Window title",
                    TaskSort::ApplicationTitle => "Application and window title",
                    TaskSort::Manual => "Manual",
                },
            )
        }),
    )
}
pub(crate) fn separator(current: SeparatorStyle) -> Result<Vec<(SeparatorStyle, RadioButton)>> {
    group(
        "separator-style",
        current,
        SeparatorStyle::ALL.map(|s| (s, s.key(), s.name())),
    )
}

// Negative positions are relative to the origin. The layout model normalizes
// the entire group before checking the server's maximum framebuffer size.
pub(crate) fn position(maximum: u16, value: i16) -> Result<SpinButton> {
    let limit = f64::from(maximum.min(i16::MAX as u16));
    let spin = SpinButton::with_range(-limit, limit, 1.0)?;
    spin.set_digits(0)?;
    spin.set_numeric(true)?;
    spin.set_update_policy(SpinButtonUpdatePolicy::IfValid)?;
    spin.set_value(f64::from(value))?;
    Ok(spin)
}
pub(crate) fn coordinate(spin: &SpinButton) -> Result<i32> {
    let value = spin
        .entry()
        .get_text()?
        .trim()
        .parse::<i32>()
        .map_err(|_| "Enter a whole number of pixels")?;
    let (min, max) = spin.range();
    if !(min..=max).contains(&f64::from(value)) {
        return Err("Display position exceeds the layout limits".into());
    }
    spin.set_value(f64::from(value))?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edge_changes_offer_only_supported_orientations() -> Result<()> {
        let (edge, mode) = placement(PanelEdge::Left, PanelMode::Deskbar)?;
        assert_eq!(mode.get_active_id().as_deref(), Some("deskbar"));
        for (id, expected) in [
            ("right", "deskbar"),
            ("top", "horizontal"),
            ("bottom", "horizontal"),
            ("left", "vertical"),
            ("floating", "vertical"),
        ] {
            assert!(edge.set_active_id(Some(id))?);
            assert_eq!(mode.get_active_id().as_deref(), Some(expected));
            for value in [
                PanelMode::Vertical,
                PanelMode::Deskbar,
                PanelMode::Horizontal,
            ] {
                let allowed =
                    id == "floating" || matches!(id, "top" | "bottom") == value.horizontal();
                assert_eq!(mode.set_active_id(Some(value.key()))?, allowed);
            }
            mode.set_active_id(Some(expected))?;
        }
        Ok(())
    }
    #[test]
    fn choices_round_trip_saved_ids_without_duplicate_changes() -> Result<()> {
        for mode in [
            AutohideMode::Never,
            AutohideMode::Always,
            AutohideMode::Intelligent,
        ] {
            assert_eq!(autohide(mode)?.get_active_id().as_deref(), Some(mode.key()));
        }
        for style in SeparatorStyle::ALL {
            let choices = separator(style)?;
            assert_eq!(
                choices
                    .iter()
                    .filter(|(_, button)| button.is_active())
                    .map(|(s, _)| *s)
                    .collect::<Vec<_>>(),
                [style]
            );
        }
        let choices = sorting(TaskSort::Creation)?;
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        for (_, button) in &choices {
            let count = calls.clone();
            button.connect_toggled(move |change| {
                if change.current {
                    count.set(count.get() + 1)
                }
            })?;
        }
        for (_, button) in &choices {
            button.set_active(true)?;
            button.set_active(true)?;
            assert!(button.is_active());
            assert_eq!(
                choices.iter().filter(|(_, item)| item.is_active()).count(),
                1
            );
        }
        assert_eq!(calls.get(), TaskSort::ALL.len() - 1);
        Ok(())
    }
    #[test]
    fn coordinates_commit_signed_integers_and_reject_invalid_drafts() -> Result<()> {
        let x = position(8192, -640)?;
        assert_eq!(coordinate(&x)?, -640);
        for n in ["-8192", "8192", "0", "-1280"] {
            x.entry().set_text(n)?;
            assert_eq!(coordinate(&x)?, n.parse::<i32>()?);
        }
        for n in ["-8193", "8193", "1.5", "2px", ""] {
            x.entry().set_text(n)?;
            assert!(coordinate(&x).is_err());
        }
        assert_eq!(position(u16::MAX, 0)?.range(), (-32767.0, 32767.0));
        Ok(())
    }
}
