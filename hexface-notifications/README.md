# hexface-notifications

Hexface shows application alerts as native HexTk windows. You can dismiss a bubble, use its action buttons or let it expire. The standalone service and the [session host](../apps/xfce_session/notifications.rs) share the same X11 renderer and notification IDs within a running provider.

## Try it in isolation

Build against the installed HexTk development package, SQLite 3.38 or later and OpenSSL libcrypto. On Debian-based systems the additional development packages are `libsqlite3-dev` and `libssl-dev`. Each test starts a disposable X server, temporary user directories and private session buses. It requires Xvfb, xauth, xwininfo, xwd, xdotool, D-Bus, Xfconf and Python with PyGObject and Pillow.

```sh
python3 tools/build_hexface.py
target/debug/hexface-notifications --version
/usr/bin/python3 hexface-notifications/test_service.py target/debug/hexface-notifications
/usr/bin/python3 hexface-notifications/test_lifetime.py target/debug/hexface-notifications
/usr/bin/python3 hexface-notifications/test_history.py target/debug/hexface-notifications
/usr/bin/python3 hexface-notifications/test_settings.py target/debug/hexface-notifications
/usr/bin/python3 hexface-notifications/test_indicator.py target/debug/hexface-notifications
```

Run `target/debug/hexface-notifications` or `target/debug/hextk-desktop-session --notifications` in a selected session. Use `--display DISPLAY` to select X11 explicitly. Starting the provider can replace a daemon that allows replacement. Embedded and session-activated instances leave existing providers in place.

On X11, run `hexface-notifications --focus-latest` to request keyboard focus for the most recent bubble. Escape dismisses it. The Xfconf key `/compat/use-override-redirect-windows` on the `xfce4-notifyd` channel controls compatibility mode.

Native Wayland notifications require the HexTk layer-shell overlay and input-region APIs. Builds using `+hexface6` report that this feature is unavailable. The draft `+hexface7` SDK adds these APIs and still needs build and compositor verification.

## Control alerts

The daemon reads the `xfce4-notifyd` Xfconf channel. Do Not Disturb closes ordinary alerts and suppresses new ones. Critical alerts can bypass quiet mode unless the application has lost that permission. The gauge exception lets volume and brightness levels through, including zero. Muting an application still blocks its ordinary gauges.

Choose `full`, `icon-summary` or `icon-appname` for `/notification-display-fields`. An open bubble updates when you change this preference. The window title and accessible names follow the same selection. A bubble displays one summary line and up to six body lines, with shaping bounded to 100 and 300 characters respectively. Links support HTTP, HTTPS and mailto. Clicking the bubble dismisses it. Action buttons send their original IDs before dismissal.

The renderer reads hexadecimal background and text colors from the selected xfce-notify-4.0 theme and checks contrast. It keeps embedded color checks for file icons and treats untagged icons as sRGB. Normal opacity applies on composited displays. File and freedesktop event sounds use the optional `pw-play` executable. Playback failures leave the visual alert intact.

## Choose where and how long alerts appear

Set `/show-notifications-on` to `active-monitor`, `primary-monitor` or `all-monitors`. The active monitor follows the pointer at arrival. Copies share one timer and dismissal. Use `/notify-location` to choose top or bottom with left, center or right alignment, such as `bottom-center`. Stacks respect panel reservations. If all columns fill, extra alerts stay hidden until space opens or their timers expire.

The default lifetime is ten seconds. Set `/expire-timeout` in seconds or disable `/expire-timeout-enabled`. Applications can request their own timeout, including zero for persistence, unless you disable `/expire-timeout-allow-override`. Critical alerts persist. Hovering pauses dismissal and leaving restarts the full interval. `/do-fadeout` needs a compositor. `/do-slideout` works independently.

## Keep a history

Enable `/notification-log` and set `/log-level` to `always` to keep ordinary alerts. History can include the original text even when the bubble hides it. Transient notices and senders in `/applications/excluded-from-log` are excluded. Dismissing an alert marks its entry read. Expiration leaves it unread.

