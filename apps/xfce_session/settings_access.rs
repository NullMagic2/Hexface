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
fn add(root: &WidgetBox, widget: OwnedWidget) -> Result<()> {
    widget.widget_state().show()?;
    root.pack_start(widget, false, true, 0)?;
    Ok(())
}
fn closed_window(window: &Window) -> bool {
    window.widget().is_destroyed()
        || window
            .widget()
            .get_window()
            .is_some_and(|w| w.is_destroyed())
}

use hex_toolkit::accessibility::AccessibleRelationType;
use hex_toolkit::gdk_event::GdkEventType;
use hex_toolkit::widget::WidgetEventKind;
use hex_toolkit::{CheckButton, ComboBoxText, ScrolledWindow, SpinButton};
const LIMIT: usize = 2048;
const FOCUS_MARGIN: f64 = 4.0;
const ESCAPE: u32 = 0xff1b;
const AUDIT_MS: u64 = 100;
pub fn text(source: &str) -> String {
    let context = hex_toolkit::localization::TranslationContext::new();
    context
        .translate(Some("xfce4-settings"), source)
        .unwrap_or_else(|_| source.into())
}

pub fn name(widget: &hex_toolkit::widget::WidgetState, label: &str) -> Result<()> {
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
    let weak = window.downgrade();
    close.connect_clicked(move |_| {
        if let Some(window) = weak.upgrade() {
            window.widget().destroy();
        }
    })?;
    add(root, OwnedWidget::new(close))?;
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
    let navigation = std::rc::Rc::new(std::cell::RefCell::new(
        std::collections::VecDeque::<bool>::new(),
    ));
    let queued = navigation.clone();
    window
        .widget()
        .connect_specific_event(WidgetEventKind::KeyPress, move |event| {
            const TAB: u32 = 0xff09;
            const BACK_TAB: u32 = 0xfe20;
            const SHIFT: u32 = 1;
            const COMMAND_MODIFIERS: u32 = 4 | 8 | (1 << 6);
            let key = event.event.get_keyval();
            let state = event.event.get_state().unwrap_or_default();
            if matches!(key, Some(TAB | BACK_TAB)) && state & COMMAND_MODIFIERS == 0 {
                if queued.borrow().len() < 64 {
                    queued
                        .borrow_mut()
                        .push_back(key == Some(BACK_TAB) || state & SHIFT != 0);
                }
                true
            } else {
                false
            }
        })?;
    let mut viewport = None;
    let audit_source = main_loop.timeout_add(AUDIT_MS, move || {
        let Some(window) = weak.upgrade().filter(|w| !closed_window(w)) else {
            return false;
        };
        let allocation = window.widget().allocation();
        let current = (
            allocation.width,
            allocation.height,
            window.widget().get_window().map(|w| w.get_scale_factor()),
            viewport_geometry(&window).unwrap_or_default(),
        );
        if viewport.as_ref() != Some(&current) {
            viewport = Some(current);
            pending_focus.set(true);
        }
        if let Some(backward) = navigation.borrow_mut().pop_front() {
            if let Ok(controls) = controls(&window) {
                if !controls.is_empty() {
                    let current = controls.iter().position(|w| {
                        w.widget_state().is_focus()
                            || window.get_focus().is_some_and(|f| {
                                f.widget_state()
                                    .is_ancestor(&w.widget_state())
                                    .unwrap_or(false)
                            })
                    });
                    let next = match current {
                        Some(i) if backward => (i + controls.len() - 1) % controls.len(),
                        Some(i) => (i + 1) % controls.len(),
                        None if backward => controls.len() - 1,
                        None => 0,
                    };
                    let target = controls[next].widget_state();
                    let _ = reveal_target(&window, &target);
                    let _ = target.grab_focus();
                    pending_focus.set(true);
                }
            }
        }
        let _ = visit(&OwnedWidget::new(window.clone()), &mut 0, None);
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
