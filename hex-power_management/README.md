# hex-power_management

Hexface brings power policy and screen locking together in one Rust package. A shared view of the two settings channels lets the desktop compare the user’s preferences without rewriting them. The power daemon and visual screensaver run independently. An optional lock worker owns the display while a short-lived helper handles authentication.

The current library exposes the 42 power settings and 19 screensaver settings named in the upstream headers. `Profile::read` reads both Xfconf channels through `hexface-core` on an explicit bus. `Profile::sleep_lock` reports the two preferences separately. Neither preference confirms that the screen is locked.

## Power service

Build from the repository root with `python3 tools/build_hexface.py`. Cargo uses the prebuilt system HexTk library in `/usr/lib/x86_64-linux-gnu/hextk`. The demo leaves your existing power manager and locker running. No autostart entry is installed.

In a dedicated test session with its own power services, `target/debug/hex-power-manager --daemon` runs in the foreground. It claims both Xfce and freedesktop power names or exits. It can change the active power profile and request real power actions through the session manager. The screen locker remains separate.

* Query configuration through `org.xfce.Power.Manager` at `/org/xfce/PowerManager`. The same path offers `org.hexface.Power.Status.GetDevices` and `GetPolicy` for charge estimates, source, settings and profile status.
* Applications use `org.freedesktop.PowerManagement` for capabilities and actions. Inhibitors on its `Inhibit` child belong to the calling connection and expire on disconnect.
* The default warning and critical thresholds are 20% and 10%. Critical actions default to a prompt. An automatic request waits two seconds and rechecks the settings, system batteries, power source and permissions before dispatch. A peripheral cannot trigger system sleep.
* The manager watches both settings channels, UPower and the power profile service. Missing or invalid settings pause automatic power actions.

## Brightness and display power

The power service uses Linux backlight devices with direct write access or logind session authorization. Keyboard lights use UPower. The daemon restores a dimmed brightness only if the same device still has the value it wrote. A change of power source, activity, presentation mode or an inhibitor cancels the previous idle policy.

On X11 the service uses HexTk’s authenticated connection, XSync idle alarms, RandR outputs and checked key grabs. It saves the server’s screensaver and DPMS settings and restores them on normal exit. On Wayland it uses `ext_idle_notifier_v1` and `zwlr_output_power_manager_v1` when offered. The output protocol has two modes, so blank, standby and suspend all request off. A dedicated Hexface Sway login delegates display and keyboard brightness, power, sleep, hibernate and battery shortcuts to the selected power service. On a shared compositor, the existing bindings stay in control. The manager requests logind key leases only for shortcuts it registered and releases them on session or compositor loss.

Before changing the firmware brightness switch, the manager saves the boot, device and switch identities in the private runtime directory. On restart it restores the original value only if the same device still has the expected override. An unsuccessful restoration leaves a record for retry.

`org.hexface.Power.Status.GetControls` reports display support, brightness bounds, keyboard availability and the requested mode. Wayland output entries distinguish pending, confirmed, unknown and failed modes. Use `StepBrightness` on the same interface for panel or compositor shortcuts. It takes one of `up`, `down`, `keyboard-up`, `keyboard-down` or `keyboard-cycle` and returns the resulting hardware level.

```sh
gdbus call --session --dest org.xfce.PowerManager --object-path /org/xfce/PowerManager --method org.hexface.Power.Status.GetControls
```

Input handling requires an active session and honors the logind delegation settings. A successful logind inhibitor is required when logind is present. The daemon uses the system libsystemd library to receive the inhibitor file descriptor. Lid actions require a fresh close event and a known output layout. Undocking while closed reevaluates the action. The lock option requests the existing screen locker and checks activation. Sleep uses the stricter confirmation described below.

## Settings and panel

Open **Power Manager** or **Screensaver** in the settings dashboard. The standalone commands are `target/debug/hex-power-manager-settings` and `target/debug/hex-screensaver-settings`. Pass `--device-id /org/freedesktop/UPower/devices/battery_BAT0` to the power window to select a device by its UPower object path. The path varies by machine.

