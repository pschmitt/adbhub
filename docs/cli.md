# CLI and TUI

The `adbhub` binary serves as both the daemon and the client CLI/TUI.

## Environment variables

- `ADBHUB_URL`: base URL of the running daemon, or `unix:/path` of a node's local
  socket (default: `/run/adbhub/node.sock` when it exists, else `http://127.0.0.1:8080`).
- `ADBHUB_ADB`, `ADBHUB_SCRCPY`: the `adb` and `scrcpy` binaries (`--adb`, `--scrcpy`).
- `ADBHUB_COLOR`, `ADBHUB_ICONS`: `auto` (default), `always` or `never` (`--color`,
  `--icons`). `auto` means on when the output is a terminal and `NO_COLOR` is not
  set; `never` gives plain text. `--json` output is never colored. Icons are Nerd
  Font glyphs, so set `--icons never` on a terminal without such a font.
- `ADBHUB_CONFIG`: path to `adbhub.toml` when running `adbhub serve`.
- `RUST_LOG`: tracing filter (default `adbhub=info`).

## Subcommands

```sh
adbhub serve [--config FILE] [--listen ADDR]  # run daemon, proxies, and web UI
adbhub devices [--json]                       # list tracked devices and proxy state
adbhub apps <device> [--refresh] [--all|--user|--system] [-f TEXT] [--json]  # apps with version and state (see below)
adbhub app <device> <package> launch|stop|uninstall|remove-user|disable|enable|clear|clear-cache|info [-y] [--no-wait]  # act on one app (a hub job: --no-wait prints its id)
adbhub jobs [device] [--json]  # running and recent (ten minutes) app actions of the hub
adbhub apk inspect FILE... [--json] [--icon FILE.png]  # read an APK or bundle locally
adbhub declaroid diff <device>                    # drift, incl. the apps enforce would remove
adbhub declaroid show <device> <package> [--json]  # config and lock facts of one package
adbhub declaroid apply <device> [--enforce] [--only KINDS] [--packages P,..] [-y]  # apply (all or parts)
adbhub tui                                    # interactive ratatui dashboard
adbhub connect <device>                       # put the device on this host's adb server, print its serial
adbhub disconnect <device>                    # drop the device's network (Wi-Fi/TCP) adb connection on the server that holds it
adbhub scrcpy <device> [--notify] [--audio] [-- ARGS]  # focus/run a reconnecting scrcpy window (audio off by default)
adbhub shell <device> [-- CMD...]             # adb shell, exit code passed through
adbhub scan [--node N] [--subnet CIDR] [--port N] [--cached] [--show-connected] [--json]  # find devices on the network
adbhub scan dismiss <ip:port> [--undo]        # hide a scan result
adbhub scan connect <ip:port>                 # adb connect a scan result
adbhub join [--device DEVICE] [--json]        # one-time QR code that joins a phone with the helper app (see join.md)
adbhub join list [--json]                     # the phones that joined
adbhub join remove <id>                       # revoke one: it can no longer connect
adbhub key <device> <key>...                  # press device keys: home, back, power, volume-up, mute, ...
adbhub screen <device> on|off                 # wake the screen or turn it off
adbhub volume <device> [N|N%|+N|-N|mute|unmute]  # show or change the media volume
adbhub screenshot [device] [-o FILE|-] [-s|--screencap] [--copy] [--open]  # smart screenshot
adbhub lastshot [device] [-o FILE|-] [--json]  # the hub's stored last screen-on screenshot (never touches the device)
adbhub pwa-icon [device] [-a|--app PKG] [--badge on|off] [--fit contain|cover] [--image FILE | --reset] [--json]  # icon of the installed app: badge, own picture (see remote-apps.md)
adbhub install <device> FILE... [--no-replace] [-d|--downgrade] [-g|--grant] [-n|--dry-run]  # install APKs and split bundles through the hub (see remote-apps.md)
adbhub logcat <device> [FILTERS]              # the device log, filtered and colored (see logcat.md)
adbhub notifications [device] [--all|--hidden] [--no-silent] [--no-system] [--keys] [--json]  # the notification manager's list (see notifications.md)
adbhub notification hide|unhide <device> <key> | --app PKG | --channel PKG:CHANNEL  # hide from adbhub's view (not dismiss, not mute)
adbhub notification rules <device> [--json]   # what is hidden: apps, channels, notifications
adbhub vibrations <device> [--json]           # print when the device vibrates (see vibration.md)
adbhub desktop-entries [--dir DIR]            # one scrcpy launcher per configured device
```

