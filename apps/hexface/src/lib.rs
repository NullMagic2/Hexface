//! Module: hexface
//! Purpose: Compose the desktop from the installed HexTk SDK and application-owned services.
//! Created: 2026-12-06
//! Architecture: hextk resolves only from the installed prebuilt Cargo package. The facade keeps
//! existing desktop source imports stable while separating desktop policy from toolkit internals.

extern crate self as hex_toolkit;

pub use hexface_core::local_time;
pub use hextk::*;
pub mod desktop_shell;
pub mod xpm;
pub mod desktop_notifications;
pub use hexface_wm::desktop_snap;
#[cfg(feature = "native-wayland")]
pub use hextk_wayland as wayland;

#[path = "../../../src/desktop_installation.rs"]
pub mod desktop_installation;
#[path = "../../../src/desktop_panel.rs"]
pub mod desktop_panel;
pub mod desktop_scale_bridge;
#[path = "../../../src/desktop_settings.rs"]
pub mod desktop_settings;
pub mod display_scaling;
pub use hexface_core::config as xfconf;

pub mod native_plugins;

pub mod scale_policy;
// The session uses the same standalone manager as the X11 command.
pub mod desktop_wm;

pub mod workspaces;

pub mod panel_plugins;

pub mod device_policy;
pub mod settings_editor;

pub mod panel_customization;

pub mod panel_tasks;

pub mod panel_profiles;

pub mod panel_navigation;

pub mod panel_applications;

pub mod panel_clock;

pub mod sunset_clock;

pub mod month_view;

pub mod panel_tray;

pub mod legacy_tray;

pub mod panel_menus;
pub mod session_actions;
#[path = "../../../hexface-session/mod.rs"]
pub mod session_manager;

pub mod display_end;
pub mod display_modes;
pub mod display_transaction;
pub mod settings_catalog;

pub mod display_policy;
pub mod display_profiles;
pub mod settings_publication;

mod native_wire;
mod file_watch;
mod shell_watch;

pub mod keyboard_policy;

pub mod gtk_propagation;

pub mod appearance_policy;

pub mod application_icons;
pub mod application_shortcuts;
pub mod keyboard_layout;
pub mod keyway_config;
mod platform_command;
pub mod pointer_policy;
pub mod shortcut_bindings;
pub mod switcher_card;
pub mod window_cycle;
pub mod window_switcher;
mod x11_switcher;
pub mod wm_actions;

pub mod default_applications;
pub mod keyboard_accessibility;

pub mod window_magnetism;

pub mod wm_preferences;

pub mod window_decoration;

pub mod window_geometry;
pub mod window_groups;
pub use hexface_wm::window_placement;

pub mod compositor;

pub mod density_resources;

pub use hexface_wm::wm_session;

pub mod wm_protocols;
pub mod window_pictures;
pub mod window_requests;

pub mod desktop_ui;
#[path = "../../xfce_session/settings_access.rs"]
pub mod settings_access;
pub(crate) mod settings_choosers;
pub(crate) mod settings_controls;

pub mod color_policy;

#[path = "../../../hexface-capture/mod.rs"]
pub mod capture;
#[path = "../../../hexface-portal/mod.rs"]
pub mod portal;
#[path = "../../../hexface-snappy/mod.rs"]
pub mod snappy;

#[path = "../../../hex-desktop/mod.rs"]
pub mod hex_desktop;

#[path = "../../xfce_session/mod.rs"]
pub mod session_host;

/// The system toolkit presents X11 windows through EGL's legacy native-display
/// API. Mesa must never interpret an Xlib Display pointer as a Wayland proxy.
/// Native Wayland clients paint into shared buffers independently.
pub fn configure_presentation() {
    let _ = hextk::theme::set_theme(appearance_policy::resolve_session_theme(None));
    if std::env::var_os("EGL_PLATFORM").is_some_and(|value| value != "x11")
        && matches!(
            hextk::gpu::gpu_preference(),
            hextk::gpu::GpuPreference::Auto | hextk::gpu::GpuPreference::OpenGl
        )
    {
        hextk::gpu::set_gpu_preference(hextk::gpu::GpuPreference::Cpu);
    }
}
