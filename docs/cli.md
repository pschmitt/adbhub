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
description; silently nothing when the hub does not answer within 300 ms).

Without Nix, load the script yourself:

```sh
source <(COMPLETE=bash adbhub)                      # ~/.bashrc
source <(COMPLETE=zsh adbhub)                       # ~/.zshrc, after compinit
COMPLETE=fish adbhub | source                       # config.fish
```

`adbhub completions <bash|zsh|fish|...>` prints a static script (no live device ids)
for shells and setups where the dynamic one does not fit.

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
