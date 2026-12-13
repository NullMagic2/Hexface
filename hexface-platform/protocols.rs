//! Admission shared by the managed Wayland login and the diagnostic binary.
//! An advertised protocol is necessary, but a seat and data device must also bind.
use hextk::wayland::{Client, Global};
use std::collections::BTreeMap;

pub const REQUIRED: &[(&str, u32)] = &[
    ("wl_compositor", 4),
    ("wl_shm", 1),
    ("zwlr_layer_shell_v1", 4),
    ("xdg_wm_base", 1),
    ("wl_seat", 5),
    ("wl_data_device_manager", 3),
];

pub fn versions(globals: &[Global]) -> BTreeMap<&str, u32> {
    let mut offered = BTreeMap::new();
    for g in globals {
        let level = offered.entry(g.interface.as_str()).or_insert(0);
        *level = (*level).max(g.version);
    }
    offered
}

pub fn missing(globals: &[Global]) -> Vec<String> {
    let offered = versions(globals);
    REQUIRED
        .iter()
        .filter_map(|&(name, min)| {
            let known = offered.get(name).copied().unwrap_or(0);
            (known < min).then(|| format!("{name} needs v{min}, offered v{known}"))
        })
        .collect()
}

pub fn blockers(client: &Client) -> Vec<String> {
    let mut problems = missing(&client.globals());
    if !client.popup_supported() {
        problems.push("No usable xdg popup seat".into());
    }
    if !client.data_supported() {
        problems.push("No usable native data device".into());
    }
    problems
}
