//! Module: hexface.settings_access
//! Purpose: Keep native settings controls named, keyboard reachable and visible in small views.
//! Created: 2026-12-07
//! Architecture: Installed SDK accessibility, focus, scrolling and translation APIs own widget
//! behavior. The shared dialog adapter labels controls from their visible context, preserves
//! explicit labels and reveals focus through nested viewports without changing logical scale.
use hex_toolkit::context::MainLoop;
use hex_toolkit::widget_box::WidgetBox;
use hex_toolkit::{Button, Label, OwnedWidget, Window};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// An external WM destroy can retire the native resource before the widget's delete dispatch.
pub(crate) fn closed_window(window: &Window) -> bool {
    window.widget().is_destroyed()
        || window
            .widget()
            .get_window()
            .is_some_and(|native| native.is_destroyed())
}
fn add(root: &WidgetBox, widget: OwnedWidget) -> Result<()> {
    widget.widget_state().show()?;
    root.pack_start(widget, false, true, 0)?;
    Ok(())
}

use hex_toolkit::accessibility::AccessibleRelationType;
use hex_toolkit::gdk_event::GdkEventType;
use hex_toolkit::widget::WidgetEventKind;
use hex_toolkit::{CheckButton, ComboBoxText, ScrolledWindow, SpinButton};
use crate::session_host::window_kit::KEY_ESCAPE as ESCAPE;
const LIMIT: usize = 2048;
const FOCUS_MARGIN: f64 = 4.0;
const AUDIT_MS: u64 = 100;
pub fn text(source: &str) -> String {
    let context = hex_toolkit::localization::TranslationContext::new();
    context
        .translate(Some("xfce4-settings"), source)
        .unwrap_or_else(|_| source.into())
}

pub fn name(widget: &hex_toolkit::widget::WidgetState, label: &str) -> Result<()> {
    if widget
        .peek_accessible()
        .and_then(|a| a.explicit_name())
        .as_deref()
        == Some(label)
    {
        return Ok(());
    }
    let accessible = widget.get_accessible()?;
    accessible.set_name(Some(label));
    Ok(())
}

fn visit(object: &OwnedWidget, budget: &mut usize, context: Option<String>) -> Result<()> {
    if *budget >= LIMIT {
        return Err("Settings control inventory exceeds its limit".into());
    }
    *budget += 1;
    let context = object
        .widget_state()
        .peek_accessible()
        .and_then(|a| a.explicit_name())
        .or(context);
    let mut previous = None::<Label>;
    for child in object.all_children()? {
        if let Some(label) = child.downcast_ref::<Label>() {
            if !label.text().trim().is_empty() {
                previous = Some(label.clone());
            }
        }
        let state = child.widget_state();
        let control = state.can_focus()
            || child.downcast_ref::<ComboBoxText>().is_some()
            || child.downcast_ref::<SpinButton>().is_some();
        if control {
            let own = child
                .downcast_ref::<Button>()
                .map(Button::label)
                .or_else(|| child.downcast_ref::<CheckButton>().map(CheckButton::label));
            let has_caption = own.as_ref().is_some_and(|s| !s.trim().is_empty());
            let visible = own
                .filter(|s| !s.trim().is_empty())
                .or_else(|| previous.as_ref().map(Label::text))
                .or_else(|| state.get_tooltip_text())
                .or_else(|| context.clone());
            let accessible = state.get_accessible()?;
            if accessible.explicit_name().is_none() {
                if let Some(label) = visible {
                    accessible.set_name(Some(&label));
                }
            }
            if let Some(label) = previous.as_ref().filter(|_| !has_caption) {
                let target = label.widget().get_accessible()?;
                accessible.add_relationship(AccessibleRelationType::LabelledBy, &target);
                target.add_relationship(AccessibleRelationType::LabelFor, &accessible);
            }
        }
        let inherited = state
            .peek_accessible()
            .and_then(|a| a.explicit_name())
            .or_else(|| context.clone());
        visit(&child, budget, inherited)?;
    }
    Ok(())
}

