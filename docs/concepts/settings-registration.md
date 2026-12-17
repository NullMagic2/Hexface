# Registering a Hexface settings page

Design proposal. The Rust calls and manifest format below illustrate a possible API.

Hexface already discovers native modules and XDG launchers in
[SettingsCatalog](../../apps/hexface/src/settings_catalog.rs). The
[X11 dashboard](../../apps/xfce_session/settings_dashboard.rs) dispatches native
roles to dialog functions. The [Wayland dashboard](../../apps/xfce_session/settings_wayland.rs)
starts another process with a role flag.

I suggest keeping the catalog and giving each entry a page definition. Both
dashboards would render that definition using the prebuilt system HexTk.
The host would own the sidebar, search, spacing, keyboard navigation, accessible
labels, theme and feedback. Components would own the values, validation and
persistence.

## Built-in page

At startup, the Settings host calls each built-in registration function once.
For example, the Session component could register its existing page ID like this.

```rust
// Host startup
session::register(&mut registry)?;

// In the Session component
pub fn register(registry: &mut PageRegistry) -> Result<()> {
    registry.register(
        Page::new("hexface-native-session-general", tr!("Session and Startup"))
            .category(Category::System)
            .icon("system-log-out")
            .keywords(&[tr!("login"), tr!("restore")])
            .build_with(|ctx| {
                let session = ctx.session_settings()?;
                Ok(Group::new(tr!("At logout"))
                    .switch(tr!("Save session on exit"),
                            session.boolean("/general/SaveOnExit")?))
            })
    )
}
```

Only metadata loads during discovery. When someone selects **System → Session
and Startup**, the host calls the builder, reads the setting and displays a
native switch. Changing it uses the session editor's existing read and apply
operations. A policy lock disables the control and explains why. If saving fails,
the host restores the last confirmed value and shows the error beside the row.

## Separately installed page

A package could install a file such as
`/usr/share/hexface/settings.d/org.example.Slate.json`. This example assumes
Slate provides a writable D-Bus property on the user's session bus.

```json
{
  "version": 1,
  "id": "org.example.Slate",
  "category": "Hardware",
  "title": {"en": "Display color", "pt_BR": "Cor da tela"},
  "icon": "video-display",
  "service": "org.example.Slate",
  "path": "/org/example/Slate",
  "interface": "org.example.Slate.Settings1",
  "controls": [
    {
      "type": "slider",
      "label": {"en": "Brightness", "pt_BR": "Brilho"},
      "property": "Brightness",
      "min": 0, "max": 100, "unit": "%"
    }
  ]
}
```

On install, the host notices the file and indexes its metadata. It checks the
schema version, unique ID, control types and ranges. It reserves built-in IDs
and ignores invalid entries with a diagnostic. When the page opens, the host
reads `Brightness` through D-Bus Properties.Get. Releasing the slider at 70
sends Properties.Set with a typed value of 70. Slate validates, applies and
persists the value. PropertiesChanged keeps the control in sync. Calls run off
the UI thread. An unavailable service leaves a disabled page with a retry button.

Uninstalling the package removes the manifest and the entry disappears on
rescan. Existing Settings desktop files continue to launch standalone. No
third-party executable code needs to load inside the Settings process.

## First implementation

Start with Session and Startup and Panel. Reuse their existing IDs, verify the
same controls on X11 and Wayland, and keep the standalone launch paths until
both pages support search, keyboard navigation, locked settings and failed
writes. Then publish the versioned manifest format for external packages.
