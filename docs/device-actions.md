# Device actions: menu, keys and shortcuts

The same device actions are reachable from the web UI, the TUI and the CLI.

| Action | Web menu / palette | TUI `a` menu | CLI |
| --- | --- | --- | --- |
| Screen on | Screen on (`wake`) | `w` | `adbhub screen DEVICE on` |
| Screen off | Screen off (`sleep`) | `x` | `adbhub screen DEVICE off` |
| Home, Back | Home, Back | `h`, `b` | `adbhub key DEVICE home back` |
| Select (TV) | Select | `o` | `select` |
| Power button | Power button | `p` | `power` |
| Volume up, down, mute | Volume up/down, Mute / unmute | `+`, `-`, `m` | `volume-up`, `volume-down`, `mute` |
| Unlock (needs a configured PIN) | Unlock | `u` | web and TUI only (needs the hub) |
| Screenshot | Screenshot | `P` | `adbhub screenshot` |
| Screen, Shell, Logcat | Open screen, Shell, Logcat | `e`, `s`, `l` | `scrcpy`, `shell`, `logcat` |
| Files, Apps | Files, Apps | (web) | `adbhub apps` |
| Device info | Device info | `i` | `adbhub devices` |
| Copy the device id | Copy device id | `y` (OSC 52) | (the id is the argument) |
| Reconnect | Reconnect / Connect | `c` | `adbhub connect` |
| Disconnect (online, network transport) | Disconnect | `d` | `adbhub disconnect DEVICE` |

**Disconnect** runs `adb disconnect` for the network serial the device is on, on the
adb server that holds it (the hub's or a cluster node's); the web UI and the TUI call
`POST /api/devices/{id}/disconnect`, so `adbhub disconnect` needs the hub (not a node
socket). It is not offered for a USB device or a tunnel. It asks nothing and reports
the result. A device with `connect` targets is connected again by the hub's background
reconnect (`connect_interval`), so disconnecting it only lasts until the next pass.

**Rooted devices** carry a "root" badge in the web UI (sidebar and dashboard), the TUI and
`adbhub devices` (`"rooted"` in `--json`: `null` until the hub asked the device). The hub
looks for an `su` binary, or adbd running as root, when a device connects. It never runs
`su` for this, so no root prompt appears; a root manager that hides `su` from adb goes
unnoticed. An offline device keeps its badge until the hub restarts.

**Connect commands.** A configured device command that connects the device (marked
`auto_on_offline_select`, or `role = "connect"` in `[devices.<id>.commands.<cmd>]`;
Nix: `role = "connect";`) is hidden in the web UI while the device is online, and
**Disconnect <name>** takes its place in the **⋯** menu ("Connect p11" becomes
"Disconnect p11": a label starting with "Connect" swaps the word, any other label
gets "Disconnect" prepended). When the device is online over USB there is nothing to
disconnect, so the command is simply hidden. Offline, it is the command as before.

Not offered: a separate **Lock** (Screen off locks a device whose lock screen locks
at once, as the power button does; there is no lock key event).

## Key names (`adbhub key`)

`adbhub key DEVICE KEY...` presses the keys in order with `input keyevent`, through
this host's adb server (so it works on a node too). The names, which complete with
descriptions (the device names complete from the hub):

`home` `back` `power` `wake` `sleep` `volume-up` `volume-down` `mute`
`notifications` `menu` `up` `down` `left` `right` `select` `enter` `play-pause`
`next` `previous`. Case and `_` or `-` do not matter; `KEYCODE_HOME`,
`vol-up` and similar aliases work. `adbhub screen DEVICE on|off` sends `wake` or
`sleep`; both are idempotent, unlike the power button.

**Mute** is `KEYCODE_VOLUME_MUTE` (164): it toggles the mute of the stream the
hardware volume keys would adjust (media while something plays, else the ringer),
which is what the volume keys of a remote or keyboard do. It is not the
microphone key (`KEYCODE_MUTE`, 91).

## Web

