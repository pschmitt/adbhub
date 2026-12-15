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
adbhub apps <device> [--refresh] [--json]     # list launchable apps on a device
adbhub declaroid diff <device>                # show declaroid drift for a device
adbhub declaroid apply <device> [--enforce]   # apply declaroid config to a device
adbhub tui                                    # interactive ratatui dashboard
adbhub connect <device>                       # put the device on this host's adb server, print its serial
adbhub scrcpy <device> [--notify] [-- ARGS]   # focus/run a reconnecting scrcpy window
adbhub shell <device> [-- CMD...]             # adb shell, exit code passed through
adbhub desktop-entries [--dir DIR]            # one scrcpy launcher per configured device
```

`connect`, `scrcpy` and `shell` are meant for [cluster nodes](cluster.md#the-cli-on-a-node).

## TUI

A device picker with two-line rows: the label, state dot and transport on the first
line, and model, serial, the local relay serial (on a node) and `via <node>` on the
second. Devices are grouped into `LOCAL` and one `VIA <node>` section per node, and
`confirm` devices show a lock. It reads the hub, or the local socket on a node, and
refreshes every five seconds. It follows `--color` and `--icons`.

- `up` / `down` (or `j` / `k`): move the selection
- `enter`: `scrcpy` the device, `s`: `shell`, `c`: `connect`. The TUI steps aside
  while the command runs and comes back afterwards; confirmations are asked in the
  terminal, as on the command line
- `/`: filter by id, label or model (fuzzy); `enter` accepts, `esc` clears
- `r`: refresh
- `q`, `esc` or `Ctrl-c`: quit

## Confirmations

A device can ask before something happens on its own
(`devices.<id>.confirm`, NixOS `confirm.connect` / `confirm.unlock`, default
off):

- `connect`: the web UI shows "Connect to <label>?" (Connect / Cancel) before it
  starts a screen or remote-app stream, once per device and page session
  (`sessionStorage`; a new tab asks again). The stream endpoint
  (`/api/ws/scrcpy/<id>`) answers `409` unless the request carries `confirmed=1`,
  which the web UI adds after the user said yes. `adbhub connect`, `scrcpy` and
  `shell` ask `Connect to <label>? [y/N]` on a terminal, else in a `zenity` or
  `kdialog` question, and refuse when there is neither; `--yes` answers for you
  (put it in a launcher only on purpose). A running `scrcpy` session asks once,
  not at every reconnect.
- `unlock`: the web UI never unlocks the device by itself (the "Auto-unlock"
  switch is ignored for it); when the screen is locked it says so and the
  "Unlock" button does the unlock. The manual Unlock action is unchanged.

`/api/devices` shows both as `"confirm": {"connect": bool, "unlock": bool}`.