Power settings follow the running manager's hardware and permission checks. Each row has its own Apply and Reset controls. The AC and battery pages adjust related dim, display sleep and power-off timers together. Administrator locks block conflicting changes. System sleep uses a separate inactivity deadline and follows session authorization. A zero-minute deadline disables that timer.

Screensaver preferences use the saver channel directly. On X11 the preview runs the selected engine for three seconds in a private Xvfb display. It requires `xvfb-run`, `xauth` and `timeout`. On Wayland all three bundled themes render inside the preferences window. External engines have no embedded Wayland preview. The preference window does not activate the saver or lock the session.

The X11 panel shows a single power indicator per panel when the power service is available. Choose the system tray location in General to move it into an existing tray. The indicator stays on the panel when there is no tray. Scroll to step brightness, or open the menu to set a level, change presentation mode, see inhibitors and inspect devices. `org.hexface.Power.Status.SetBrightness` accepts an unsigned hardware level and returns the applied level.

### Native Wayland controls

Both settings commands use native Wayland windows in a Wayland session. An explicit `--display DISPLAY` selects X11. Select a number and type a value, or use its step buttons. Enter limits the value to its allowed range, Escape restores the saved number and **Apply** saves the change. Drag the dim level slider or use the arrow keys to adjust it. A second device link selects that device in the existing window. Use **Page Up** and **Page Down** to scroll.

Managed Wayland logins with the power services selected start a small indicator at the bottom right. This layer uses only the visible badge for pointer input and reserves no work area. The remaining Hexface panel plugins still need the full DP07 host. Swaybar continues to provide the workspace bar in dedicated logins.

Run `hextk-desktop-session --panel --panel-output DP-1` to start or move the indicator. Substitute the connector name for your display. Scroll the badge for brightness or click to open the menu. The power profile applies to the current AC or battery policy. Escape or an outside click closes the menu.

## Visual screensaver

Run `target/debug/hex-screensaver --daemon` only in a dedicated test session. It claims `org.xfce.ScreenSaver` without replacing an existing owner. A blank or animated screen offers **no access protection**. Without a deployed PAM policy the saver requests an independent lock provider. If none is available the request fails. Keep your current locker enabled.

Use `target/debug/hex-screensaver-command` with `--query`, `--time`, `--activate`, `--deactivate`, `--poke`, `--cycle`, `--lock` or `--exit`. The `--inhibit --application-name Player --reason Playback` command holds a cookie until it exits. Throttling pauses visual jobs separately. The daemon releases each client’s cookies on disconnect.

The saver reads the Xfce idle delay and fullscreen preference. Under Wayland it needs layer shell for display, idle notification for automatic activation and foreign toplevel state for fullscreen detection. The panel or settings client can call `org.hexface.Power.Status.SetPresentation` with a boolean. Both daemons follow the same Xfconf value and keep independent application inhibitors.

The `xfce4-screensaver` channel supports blank (mode 0), random rotation (1) and single theme (2). The bundled theme IDs for `/saver/themes/list` are `hexface-popsquares`, `hexface-floaters` and `hexface-slideshow`. X11 saver entries use installed engines and `XSCREENSAVER_WINDOW`. Native Wayland external entries must support output selection through `HEXFACE_SAVER_OUTPUT` and declare `X-Hexface-Wayland=true`. Legacy X11-only themes fall back to black on Wayland. Each output has an independent visual job. Failure, throttling and theme changes leave the underlying blank surface intact.

The Floaters and Slideshow pages save options independently in the same channel. Previews and playback use the saved values. Use absolute paths to local PNG or JPEG images and folders.

- `/screensavers/floaters/` stores `image`, `count` (1–32) and `speed` (1–10). Floaters uses colored hexagons if the image cannot be loaded.
- `/screensavers/slideshow/` stores `folder` (defaults to `~/Pictures`), `interval` in seconds (1–3600), `shuffle` and `fill`. With fill disabled, the whole image fits on screen. The loader checks up to 2,048 directory entries, skips invalid images and leaves a blank surface if none can be displayed.

## Native locking