fn reveal_target(window: &Window, target: &hex_toolkit::widget::WidgetState) -> Result<()> {
    let mut pending = vec![OwnedWidget::new(window.clone())];
    let mut scrollers = Vec::new();
    let mut count = 0;
    while let Some(object) = pending.pop() {
        count += 1;
        if count > LIMIT {
            break;
        }
        if let Some(scroll) = object.downcast_ref::<ScrolledWindow>() {
            if target.is_ancestor(&scroll.widget()).unwrap_or(false) {
                scrollers.push(scroll.clone());
            }
        }
        pending.extend(object.all_children()?);
    }
    // Inner adjustments settle before an outer viewport reveals the resulting focused rectangle.
    for scroll in scrollers.into_iter().rev() {
        let Some((x, y)) = target.translate_coordinates(&scroll.widget(), 0, 0)? else {
            continue;
        };
        let allocation = target.allocation();
        for (adjustment, origin, length) in [
            (scroll.hadjustment(), x, allocation.width),
            (scroll.vadjustment(), y, allocation.height),
        ] {
            let s = adjustment.snapshot();
            if s.page_size <= 0.0 {
                continue;
            }
            let start = s.value + f64::from(origin);
            let end = start + f64::from(length);
            let value = if f64::from(length) > s.page_size {
                start - FOCUS_MARGIN
            } else if origin < 0 {
                start - FOCUS_MARGIN
            } else if f64::from(origin + length) > s.page_size {
                end - s.page_size + FOCUS_MARGIN
            } else {
                s.value
            };
            if (value - s.value).abs() > FOCUS_MARGIN {
                adjustment.set_value(value)?;
            }
        }
    }
    Ok(())
}

fn controls(window: &Window) -> Result<Vec<OwnedWidget>> {
    let mut result = Vec::new();
    let mut pending = vec![OwnedWidget::new(window.clone())];
    let mut count = 0;
    while let Some(object) = pending.pop() {
        count += 1;
        if count > LIMIT {
            return Err("Settings navigation exceeds its limit".into());
        }
        let w = object.widget_state();
        if !w.is_visible() || !w.is_sensitive() {
            continue;
        }
        if w.can_focus() && object.downcast_ref::<ScrolledWindow>().is_none() {
            result.push(object);
            continue;
        }
        let mut children = object.all_children()?;
        children.reverse();
        pending.extend(children);
    }
    Ok(result)
}

fn viewport_geometry(window: &Window) -> Result<Vec<(u64, u64, u64, u64)>> {
    let mut result = Vec::new();
    let mut pending = vec![OwnedWidget::new(window.clone())];
    let mut count = 0;
    while let Some(object) = pending.pop() {
        count += 1;
        if count > LIMIT {
            return Err("Settings viewport inventory exceeds its limit".into());
        }
        if let Some(scroll) = object.downcast_ref::<ScrolledWindow>() {
            let h = scroll.hadjustment().snapshot();
            let v = scroll.vadjustment().snapshot();
            result.push((
                h.page_size.to_bits(),
                h.upper.to_bits(),
                v.page_size.to_bits(),
                v.upper.to_bits(),
            ));
        }
        pending.extend(object.all_children()?);
    }
    Ok(result)
}

pub fn prepare(window: &Window, root: &WidgetBox) -> Result<()> {
    let help = Label::new(text(
        "Tab / Shift+Tab: move. Arrows: choose. Enter / Space: activate. Esc: close.",
    ));
    help.set_line_wrap(true)?;
    help.widget().set_name(Some("settings-navigation-help"))?;
    add(root, OwnedWidget::new(help))?;
    let close = Button::new(text("Close"));
    close.widget().set_name(Some("settings-dialog-close"))?;
    name(&close.widget(), &text("Close"))?;
    close
        .widget()
        .get_style_context()?
        .add_class("suggested-action")?;
    let weak = window.downgrade();
    close.connect_clicked(move |_| {
        if let Some(window) = weak.upgrade() {
            window.widget().destroy();
        }
    })?;
    let footer = WidgetBox::new(hex_toolkit::box_layout::BoxOrientation::Horizontal, 12);
    footer.pack_end(OwnedWidget::new(close), false, false, 0)?;
    add(root, OwnedWidget::new(footer))?;
    prepare_controls(window)
}

