# Device vibration

The Screen view can make the browser vibrate when the device does. It is **off
by default in a browser tab and on by default in an installed app** (the
remote-app PWA), where the browser can vibrate at all. A choice you make is
remembered per device (on and off alike) and always wins over that default. It needs nothing on the device but the adb shell: adbhub does not
install anything for it and does not touch the stream.

## What is forwarded

The **timing**, plus for long vibrations **what plays**:

- A **short vibration** (an app's haptic tick, 10 to 20 ms on the device) that
  is over within 25 ms is sent as **one pulse** with its measured length. The
  page plays it with `navigator.vibrate(ms)`, at least 15 ms (see below). Nothing
  is started and cancelled, so the tick is not lost and not stretched into a buzz.
- A **long vibration** (still running after 25 ms) is held back until the
  watcher has read the vibrator service's state (usage, calling package,
  strongest amplitude). It is then sent as on and off, unless it is dropped:
  usage `HARDWARE_FEEDBACK` (the system's own feedback for hardware events,
  for example when a key wakes the device), SystemUI's long touch haptics
  (usage `TOUCH` from `com.android.systemui`: the volume panel ramps its slider
  haptics after a volume or mute key, a burst of effects that supersede each
  other and buzzed the browser for seconds) and waveforms whose strongest step
  is below 0.2 are not app content and not forwarded. When the state cannot be
  read, the vibration is forwarded.

Not forwarded: the strength and the shape of a pattern (it shows up as several
short on/off pairs), and the effect (HEAVY_CLICK and TICK are both a pulse of
their length). The delay is about 15 ms on the device plus the network, plus the
vibration's own length for a pulse (it is reported when it ends) and 25 ms plus the
state read (see "How it works") for a long one.

### Taps on a remote app

When the Screen view shows a remote app on its **own virtual display**
(`new_display`, "Own virtual display" and PWA remote apps), scrcpy creates the
display with `VIRTUAL_DISPLAY_FLAG_TOUCH_FEEDBACK_DISABLED` (Android 13+,
hard-coded in scrcpy-server's `NewDisplayCapture`), and
`ViewRootImpl#performHapticFeedback` returns early for such a display
(`Display.FLAG_TOUCH_FEEDBACK_DISABLED`), so apps (a PIN pad, keyboard keys)
make no vibrator call and there is nothing to forward. With the stock server
`dumpsys display` shows `FLAG_TOUCH_FEEDBACK_DISABLED` on the scrcpy display.

adbhub therefore ships a **patched scrcpy-server** (`nix/scrcpy-server.nix`,
`packages.<system>.scrcpy-server`, a trivial package around the committed
`helper/scrcpy-server` jar; the from-source build is
`packages.x86_64-linux.scrcpy-server-from-source`, refreshed with
`nix run .#update-helper`; the NixOS module uses it by default, see
`services.adbhub.scrcpyServerPackage`). It is scrcpy 5.0.1 built from source
with scrcpy's own `build_without_gradle.sh` and one new option,
`vd_touch_feedback=true|false`. Default `false` leaves the flag set exactly as
stock; `true` leaves it off, so apps vibrate normally and the forwarding works.

adbhub sends `vd_touch_feedback=true` (query `vd_touch_feedback` of the stream
WebSocket) only for a virtual display and only when the window has **Vibration**
on (so in practice the installed PWA on Android). Desktop browsers, the CLI
and the TUI never ask for it. The flag is fixed when the display is created, so
changing the Vibration switch on a virtual screen **restarts the stream** (it
is a "restarts" entry in Stream settings, staged with Apply). A viewer that
joins a running shared session with a different wish joins it as it is: it has
the haptics only if the viewer that started the session had Vibration on, until
one of them restarts the stream. With a stock server (`scrcpyServerPackage =
null`, another jar in `scrcpy_server_jar`) the option is ignored with a warning
in the server log, and taps on a virtual display stay silent.

## Requirements

- **Android 12 or newer** on the device. Older versions answer "vibration
  unavailable: Android 11 (API 31, Android 12, is needed)"; the rest of the
  view is unaffected. A device without a vibrator says so as well.
- **A browser with the Vibration API**: Chrome, Edge and other Chromium-based
  browsers on Android, and PWAs installed from them. Desktop browsers and
  Firefox cannot vibrate; the switch is then disabled with the tooltip "your
  browser cannot vibrate".
- **A tap on the page first.** Browsers only vibrate after a tap, click or key
  press on the page (sticky user activation). A page that was only loaded asks
  for one ("Vibration needs a tap on this page first"); use the stream once.
- Vibration is stopped when the page is hidden, the stream's connection drops
  or the switch goes off; one vibration never lasts longer than 5 s.

## Web UI

Switch **Vibration** on in the Screen view's **Stream settings** dialog (overflow
menu, "Settings...", `Alt+Shift+O`, group "Sound & haptics"; or "Device vibration"
in the command palette). [Lite mode](lite-mode.md) does not turn it off: it is a few
bytes. It is remembered per device in the browser
(`localStorage`, `adbhub.vibration.<device>`) and takes effect at once: unlike
Audio it does not restart the stream.

