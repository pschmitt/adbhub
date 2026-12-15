# CLI and TUI

The `adbhub` binary serves as both the daemon and the client CLI/TUI.

## Environment variables

- `ADBHUB_URL`: base URL of the running daemon (default `http://127.0.0.1:8080`).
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
```

## TUI keybindings

- `j` / `k` or arrow keys: move selection
- `r`: refresh device list
- `d`: run `declaroid diff` on the selected device
- `a`: list remote apps on the selected device
- `q` or `Ctrl-c`: quit