- **The stream never starts by itself.** Loading or reloading the page (the update
  reload too), opening a device URL and selecting a device in the sidebar show the
  Screen tab as a still picture (a `screencap` thumbnail, which does not wake the
  phone) with a **Start stream** button; `Enter` or `Space` starts it too. Starting a
  stream wakes the device and keeps it awake, so only an explicit action does it, once
  per device and page life: that button, *Open screen* (context menu, palette,
  dashboard card), opening an app from the Apps tab, or the palette's display-mode
  toggle. From then on the usual reconnect behaviour applies (a hidden tab drops the
  stream after two minutes and reconnects when shown). A reload goes back to the
  picture. The installed single-app page (a remote app PWA) still starts at once; it
  is what that page is for.
- **Start automatically, per device.** For devices where waking is no concern, the
  Screen tab can start the stream at once, as it did before. Set
  `devices.<id>.auto_stream = true` in the hub config (NixOS:
  `services.adbhub.devices.<id>.autoStream = true`, default off; shown as
  `"auto_stream"` in `/api/devices` and `adbhub devices --json`). Each browser can
  override it per device with the *Start the stream automatically* switch in Stream
  settings (Device group) or the *Always start for <device>* switch under the Start
  button; the choice is kept in `localStorage` (`adbhub.autoStream.<id>`) and beats the
  hub default in both directions. It never starts a stream on a hidden page: that waits
  until the tab is shown. The TUI has no still-picture gate (its Screen tab is opened
  on purpose), so the setting has no TUI counterpart.
- **Menu**: right-click (or long press on touch, or the `ContextMenu` key / `Shift+F10`
  on a focused item) on a device in the sidebar or a card of the dashboard; the **⋯**
  button appears on hover and focus (always on touch screens). The menu is at the
  pointer, stays in the viewport, closes on `Esc`, a click elsewhere and when a list
  scrolls, and moves with the arrow keys, `Home`, `End` and letters
  (`role="menu"`). It names *Screen on* or *Screen off* once it knows the screen state
  (both until then). An offline device keeps the rows, disabled, except copy and connect.
- **Command palette** (`Ctrl+K`): the selected device's actions are the same list.
- **Confirmations**: on a device with `confirm.connect` (a TV by default) the keys that
  turn the screen on (*Screen on*, *Power button*) ask first, and the hub refuses them
  (`409`) without `confirmed`; *Unlock* asks on `confirm.unlock` or `confirm.connect`.
  The API is `POST /api/devices/{id}/key` with `{"keys": ["home"], "confirmed": false}`.
- **Shortcuts in the screen view** (while the stream has focus; they use scrcpy's
  modifier, Alt, since `Ctrl+letter` goes to the device):

  | Shortcut | Does |
  | --- | --- |
  | `Alt+H` | Home |
  | `Alt+B` | Back |
  | `Alt+P` | Power |
  | `Alt+M` | Mute / unmute |
  | `Alt+↑` / `Alt+↓` | Device volume up / down |
  | `Shift+Alt+↑` / `Shift+Alt+↓` | This browser's playback volume (with [audio](audio.md) on) |
  | `Alt+Shift+S` | Screenshot (the page's, also with the stream focused) |
  | `Alt+Shift+O` | Stream settings dialog (picture, sound, device, lite mode) |
  | middle click | Home |
  | mouse "back" button | Back (the "forward" button does nothing) |

  The mouse buttons no longer navigate the browser's history over the stream.
  Right-click keeps opening the stream's own menu, which lists these shortcuts.

## TUI

`a` in the list opens the action menu of the selected device (`↑` `↓` or `j` `k` and
`enter`, or the hotkey of a row, `esc` closes it). It respects the confirmations like
every other action: *Screen on* and *Power button* on a `confirm.connect` device,
and *Unlock* on `confirm.unlock`, ask `y` or `n` first; Home, Back and the volume do
not. Unlock needs the hub's API, so it is not available on a node's socket.

In the **Screen** pane (also over the scrcpy video) these keys go to the device
instead of being typed: `Alt+H` home, `Alt+B` back, `Alt+P`
power, `Alt+M` mute, `Alt+↑` / `Alt+↓` volume, and `F1`, `F2` and `F4`...`F7` (home, back,
power, volume up, volume down, mute); `Ctrl+H`, `Ctrl+B` and `Ctrl+P` keep
working on the screencap picture (`Ctrl+M` is `Enter` in a terminal, so mute is
`Alt+M` or `F7`). `Alt+Shift+Q` still quits first.
