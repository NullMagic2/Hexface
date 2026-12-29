# hexface-notifications

Hexface keeps the notifications of applications in the list that the bell of the panel opens. A new one also appears beside the bell for six seconds, with its buttons, and stays while the pointer is over it. It takes neither the keyboard nor any click outside of it. It does not appear while a menu of the panel is open or a program covers the panel. The X11 and the Wayland session run the same service. It works standalone or inside the [session host](../apps/xfce_session/notifications.rs).

A level, such as the brightness, is a transient notification with a `value` hint. It has no place in a list, so it appears for a moment as a bar at the top right.

## Try it in isolation

Build against the installed HexTk development package, SQLite 3.38 or later and OpenSSL libcrypto. On Debian-based systems the additional development packages are `libsqlite3-dev` and `libssl-dev`. The X11 tests use a disposable X server, temporary user directories and private session buses. The platform checks also use xmessage and the AT-SPI registry. It requires Xvfb, xauth, xwininfo, xwd, xdotool, D-Bus, Xfconf and Python with PyGObject and Pillow.

```sh
python3 tools/build_hexface.py
target/debug/hexface-notifications --version
/usr/bin/python3 hexface-notifications/test_service.py target/debug/hexface-notifications
/usr/bin/python3 hexface-notifications/test_history.py target/debug/hexface-notifications
/usr/bin/python3 hexface-notifications/test_settings.py target/debug/hexface-notifications
/usr/bin/python3 hexface-notifications/test_indicator.py target/debug/hexface-notifications
/usr/bin/python3 hexface-notifications/test_platform.py target/debug/hexface-notifications
```

Run `target/debug/hexface-notifications` or `target/debug/hextk-desktop-session --notifications` in a selected session. Use `--display DISPLAY` to select X11 explicitly. Starting the provider can replace a daemon that allows replacement. Embedded and session-activated instances leave existing providers in place.

## Keyboard and display support

Notifications and levels never take the keyboard focus. In the open list, Tab moves between the notifications and their buttons, Enter or Space presses one, Delete dismisses the notification and Escape closes the list. AT-SPI clients can read, answer and dismiss notifications through the accessibility bus. Notifications without a sound are not announced.

Native Wayland requires the installed HexTk SDK `0.5.0-1+hexface7` or later and a compositor with layer-shell. A missing protocol stops startup before the service claims either bus name. On X11 a level appears on the monitor with the pointer, on Wayland on the first output.

Run the Wayland checks in a private Sway session. The runner asks for grim and swaymsg. Repeat with `--xwayland` for the XWayland compatibility check.

```sh
/usr/bin/python3 tools/run_wayland_fixture.py --sway "$(command -v sway)" --grim "$(command -v grim)" -- /usr/bin/python3 hexface-notifications/test_platform.py target/debug/hexface-notifications --wayland
```

## Control notifications

The service reads the `xfce4-notifyd` Xfconf channel.

- **Do Not Disturb** silences everything. Notifications still go to the list. Levels appear unless `/gauge-ignores-dnd` is off.
- A silenced application (`/applications/muted_applications`) is listed without a sound, and its levels do not appear. An entry also matches a sender whose words begin words of the entry.
- An ignored application (`/applications/excluded-from-log`) is not listed at all.
- Critical notifications pass both rules, unless the application is in `/applications/denied-critical-notifications`.

File and freedesktop event sounds use the optional `pw-play` executable. `/mute-sounds` turns them off. Playback failures do not affect the list.

## Answer from the list

A notification shows the buttons of its sender below the text. A button sends `ActionInvoked` with the original ID and removes the notification. A click anywhere else on it runs the `default` action, or marks the notification as read if there is none. A closed group shows only the buttons of its newest notification.

A notification stays live until something ends it. The `expire_timeout` of the sender does not. `NotificationClosed` tells the sender why it ended:

| Reason | Cause |
| --- | --- |
| 1 | More than 256 are live or the limit of the list removed it, or the time of a level is over |
| 2 | The user dismissed or cleared it, or used one of its actions |
| 3 | A program called `CloseNotification`. The entry stays in the list as read |
| 4 | A rule ignored it, or it could not be saved |

When the sender leaves the bus, and after a new login, the text stays and the buttons go away. Another program can still replace the notification by its ID. A replacement keeps the place of the entry in the database and is unread again.