The service uses `$XDG_CACHE_HOME/xfce4/notifyd/log.sqlite` with the usual `~/.cache` fallback. It imports legacy logs and preserves an archive. Use `/log-max-size` and `/log-max-size-enabled` to control retention. The [log interface](private.xml) supports paging, unread checks, changes and deletion on `/org/xfce/Notifyd`. Request smaller pages if a reply exceeds 3 MiB. A full 32-job queue or unavailable database can skip history writes while alerts continue to appear.

## Add the panel indicator

In Panel Items, add **Notifications**. Click the bell for recent notifications or middle-click it to toggle Do Not Disturb. Multiple indicators follow the same Xfconf preferences. **Configure** in Panel Items works even when the bell is hidden.

In **Indicator preferences**, choose the history icon size, a limit of 0 for unlimited paging or 1–100 entries, and whether to show only unread or current-day entries. The default policy marks all entries read on opening. Choose **Mark displayed entries read** to limit this to the visible page, or leave read status unchanged. Clearing asks for confirmation unless you turn it off.

Choose **Notification settings** to open the native editor. The panel uses the standalone settings command when available and can also launch the editor through the desktop host.

## Edit preferences and browse history

Run `target/debug/hexface-notifications-settings` or `target/debug/hextk-desktop-session --notification-settings`. On X11, pass `--socket-id ID` to embed the window in a settings manager. If the socket is unavailable, a standalone window opens.

**Appearance** and **Behavior** let you apply changes and preview a real alert. The preview follows quiet mode and sender rules. **Reload** discards edits on the current page. **Reset page** restores its defaults. You can change preferences even while the notification service is offline.

Under **Applications**, set separate permissions for muting, critical alerts and logging. Removing an application resets those rules while preserving its history. **Logging** controls retention and date formatting. Reducing the limit can delete older entries.

**History** loads older entries as you scroll. Select entries to mark them read or delete them. Clearing all history requires confirmation and lets you keep cached icons. The viewer reconnects when the notification service returns.

## Activate in a dedicated Hexface session

Run `target/debug/hexface-notifications --install-activation NEW_DIRECTORY` once to generate an isolated profile. The command refuses an existing destination. It records the absolute executable path, so keep the executable in place. Add `--systemd` to generate a user unit and route activation through a user manager that supports it.

Before launching the dedicated session bus, set `XDG_CONFIG_HOME` to the profile’s absolute `config` directory and `XDG_DATA_HOME` to its `data` directory. Supply `DISPLAY`, X authorization and `XDG_CURRENT_DESKTOP=Hexface:XFCE` to the session and its activation environment. Use these roots only for Hexface. They include the legacy autostart mask and both D-Bus service descriptors.

The provider owns `org.freedesktop.Notifications` and `org.xfce.Notifyd` together. The latter exposes `Quit` at `/org/xfce/Notifyd` and on the legacy public object. In an embedded session, Quit leaves the desktop running. Standalone shutdown also accepts SIGQUIT.

The [milestones](../reports/hexface-notifications-milestones.html) track delivery policy, history, settings, the panel indicator and platform support. The [overview](../reports/xfce-rust-behavior-matrix.html#U04) scores notifications as one component.

## Reference source

The [source inventory](../reports/hexface-notifications-source-baseline.json) records the release checksum, all 273 regular files, D-Bus methods and signals, Xfconf keys and log locations. Hexface uses the installed HexTk development package. The upstream archive serves as reference material.

Run these commands from the Hexface repository root to restore the references and verify the report.

```sh
python3 tools/fetch_references.py
python3 tools/xfce_behavior_matrix.py --data reports/hexface-notifications-milestones.json --output reports/hexface-notifications-milestones.html --check
```

Edit the [milestone data](../reports/hexface-notifications-milestones.json) and use `--render` to regenerate the HTML. Update the overview evidence when changing the report data. Tests and source discovery earn no implementation credit.
