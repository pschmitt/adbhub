# CLI and TUI

The `adbhub` binary serves as both the daemon and the client CLI/TUI.

## Environment variables

- `ADBHUB_URL`: base URL of the running daemon, or `unix:/path` of a node's local
  socket (default: `/run/adbhub/node.sock` when it exists, else `http://127.0.0.1:8080`).
- `ADBHUB_ADB`, `ADBHUB_SCRCPY`: the `adb` and `scrcpy` binaries (`--adb`, `--scrcpy`).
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

## TUI keybindings

- `j` / `k` or arrow keys: move selection
- `r`: refresh device list
- `d`: run `declaroid diff` on the selected device
- `a`: list remote apps on the selected device
- `q` or `Ctrl-c`: quit