The popup uses the interface `org.hexface.Notifications` on `/org/xfce/Notifyd`. `LiveRows` returns the entries whose senders are still there. `Invoke` takes an entry and one of its actions and refuses anything else.

## Keep the list

The service uses `$XDG_CACHE_HOME/xfce4/notifyd/log.sqlite` with the usual `~/.cache` fallback. It imports legacy logs and preserves an archive. Use `/log-max-size` and `/log-max-size-enabled` to limit the list. The [log interface](private.xml) supports paging, unread checks, changes and deletion on `/org/xfce/Notifyd`. Request smaller pages if a reply exceeds 3 MiB. After a burst `Notify` waits up to half a second for the database and then answers `LimitsExceeded`.

These keys of xfce4-notifyd have no effect: `/notification-log`, `/log-level`, `/log-level-apps`, `/notification-display-fields` and all keys for the place, the look and the time of bubbles.

## Add the panel indicator

In Panel Items, add **Notifications**. Click the bell for recent notifications or middle-click it to toggle Do Not Disturb. Multiple indicators follow the same Xfconf preferences. **Configure** in Panel Items works even when the bell is hidden.

In **Indicator preferences**, choose the history icon size, a limit of 0 for unlimited paging or 1–100 entries, and whether to show only unread or current-day entries. The default policy marks all entries read on opening. Choose **Mark displayed entries read** to limit this to the visible page, or leave read status unchanged. Clearing asks for confirmation unless you turn it off. The list scrolls with the wheel, the touchpad and the keyboard.

Choose **Notification settings** to open the native editor. The panel uses the standalone settings command when available and can also launch the editor through the desktop host.

## Edit preferences and browse history

Run `target/debug/hexface-notifications-settings` or `target/debug/hextk-desktop-session --notification-settings`. On X11, pass `--socket-id ID` to embed the window in a settings manager. If the socket is unavailable, a standalone window opens.

**Behavior** lets you apply changes and send a sample to the list. The sample follows the sender rules. **Reload** discards edits on the current page. **Reset page** restores its defaults. You can change preferences even while the notification service is offline.

Under **Applications**, choose for each sender whether it is silent, whether urgent notifications pass, and whether it is in the list. Removing an application resets those rules while preserving its entries. **List** controls the limit and date formatting. Reducing the limit can delete older entries.

**History** loads older entries as you scroll. Select entries to mark them read or delete them. Clearing all history requires confirmation and lets you keep cached icons. The viewer reconnects when the notification service returns.

## Activate in a dedicated Hexface session

Run `target/debug/hexface-notifications --install-activation NEW_DIRECTORY` once to generate an isolated profile. The command refuses an existing destination. It records the absolute executable path, so keep the executable in place. Add `--systemd` to generate a user unit and route activation through a user manager that supports it.

Before launching the dedicated session bus, set `XDG_CONFIG_HOME` to the profile’s absolute `config` directory and `XDG_DATA_HOME` to its `data` directory. Supply `DISPLAY`, X authorization and `XDG_CURRENT_DESKTOP=Hexface:XFCE` to the session and its activation environment. Use these roots only for Hexface. They include the legacy autostart mask and both D-Bus service descriptors.

The provider owns `org.freedesktop.Notifications` and `org.xfce.Notifyd` together. The latter exposes `Quit` at `/org/xfce/Notifyd` and on the legacy public object. In an embedded session, Quit leaves the desktop running. Standalone shutdown also accepts SIGQUIT.

The [milestones](../milestones/hexface-notifications-milestones.html) track delivery policy, history, settings, the panel indicator and platform support. The [overview](../reports/xfce-rust-behavior-matrix.html#U04) scores notifications as one component.

## Reference source

The [source inventory](../reports/hexface-notifications-source-baseline.json) records the release checksum, all 273 regular files, D-Bus methods and signals, Xfconf keys and log locations. Hexface uses the installed HexTk development package. The upstream archive serves as reference material.

Run these commands from the Hexface repository root to restore the references and verify the report.

```sh
python3 tools/fetch_references.py
python3 tools/xfce_behavior_matrix.py --data milestones/hexface-notifications-milestones.json --output milestones/hexface-notifications-milestones.html --check
```

Edit the [milestone data](../milestones/hexface-notifications-milestones.json) and use `--render` to regenerate the HTML. Update the overview evidence when changing the report data. Tests and source discovery earn no implementation credit.