pub fn prepare_controls(window: &Window) -> Result<()> {
    window.set_focus_visible(true)?;
    let weak = window.downgrade();
    window
        .widget()
        .connect_specific_event_after(WidgetEventKind::KeyPress, move |event| {
            if event.event.get_event_type() == GdkEventType::KeyPress
                && event.event.get_keyval() == Some(ESCAPE)
            {
                if let Some(window) = weak.upgrade() {
                    window.widget().destroy();
                }
                true
            } else {
                false
            }
        })?;
    Ok(())
}

// Inspection and focus mutation start only after the native window has finished mapping.
pub fn install(
    main_loop: &MainLoop,
    window: &Window,
    display: &hex_toolkit::GdkNativeDisplay,
    context: &hex_toolkit::MainContext,
) -> Result<()> {
    hex_toolkit::desktop_ui::follow(main_loop, window, display, context)?;
    let pending_focus = std::rc::Rc::new(std::cell::Cell::new(true));
    let changed = pending_focus.clone();
    window.connect_set_focus(true, move |_| {
        changed.set(true);
    });
    let weak = window.downgrade();
    let navigation = std::rc::Rc::new(std::cell::RefCell::new(std::collections::VecDeque::<(
        String,
        bool,
    )>::new()));
    let queued = navigation.clone();
    let dialog = window.downgrade();
    window
        .widget()
        .connect_specific_event(WidgetEventKind::KeyPress, move |event| {
            let state = event.event.get_state().unwrap_or_default();
            if state & (4 | 8 | 64) != 0 {
                return false;
            }
            let Some(key) = event.event.get_keyval().and_then(hex_toolkit::keyval_name) else {
                return false;
            };
            let tab = matches!(&*key, "Tab" | "ISO_Left_Tab");
            // Editors, sliders, combo boxes and other composite controls
            // must get first use of arrows and activation keys.
            if !tab
                && !(matches!(
                    &*key,
                    "Home"
                        | "End"
                        | "Left"
                        | "Right"
                        | "Up"
                        | "Down"
                        | "Return"
                        | "KP_Enter"
                        | "space"
                ) && dialog
                    .upgrade()
                    .and_then(|w| w.get_focus())
                    .is_some_and(|w| {
                        // HexTk focuses the button inside a ComboBoxText.
                        // Let the combo receive its native row navigation.
                        w.downcast_ref::<Button>().is_some()
                            && !(matches!(&*key, "Home" | "End" | "Up" | "Down")
                                && w.widget_state()
                                    .get_ancestor::<ComboBoxText>()
                                    .is_ok_and(|combo| combo.is_some()))
                    }))
            {
                return false;
            }
            if queued.borrow().len() < 64 {
                queued.borrow_mut().push_back((key, state & 1 != 0));
            }
            true
        })?;
    let mut last_size = None;
    let mut viewport = None;
    let mut visited = false;
    let audit_source = main_loop.timeout_add(AUDIT_MS, move || {
        let Some(window) = weak.upgrade().filter(|w| !closed_window(w)) else {
            return false;
        };
        let allocation = window.widget().allocation();
        let size = (
            allocation.width,
            allocation.height,
            window.widget().get_window().map(|w| w.get_scale_factor()),
        );
        let resized = last_size.as_ref() != Some(&size);
        if resized {
            last_size = Some(size);
        }
        let event = navigation.borrow_mut().pop_front();
        let navigated = event.is_some();
        if let Some((key, shift)) = event {
            let _ = navigate(&window, &key, shift, false);
            pending_focus.set(true);
        }
        if !visited || resized || navigated || pending_focus.get() {
            let current = viewport_geometry(&window).unwrap_or_default();
            if viewport.as_ref() != Some(&current) {
                viewport = Some(current);
                pending_focus.set(true);
            }
            let _ = visit(&OwnedWidget::new(window.clone()), &mut 0, None);
            visited = true;
        }
        if pending_focus.replace(false) {
            if let Some(focus) = window.get_focus() {
                let _ = reveal_target(&window, &focus.widget_state());
            }
        }
        true
    })?;
    let cleanup_loop = main_loop.clone();
    window.widget().connect_changed(move |change| {
        if matches!(change, hex_toolkit::widget::WidgetChange::Destroyed) {
            cleanup_loop.source_remove(audit_source);
        }
    })?;
    Ok(())
}

pub fn fit(window: &Window, display: &hex_toolkit::GdkNativeDisplay) -> Result<()> {
    hex_toolkit::desktop_ui::fit_initial(window, display)
}