### Who gets the vibrations

Like [audio](audio.md#shared-viewing-and-the-audio-owner), vibrations go to
**one window** (no phone buzzing in three tabs):

- the **audio owner**, if it has Vibration switched on;
- otherwise the window that switched Vibration on **most recently**.

So "Take over audio" also moves the vibration to the taker, provided the taker
has Vibration on; it does not switch it on. A window that is not the target
hears nothing and stops vibrating when it loses the role. When the target
leaves, the rule picks the next one.

## How it works

When at least one viewer of a device has Vibration on, the hub pushes
`vibwatch.jar` (a dex jar built from `helper/vibwatch/`) to
`/data/local/tmp/adbhub-vibwatch.jar` (again only when its SHA-256 differs) and
runs it with `app_process`, like scrcpy-server. It registers a vibrator state
listener per vibrator (the shell user holds `ACCESS_VIBRATOR_STATE`) and prints
one line per change. For a vibration still running after 25 ms it also dumps the
`vibrator_manager` service in-process (the shell user may) and prints the
current vibration's usage, package and strongest amplitude; ticks never cost a dump. Closing the shell stream, which happens when the last
viewer with Vibration on leaves, stops it (it also exits at the end of its
stdin). The hub keeps one watcher per device, however many viewers. When the device
ends the stream on its own (adb reconnect, a Wi-Fi blip) the hub starts it again
after 3 s without telling the viewers.

The jar is committed as `helper/vibwatch.jar`, built reproducibly by
`nix/vibwatch.nix` (javac and d8 from the Android SDK build-tools) and embedded
in the binary. After a change in `helper/vibwatch/` run `nix run .#update-helper`;
the check `vibwatch-up-to-date` fails otherwise. The same jar also holds the
task watcher (`dev.adbhub.TaskWatch`, see [Remote apps](remote-apps.md#when-the-app-closes));
`helper/vibwatch/stubs/` has the compile-time stand-in of a hidden framework class
it extends, which is not part of the dex.

Watcher output, for the curious (run by hand with stdin held open):

```text
# ready 1                  one vibrator is watched
# unsupported REASON       nothing can be watched
EPOCH_MS MONO_MS ID 0|1    vibrator ID stopped (0) or started (1)
L MONO_MS                  the vibration begun at MONO_MS runs longer than 25 ms
I MONO_MS USAGE PKG PEAK MS  its usage, package, peak amplitude ("-" unknown) and the
                           read time in ms
```

## Protocol

On the stream WebSocket (`/api/ws/scrcpy/<id>`). Page to server:
`{"type":"vibration","on":true|false}` (sent after connecting when the switch is
on, and whenever it changes). Server to page:

- `{"type":"vibrate","pulse_ms":12}`: a short vibration that is over. The page
  plays `navigator.vibrate(max(15, pulse_ms))`. Chrome on Android enforces only
  1 ms (`VibrationManagerAndroid`) and plays a one-shot at the default strength;
  a few milliseconds of that are hardly felt, so 15 ms is the floor of one crisp
  tick.
- `{"type":"vibrate","on":true}` when a long vibration starts,
  `{"type":"vibrate","on":false,"ms":120}` when it stops (`ms`: how long it
  lasted). The page maps `on` to `navigator.vibrate(5000)` and `off` to
  `navigator.vibrate(0)`, never stopping sooner than 20 ms after the start. Sent
  at once, never batched, to the target window only.
- `{"type":"vibration_target","target":true|false}` to a window that asked for
  vibrations, whenever it becomes or stops being the target. A page stops
  vibrating on `false`.
- `{"type":"vibration_unavailable","reason":"vibration unavailable: ..."}`
  once per watcher to the windows that asked for vibrations.

## CLI and TUI

`adbhub vibrations <device> [--json] [--yes]` prints the device's vibrations
until interrupted (`RUST_LOG=adbhub=debug` logs every line the device sends and
every update, to stderr), for debugging the feature without a browser:

```text
12:34:56.789 on
12:34:56.909 off (120 ms)
12:34:57.100 pulse (11 ms)
```

With `--json`, one object per line: `{"ts":<epoch ms>,"on":true}` and
`{"ts":...,"on":false,"ms":120}`, a pulse is `{"ts":...,"pulse_ms":11}`. It reads the device directly through the
adb server (like `logcat`), so it works on a node as well. It exits with
"vibration unavailable: ..." on a device that cannot be watched.

A terminal cannot vibrate. The TUI's Screen pane shows **≋ vibrating** in the
pane's title while the device vibrates (Android 12+, once the pane is open);
that is its counterpart of the web switch.