`volume` is described in [Device audio](audio.md#device-volume-and-mute). `key` and `screen` are described in [Device actions](device-actions.md), which also lists
the web menu and the shortcuts. `scan` is described in [Network scan](scan.md), `screenshot` and `lastshot` in [Screenshots](screenshot.md),
`logcat` in [Logcat](logcat.md), device audio (`scrcpy --audio`) in [Device audio](audio.md), `vibrations` in [Device vibration](vibration.md).

`connect`, `scrcpy`, `shell`, `key`, `screen`, `volume`, `screenshot`, `logcat` and `vibrations` are meant for [cluster nodes](cluster.md#the-cli-on-a-node).

## Naming a device

Every `DEVICE` argument (and the TUI filter) is matched in steps, the first that
finds something wins:

1. the exact id (`=p11` forces this step);
2. a case-insensitive substring of the id, label, serial (also the serial on this
   host's adb server), model, product or codename: `pixel`, `zen`, `grizzly`;
3. a fuzzy match, with non-alphanumerics ignored and the letters in order: `pxl11`
   finds `Pixel 11 Pro`, `mpd4` finds `MI_PAD_4`.

No match is an error that lists the devices. Several matches: online before offline,
then a device on this host's USB before tcp or relayed ones, then the first by id,
with a warning naming the others. `--strict` (`ADBHUB_STRICT_MATCH=1`) makes that an
error instead. Without a `DEVICE`, `ANDROID_SERIAL` is used, else the only online
device; with several online the command lists them and fails.

## Shell completion

The Nix package installs completions for bash, zsh and fish. They are dynamic: on
every `<TAB>` the shell asks `adbhub`, so subcommands, flags, `--color`/`--icons`
values and directory/file arguments complete, and so do device ids (read live from
the hub or the node's local socket, with the label, model and state as the
description; `--node` completes the cluster's nodes and the targets of `scan dismiss`
and `scan connect` the cached scan results; silently nothing when the hub does not answer within 300 ms).
`logcat --app` completes the packages and the labels of the device named on the
command line (see [Logcat](logcat.md#command-line)).

Without Nix, load the script yourself:

```sh
source <(COMPLETE=bash adbhub)                      # ~/.bashrc
source <(COMPLETE=zsh adbhub)                       # ~/.zshrc, after compinit
COMPLETE=fish adbhub | source                       # config.fish
```

`adbhub completions <bash|zsh|fish|...>` prints a static script (no live device ids)
for shells and setups where the dynamic one does not fit.

## TUI

The device list is on the left (rows grouped into `LOCAL` and one `VIA <node>`
section per node, a lock on `confirm` devices), tabs on the right: **Screen**,
**Shell**, **Logcat** and **Info**. It reads the hub, or the local socket on a node, refreshes
every five seconds and follows `--color` and `--icons`. Every device is reached
through this host's adb server, resolved like `adbhub connect` (local USB or tcp, or
the node's relay), so the hub and a node behave alike. A `confirm.connect` device
asks once per run in a dialog.

In the list:

- `up` / `down` (or `j` / `k`): move the selection
- `enter`: show the device's screen in the Screen tab and focus it
- `s`: open an embedded shell in the Shell tab and focus it; `S`: a full-screen
  `adb shell` (the TUI steps aside, as a fallback for odd terminals)
- `l`: the device log in the Logcat tab, focused (keys in [Logcat](logcat.md#tui))
- `a`: the [action menu](device-actions.md#tui): screen on/off, home, back,
  power, volume, mute, unlock, screenshot and the views
- `v`: an external scrcpy window (`adbhub scrcpy`); `c`: `adbhub connect`
- `n`: the [add-device](scan.md) view: scan results and manual entry (`★N` marks new
  devices found by background scans). There: `←` `→` pick the host, `enter` or `s`
  scans, `c` connects, `p` pairs the selected result (asks for the code), `m` types a
  host:port to connect to (`enter`) or, after `tab`, a pairing code to pair with,
  `d` dismisses, `u` restores, `a` shows dismissed results, `o` shows connected devices (hidden by default), `?` lists the states, `y`
  copies the `devices.<id>.connect` Nix snippet (OSC 52), `J` opens [joining a phone](join.md) (`n` new QR code,
  `tab` which device the phone is, `d` removes a joined phone), `r` reloads, `esc` goes back
- `N`: the [notification](notifications.md#the-notification-manager) view of the device: `h` hide (or show again),
  `a` hide the app, `c` hide the channel, `d` dismiss (`u` undoes it for 5 seconds), `H` `S` `Y`
  toggle show hidden, hide silent and hide system, `m` lists the hidden apps, channels and notifications to show
  them again. Needs the hub (not a node's socket).
- `A`: the [apps view](#the-apps-view) of the device
- `P`: a [screenshot](screenshot.md) of the selected device, saved to
  `$XDG_PICTURES_DIR/adbhub/` (else `~/Pictures/adbhub/`); the notice shows the path
  and the method used
- `tab` / `i`: switch tab; `/`: filter (same matching as a `DEVICE` argument),
  `enter` accepts, `esc` clears; `r`: refresh; `q`, `esc` or `Ctrl-c`: quit

`?` opens a popup with all keys. `Alt-Shift-Q` quits from anywhere, also while the
Screen or Shell pane has the keyboard.

In a focused pane, `Ctrl-]` (or `F12`) goes back to the list; in the Screen and Shell
panes so does a double `Esc` (two within 350 ms). A single `Esc` is held for that
window, then sent on to the device or the shell as `Esc` (Back, or leaving insert mode
in vi), so it arrives a moment late. `F10` (any tab) and `P` (Info tab) take a
screenshot. `Alt+H` `Alt+B` `Alt+P` `Alt+M` and `Alt+↑` `Alt+↓` (or
`F1`, `F2`, `F4`-`F7`) press home, back, power, mute and the volume keys on the device
from the Screen pane ([Device actions](device-actions.md#tui)).

### The apps view

`adbhub apps <device>` lists the launchable apps with their version and flags
(`system`, `disabled`, `no launcher`); disabled apps are included because they are what
`enable` needs. `--all` adds every other package, `--user` and `--system` filter by kind,
`-f TEXT` by label or package. `adbhub app <device> <package> <action>` acts on one
app: `launch`, `stop` (force stop), `uninstall`, `remove-user` (uninstall for the current
user only, reversible), `disable`, `enable`, `clear` (data), `clear-cache`, `info` (opens
the app info page on the device). `uninstall`, `remove-user`, `disable` and `clear`
ask first (`-y` skips the question; without a terminal it is required). The package
argument completes from the device's apps (disabled ones too), the action from its
list. Both need the hub's HTTP API.

The TUI view (`A` in the list, or the action menu) shows the same list, sorted by label:

- `up` / `down` / `j` / `k` / `g` / `G` / `PgUp` / `PgDn`: move
- `enter` or `o`: start the app; `f`: force stop; `i`: open its app info on the device
- `u`: uninstall (asks; system apps point at `U` and `d`); `U`: remove for the user (asks);
  `d` / `e`: disable (asks) / enable; `c`: clear data (asks); `C`: clear cache
- `/`: filter by label or package (`enter` keeps it, `esc` clears it); `s`: sort by label,
  package or state; `t`: all, user or system apps; `a`: also list every package without a
  launcher entry
- `I` (or `+`): install from a path: type a path to an `.apk`, `.apks`, `.xapk`,
  `.apkm` or to a folder of them (a base and its splits), `~` is expanded, `tab` completes
  (directories and installable files; the candidates are listed), `enter` uploads. The review shows
  what the hub read (label, package, version, new install or update or downgrade,
  APKs and splits chosen, warnings and problems); `y` installs, `d` toggles allow downgrade,
  `g` grant all permissions, `R` replace an installed version, `n` or `esc` cancels. A refused
  downgrade offers `d` to retry from what the hub kept
- `r`: reload; `esc` or `q`: back

### Small screens

The layout follows the real terminal size, so a phone or a small tmux pane works:

- **90+ columns and 18+ rows**: the full look, in a rounded border.
- **80+ columns** (side by side): the border and padding go, the list narrows to 30
  columns and the pane keeps the rest; below 38 list columns a device is one line
  (name, state dot, transport) instead of two.
- **Under 80 columns, 30+ rows** (a phone in portrait): the list sits on top as a
  short strip (it scrolls to the selection), the pane below it with only a top rule.
- **Under 80 columns and 30 rows**: the list or the pane fills the screen, whichever
  has the focus (`enter` or `s` go to the pane, `Ctrl-]` back). The header becomes a
  breadcrumb, `adbhub › device › tab`.
- The key hints show what fits, the most useful first, always ending in `? help`; the
  tab bar shortens to the active tab; the Info tab puts labels above their values; the
  Logcat pane drops the process, then the milliseconds and the clock, then narrows the
  tag, and wraps long messages.
- Dialogs shrink to the screen. Under 24 columns or 8 rows only a "Terminal too
  small" note is shown.

- **Screen**: the device's live video. adbhub starts its own scrcpy session over
  the local adb server (a hub's, or the node's relay) and decodes the H.264
  stream in-process (OpenH264, with [console](https://github.com/pschmitt/console)'s
  viewer), drawn with kitty graphics, also inside tmux with `allow-passthrough`.
  The pane's session has its own id, so it neither takes over nor joins the
  [shared web UI stream](audio.md#shared-viewing-and-the-audio-owner) of the same
  device. The scrcpy-server jar and version are the ones of the `scrcpy` in use
  (`--scrcpy`, `ADBHUB_SCRCPY`, `SCRCPY_SERVER_PATH`), as for screenshots. The
  video is stopped when the tab is not on show. The pane has no audio (a terminal
  cannot play it, see [Device audio](audio.md)): use `adbhub scrcpy <device> --audio`.
  - Keys go to the device as typed (text, Enter, Backspace, arrows, Tab, function
    keys; `Esc` is Back, see the double `Esc` above). `Alt-H` Home, `Alt-B` Back, `Alt-S` app switcher, `Alt-P`
    power, `Alt-M` menu, `Alt-Up` / `Alt-Down` volume, `Alt-N` notifications
    (`Alt-Shift-N` closes them), `Alt-R` rotate. `Ctrl-T` toggles view-only.
    `Ctrl-]` and `F12` leave the pane, `F10` takes a screenshot.
  - The mouse: left button touches (drag swipes), right button is Back, middle is
    Home, the wheel scrolls. The device clipboard is copied to the terminal
    (OSC 52); a paste goes to the device.
  - A device that asks for `confirm.connect` is asked about first, as for the other
    tabs.
  - **Fallback:** when the video cannot start (a terminal without graphics, no
    scrcpy-server jar, an old device, adb refusing), the pane shows the reason on its
    first line and falls back to `adb exec-out screencap -p` at up to four frames a
    second, drawn with kitty, sixel or iTerm2 graphics when the terminal supports
    them (else half blocks). There the mouse taps (click), swipes (drag) and
    scrolls (wheel); typed text goes through `input text`, Enter, Backspace, arrows
    and Tab as key events, `Esc` is Back; `Ctrl-H` Home, `Ctrl-B` Back, `Ctrl-S` app
    switcher, `Ctrl-P` power, `F1` to `F4` the same, `F5` / `F6` volume. `enter` on
    the device tries the video again.
- **Shell**: `adb shell` in a PTY, drawn by a VT100 emulator, with all keys
  forwarded, resizing and `Shift-PgUp` / `Shift-PgDn` scrollback. One shell is kept
  per device while the TUI runs.
- **Logcat**: the live device log with search and filters, see [Logcat](logcat.md#tui).
- **Info**: the device's fields.

## Form factor

Every device has a `form_factor`: `phone`, `tablet` or `tv` (icons in the web UI, the
TUI and the CLI listing; a TV's dashboard card is 16:9 and its placeholder is a drawn
TV with a streaming puck). It is guessed from the model, product, device and id
(`adb devices -l` carries no build characteristics): words like `tv`, `streamer`,
`chromecast`, `shield` or `kirkwood` make a TV, `pad` or `tab` a tablet.

## Confirmations

A device can ask before something happens on its own
(`devices.<id>.confirm`, NixOS `confirm.connect` / `confirm.unlock`). The default is
off, except for a **TV** (form factor `tv`, configured or not): turning one on is far
more invasive than waking a phone, so both confirmations are on for it, and an
explicit `confirm.connect = false` / `unlock = false` turns them off again. A TV
that is asleep is also never captured (the dashboard shows "Screen off", a
screenshot answers `409`: the capture could wake it). The confirmations guard
adbhub's own actions (streams, scrcpy, keys, unlocks); a node still puts
every device, TVs and `confirm.connect` devices included, on its local adb server,
where plain `adb` is trusted like the hub's own:

- `connect`: the web UI shows "Connect to <label>?" (Connect / Cancel) before it
  starts a screen or remote-app stream, once per device and page session
  (`sessionStorage`; a new tab asks again). The stream endpoint
  (`/api/ws/scrcpy/<id>`) answers `409` unless the request carries `confirmed=1`,
  which the web UI adds after the user said yes. `adbhub scrcpy`, `screenshot`,
  `key`, `volume` and `screen` ask `Connect to <label>? [y/N]` on a terminal, else
  in a `zenity` or `kdialog` question, and refuse when there is neither; `--yes` answers for you
  (put it in a launcher only on purpose). A running `scrcpy` session asks once,
  not at every reconnect.
  Plain adb never asks: `adbhub connect`, `shell`, `logcat` and `vibrations` leave
  the screen alone, so an `adb install` or a script needs no `--yes`.
- `unlock`: the web UI never unlocks the device by itself (the "Auto-unlock"
  switch is ignored for it); when the screen is locked it says so and the
  "Unlock" button does the unlock. The manual Unlock action is unchanged.

`/api/devices` shows both, as resolved, as `"confirm": {"connect": bool, "unlock": bool}`.

On a TV (`form_factor: "tv"`) the keyboard is the remote: the arrows are the d-pad,
`Enter` the d-pad centre, `Esc` and `Backspace` Back, `Home` Home (the web UI shows
the hint under the stream; the TUI's Screen pane maps the same keys).