fn next(points: &[(i32, i32)], current: Option<usize>, key: &str, shift: bool) -> Option<usize> {
    let n = points.len();
    let end = n.checked_sub(1)?;
    let backwards = matches!(key, "Left" | "Up" | "ISO_Left_Tab") || (key == "Tab" && shift);
    match key {
        "Home" => return Some(0),
        "End" => return Some(end),
        "Tab" | "ISO_Left_Tab" | "Left" | "Right" | "Up" | "Down" => (),
        _ => return None,
    }
    let Some(i) = current else {
        return Some(if backwards { end } else { 0 });
    };
    // Arrows follow the displayed layout. Tab follows widget order even
    // when controls happen to overlap, e.g. during a panel relayout.
    if !matches!(key, "Tab" | "ISO_Left_Tab") {
        let (x, y) = points[i];
        let candidate = points
            .iter()
            .enumerate()
            .filter_map(|(j, &(a, b))| {
                let (dx, dy) = (i64::from(a) - i64::from(x), i64::from(b) - i64::from(y));
                let (along, across) = match key {
                    "Left" => (-dx, dy),
                    "Right" => (dx, dy),
                    "Up" => (-dy, dx),
                    _ => (dy, dx),
                };
                (along > 0).then_some((along + 3 * across.abs(), j))
            })
            .min();
        if let Some((_, j)) = candidate {
            return Some(j);
        }
    }
    Some(if backwards {
        (i + n - 1) % n
    } else {
        (i + 1) % n
    })
}

fn focus(window: &Window, target: &OwnedWidget) -> Result<()> {
    reveal_target(window, &target.widget_state())?;
    window.set_focus(Some(target))?;
    Ok(())
}

pub(super) fn navigate(window: &Window, key: &str, shift: bool, panel: bool) -> Result<bool> {
    let mut controls = controls(window)?;
    // Grid storage is in reverse insertion order. Follow the physical panel,
    // including panels placed vertically or rearranged by the user.
    if panel {
        let size = window.widget().allocation();
        controls.sort_by_cached_key(|c| {
            let w = c.widget_state();
            let (x, y) = w
                .translate_coordinates(&window.widget(), 0, 0)
                .ok()
                .flatten()
                .unwrap_or_default();
            if size.width >= size.height {
                (x, y)
            } else {
                (y, x)
            }
        });
    }
    let current = controls.iter().position(|c| c.widget_state().is_focus());
    if matches!(key, "Return" | "KP_Enter" | "space") {
        let Some(i) = current else { return Ok(false) };
        let item = &controls[i];
        if let Some(button) = item.downcast_ref::<Button>() {
            button.clicked()?;
        } else if let Some(menu) = item.downcast_ref::<hex_toolkit::menu_button::MenuButton>() {
            menu.body().button().clicked()?;
        } else {
            return Ok(false);
        }
        return Ok(true);
    }
    let points: Vec<_> = controls
        .iter()
        .map(|c| {
            let w = c.widget_state();
            let rect = w.allocation();
            w.translate_coordinates(&window.widget(), rect.width / 2, rect.height / 2)
                .ok()
                .flatten()
                .unwrap_or((rect.x, rect.y))
        })
        .collect();
    let Some(i) = next(&points, current, key, shift) else {
        return Ok(false);
    };
    focus(window, &controls[i])?;
    Ok(true)
}

#[cfg(test)]
mod navigation_tests {
    use super::*;
    #[test]
    fn spatial_and_tab_navigation() {
        let layout = [(0, 0), (0, 90), (120, 0), (240, 0)];
        assert_eq!(next(&layout, Some(0), "Right", false), Some(2));
        assert_eq!(next(&layout, Some(0), "Down", false), Some(1));
        assert_eq!(next(&layout, Some(2), "Left", false), Some(0));
        assert_eq!(next(&layout, Some(0), "Tab", true), Some(3));
        assert_eq!(next(&layout, Some(3), "Tab", false), Some(0));
        assert_eq!(next(&layout, None, "ISO_Left_Tab", false), Some(3));
        assert_eq!(next(&layout, Some(2), "End", false), Some(3));
        assert_eq!(next(&[], None, "Home", false), None);
    }
}