**Development use only.** The build leaves system authentication and autostart untouched. The native worker requires a root-owned, non-group-writable and non-world-writable `/etc/pam.d/hexface-screensaver`. The [Debian and Ubuntu example](pam/hexface-screensaver) needs administrator review in a disposable session with an independent recovery path. The worker handles separate hidden and visible PAM questions for the signed-in account. Cancellation, timeouts and failed authentication or account checks keep the session locked. No real-account or hardware qualification has been performed.

The daemon honors `/lock/enabled` and the `/lock/saver-activation/` settings. Activity during the delay cancels activation. An explicit lock skips the delay. Read `org.hexface.ScreenSaver.Status.GetStatus` on the saver object for `LockState`. Only `confirmed` sets `Locked` for native coverage. A delegated request has its own state. A pending request may finish after the caller times out.

The X11 worker verifies both input grabs and covers one X root, including its RandR monitors. It rejects separate X screens. X11 clients share the server and a killed worker loses its grabs. Wayland requires `ext-session-lock-v1` and a configured surface per output. A failed locker can leave the compositor locked. Hexface never falls back to Xwayland for a Wayland session.

The lock screen shows the local date and time over a dimmed, blurred wallpaper. It uses a single configured desktop background or the selected Verano wallpaper, never a capture of open windows. It displays the account name and photo, falling back to an initial. Optional status summaries from `ShowMessage` are hidden by default. Enable `/lock/status-messages/enabled` to show the summary for up to 20 seconds. Message bodies stay hidden.

Type to wake the prompt and press Enter to submit each answer. Escape and a minute of inactivity clear the input. Tab moves between controls. F2 toggles the built-in keyboard, available by default unless disabled in settings. The down chevron hides it. Navigate keys with the arrows and press Enter to activate the focused key. Drag the empty header area beside the layout selector, or use Shift with the arrow keys to move it and Shift+Home to reset its position.

Press F4 or use the layout selector to choose between groups already present on a single active XKB keymap. The picker uses installed Keyway language codes when available. Arrows change the selection, Enter applies it locally and Escape closes the menu. The typing rows use Keyway’s key widths and the active XKB map, including extra ISO and ABNT keys. Tap Shift or AltGr, or both, to see and use the modified symbols for the next key. Caps stays on until toggled or the keyboard is hidden. Physical and on-screen keys share dead-key composition. Backspace cancels an unfinished accent first. Ctrl+Backspace clears the response. The Ctrl and Alt keys act locally. The locker never sends input to Keyway.

F6 requires a permitted display-manager greeter. F8 requires a permitted logout, expiry of the configured delay and a second confirmation. Only the logout commands `xfce4-session-logout --logout` and `hexface-session-logout --logout` map to a session request. The worker never runs custom shell commands.

## Sleep and recovery

The power manager checks the active source, session permission, logind owner and settings before requesting suspend, hibernate or hybrid sleep. Activity or a new inhibitor cancels an idle request. If either sleep-lock preference is enabled, the manager requires a successful Lock call and confirmed native coverage from the same provider. A visual saver, a delegated request or missing PAM configuration cannot satisfy that check. The session manager can independently require locking.

The session manager makes the system call. A session without an authorized session backend can still display status but cannot dispatch these operations. A managed Wayland login with the power services selected provides `org.hexface.Wayland.Sleep`. It accepts sleep requests from the current power manager, checks the active login, logind permission and inhibitors, and verifies any required native lock. It refuses interactive permission challenges. An ambiguous reply never triggers a retry.

The screensaver listens to the current logind session even while the manager is stopped. It publishes a locked hint after native confirmation and ignores logind unlock signals. For external sleep, the saver takes priority over the manager for one delay inhibitor. It releases the delay after confirmation, failure or a three-second deadline. The delay cannot veto an external request. Check the saver’s `SleepDelay`, `SleepLockFailed` and `SessionLockRequests` status fields to diagnose the handoff.

Read `SleepPending` and `ResumeCount` from `GetPolicy`. An authenticated logind sleep and wake pair triggers a device refresh, brightness restoration, idle rearming and renewed input leases. Resume never dismisses the locker.

## Managed deployment

