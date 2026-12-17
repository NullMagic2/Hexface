//! Module: hexface_display::pointer
//! Purpose: One pointer model shared by the X11 and Wayland desktop components.
//! Created: 2026-12-17
//! Architecture: Cursor size is a logical value on both backends. X11 components convert it
//! to physical pixels with their output scale; Wayland compositors scale it themselves.
//! Wayland clients keep per-seat pointer positions in logical pixels and pace their event
//! loops with one interval, so hover and drag respond the same in every component.
use std::collections::BTreeMap;
use std::time::Duration;

/// Logical cursor size used when neither the appearance settings nor XCURSOR_SIZE set one.
pub const DEFAULT_CURSOR_SIZE: u32 = 22;
pub const MAX_LOGICAL_CURSOR_SIZE: u32 = 256;
/// Sleep between polls in every Wayland client event loop.
pub const POLL_INTERVAL: Duration = Duration::from_millis(10);
const FIXED_UNIT: f64 = 256.0;

fn valid_size(size: &u32) -> bool {
    (1..=MAX_LOGICAL_CURSOR_SIZE).contains(size)
}

fn valid_theme(theme: &str) -> bool {
    !theme.trim().is_empty() && theme.len() <= 256 && !theme.chars().any(char::is_control)
}

/// Logical cursor size: the configured value, then XCURSOR_SIZE, then the default.
pub fn cursor_size(configured: Option<u32>) -> u32 {
    configured
        .filter(valid_size)
        .or_else(|| {
            std::env::var("XCURSOR_SIZE")
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .filter(valid_size)
        })
        .unwrap_or(DEFAULT_CURSOR_SIZE)
}

/// Cursor theme: the configured name, then XCURSOR_THEME. None keeps the toolkit default.
pub fn cursor_theme(configured: Option<&str>) -> Option<String> {
    configured
        .map(str::to_owned)
        .or_else(|| std::env::var("XCURSOR_THEME").ok())
        .filter(|theme| valid_theme(theme))
}

/// Environment for child processes, so every toolkit loads the same cursor.
pub fn cursor_environment(size: u32, theme: Option<&str>) -> Vec<(&'static str, String)> {
    let mut values = vec![("XCURSOR_SIZE", cursor_size(Some(size)).to_string())];
    if let Some(theme) = cursor_theme(theme) {
        values.push(("XCURSOR_THEME", theme));
    }
    values
}

/// Logical position from a Wayland 24.8 fixed-point pair.
pub fn logical_position(fixed: [i32; 2]) -> [f64; 2] {
    fixed.map(|v| f64::from(v) / FIXED_UNIT)
}

/// Last logical pointer position for each seat, with the surface it is over.
#[derive(Clone, Debug, Default)]
pub struct SeatPointers {
    seats: BTreeMap<u32, (u32, [f64; 2])>,
}

impl SeatPointers {
    /// Record an enter or motion event and return its logical position.
    pub fn update(&mut self, seat: u32, surface: u32, fixed: [i32; 2]) -> [f64; 2] {
        let position = logical_position(fixed);
        self.seats.insert(seat, (surface, position));
        position
    }

    pub fn remove(&mut self, seat: u32) {
        self.seats.remove(&seat);
    }

    pub fn remove_surface(&mut self, surface: u32) {
        self.seats.retain(|_, (s, _)| *s != surface);
    }

    pub fn position(&self, seat: u32) -> Option<[f64; 2]> {
        self.seats.get(&seat).map(|(_, p)| *p)
    }

    /// Position of the seat only while it is over the given surface.
    pub fn on(&self, seat: u32, surface: u32) -> Option<[f64; 2]> {
        self.seats
            .get(&seat)
            .filter(|(s, _)| *s == surface)
            .map(|(_, p)| *p)
    }

    pub fn surface(&self, seat: u32) -> Option<u32> {
        self.seats.get(&seat).map(|(s, _)| *s)
    }

    /// Each tracked seat with its surface and logical position.
    pub fn iter(&self) -> impl Iterator<Item = (u32, u32, [f64; 2])> + '_ {
        self.seats.iter().map(|(seat, (s, p))| (*seat, *s, *p))
    }

    pub fn clear(&mut self) {
        self.seats.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_size_wins_and_invalid_falls_back() {
        assert_eq!(cursor_size(Some(32)), 32);
        let fallback = cursor_size(None);
        assert!(valid_size(&fallback));
        assert_eq!(cursor_size(Some(0)), fallback);
        assert_eq!(cursor_size(Some(MAX_LOGICAL_CURSOR_SIZE + 1)), fallback);
    }

    #[test]
    fn positions_are_logical_and_per_seat() {
        let mut pointers = SeatPointers::default();
        assert_eq!(pointers.update(1, 7, [256 * 10 + 128, -256]), [10.5, -1.0]);
        assert_eq!(pointers.on(1, 7), Some([10.5, -1.0]));
        assert_eq!(pointers.on(1, 8), None);
        pointers.update(2, 8, [0, 0]);
        pointers.remove_surface(7);
        assert_eq!(pointers.position(1), None);
        assert_eq!(pointers.surface(2), Some(8));
        pointers.remove(2);
        assert_eq!(pointers.position(2), None);
    }

    #[test]
    fn environment_carries_one_size() {
        let env = cursor_environment(30, Some("Adwaita"));
        assert_eq!(env[0], ("XCURSOR_SIZE", "30".into()));
        assert_eq!(env[1], ("XCURSOR_THEME", "Adwaita".into()));
    }
}