Use an existing, trusted, per-user Hexface installation prefix in a disposable session. Both service binaries must be in the same build directory. These commands change the provider selection for the next managed login.

```sh
target/debug/hex-power-manager --stage "$PREFIX"
target/debug/hex-power-manager --rollback "$PREFIX"
target/debug/hex-power-manager --remove "$PREFIX"
```

Choose one operation at a time. Staging copies both images into a private generation under `.hexface-power`, verifies their SHA-256 digests with `/usr/bin/sha256sum` and publishes their selection together. An incomplete generation falls back to the previous selection. Rollback selects the prior pair. Removal returns control to the original session startup entries. Images remain on disk for rollback. No operation changes PAM, Xfconf profiles or system autostart files.

The X11 and Wayland launchers supervise each selected role independently, leave pre-existing service owners alone and retry exited children with a delay. The demo does not select providers. Use `--supervise "$PREFIX"` only for a separate test session with its own D-Bus services.

## Source references

Run these commands from the Hexface repository root.

```sh
python3 tools/fetch_references.py
python3 tools/build_hexface.py
cargo test --offline --locked -p hex-power_management
/usr/bin/python3 hex-power_management/test_services.py target/debug
/usr/bin/python3 hex-power_management/test_controls.py target/debug
/usr/bin/python3 hex-power_management/test_saver.py target/debug
/usr/bin/python3 -B hex-power_management/test_preferences.py target/debug
/usr/bin/python3 -B hex-power_management/test_sleep.py target/debug
/usr/bin/python3 -B hex-power_management/test_coordination.py target/debug
python3 tools/xfce_behavior_matrix.py --data milestones/hex-power_management-milestones.json --output milestones/hex-power_management-milestones.html --check
```

The integration checks use Python Gio, private buses, temporary settings and simulated power devices. The controls check runs as a normal user with Xvfb, xset, xdotool and a local Wayland protocol fixture. It sets `HEXFACE_POWER_SYSFS` to a temporary device tree, which disables logind brightness writes. Run the ignored `private_compositor` test only under `tools/run_wayland_fixture.py` with its two headless Sway outputs.

The PAM checks use temporary allow and deny policies with synthetic input. The saver integration suite requires an undeployed native PAM policy so it can exercise refusal and delegation. Run the ignored display tests only in fresh private fixtures. Supply paths to Sway and its libraries from the fixture installation.

```sh
python3 -B hex-power_management/test_lock.py --sway "$SWAY" --library-dir "$SWAY_LIB"
```

The saver checks use xwd to verify rendering and blank fallback. Add `--countdown` for real fullscreen and idle timing or `--rotate` for a one-minute theme change. For native Wayland run the command with `--wayland` inside `tools/run_wayland_fixture.py` with Sway and grim.

The restoration tool verifies the archives before extracting the original source trees under this package’s ignored `upstream/` directory. Cargo builds only Rust code. The reference projects retain their own copyright notices and GPL licenses in their respective source trees.

| Reference | What it supplies |
|---|---|
| [xfce4-power-manager 4.20.1](https://archive.xfce.org/src/xfce/xfce4-power-manager/4.20/) | Power daemon, device policy, settings and panel plugin |
| [xfce4-screensaver 4.20.2](https://archive.xfce.org/src/apps/xfce4-screensaver/4.20/) | Idle handling, themes, screen locking and authentication |

See the [milestones](../milestones/hex-power_management-milestones.html) and [source inventory](../reports/hex-power_management-source-baseline.json) for scope, checksums and per-file provenance.


The private compositor checks use virtual input, two headless displays and simulated hardware. The coordination check runs a second managed login with a recording logind service and temporary backlights. Run as an ordinary user so it can exercise denied firmware writes.

```sh
python3 -B tools/run_wayland_fixture.py --sway "$SWAY" --library-dir "$SWAY_LIB" --grim "$GRIM" -- /usr/bin/python3 -B hex-power_management/test_wayland_ui.py target/debug
python3 -B tools/run_wayland_fixture.py --sway "$SWAY" --library-dir "$SWAY_LIB" --grim "$GRIM" -- /usr/bin/python3 -B hex-power_management/test_coordination.py target/debug --wayland
```
