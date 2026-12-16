# Logcat

adbhub streams a device's log (`logcat`), parses it into entries and filters it
before it reaches you, so a chatty device does not flood a browser or a terminal.
The same engine (`src/logcat/`) serves the web UI, the TUI and the CLI.

## What it runs

`logcat -v threadtime,year,uid -b <buffers>` over the adb server, with `-T <n>` (the
last lines, default 300), `-T 'MM-DD hh:mm:ss.mmm'` (since) or `-d` / `-t <n>` (dump).
`threadtime` repeats the header on every line of a multi-line message; consecutive
lines with the same timestamp, pid, tid, level and tag are joined into one entry (a
stack trace stays in one piece). Lines without a header continue the entry before
them.

An entry has a time (device-local, to the millisecond), pid, tid, uid, level
(`V D I W E F A`), tag, message, the app it belongs to and a `crash` flag
(`FATAL EXCEPTION`, `AndroidRuntime` errors, `ANR in`, native `Fatal signal`).

The app comes from the pid: `ps -A -o PID,NAME` (refreshed every 30 s, and 3 s after
an unknown pid shows up, so restarted apps keep resolving); when the pid is unknown
the uid of an app (`pm list packages -U`, uids from 10000) is used. System uids are
shared by many packages and are not guessed.

## Filters

| What | Query parameter | CLI | Notes |
| --- | --- | --- | --- |
| Apps | `app=a,b` | `--app` (repeatable) | packages; the CLI also takes labels or parts of them |
| Minimum level | `level=W` | `--level W` | `V D I W E F`, or `warn` etc. |
| Exact levels | `levels=W,E` | | the web level chips |
| Tags | `tag=Activity*,Wifi` | `--tag` | globs with `*` and `?`, any case |
| Hide tags | `exclude_tag=chatty` | `--exclude-tag` | |
| Text | `q=timeout` | `--grep` | substring in the message or tag, any case; `/re/` is a regex, `/re/i` ignores case |
| Since / until | `since=10m`, `until=` | `--since`, `--until` | see below |
| Buffers | `buffer=main,system` | `--buffer` (repeatable) | `main system crash events radio kernel all`; default `main,system,crash` |
| Dump | `dump=1` | `--dump` | print the buffer and end |
| Line limit | `max=500` | `--max` | stop after this many lines |
| History | `tail=300` | `--tail` | lines a following stream starts with |
| Crashes only | `crashes=1` | `--crashes` | crash and ANR entries |

Times are on the **device's clock and zone** (read with `date` when the stream
starts): `10m`, `1h30m`, `2d` (that long ago), `now`, `today`, `yesterday`, `12:30`
(today, or yesterday when still ahead), `12-01 07:00`, `2026-12-16`,
`2026-12-16T09:00[:00[.000]]`. An ISO time with `Z` or `+hh:mm` is converted to the
device's zone; without one it is taken as device time.

## API

- `GET /api/devices/{id}/logcat` is a Server-Sent Events stream with the filters
  above as query parameters (and `confirmed=1` for `confirm.connect` devices, which
  otherwise get `409` like the screen stream).
  - `hello`: `{ "command", "device_time", "year" }`
  - `entries`: a JSON array of entries (batched, at most every 60 ms)
  - `dropped`: `{ "n" }`, the consumer was too slow: that many entries were dropped
    (the stream does not buffer without bound)
  - `error`: `{ "message" }`; `end`: a dump finished or `max` was reached
  - A bad filter (unknown level, broken regex, ...) answers `400` `{ "error" }`.
- `GET /api/devices/{id}/logcat/download` is the same filter as a plain-text file
  (a dump, `threadtime` style lines).
- `POST /api/devices/{id}/logcat/clear` runs `logcat -c` (`{ "buffer": "main,system" }`
  optional). Destructive for the device's log: the UI asks first.
- `GET /api/devices/{id}/logcat/foreground` is `{ "package": "..." }`, the app on
  screen.

Each stream is its own `logcat` process on the device; it ends when the client
disconnects.

## Web UI

The **Logcat** view of a device (menu entry with the log icon) has a virtualized list
(thousands of lines stay smooth), level colors (V gray, D blue, I green, W yellow,
E red, F/A magenta and bold) with level badges, a stable color per tag, dim times and
an app chip. Crash lines are highlighted.

The filter bar has a searchable multi-select app picker (icons and labels from the
apps list, plus a "foreground app" pick), level chips, a text search with match
highlighting and a regex switch, tag include/exclude, a time range (presets 5 min,
1 h, today and date-time fields) and the buffers. **Pause** keeps buffering and
shows what arrived meanwhile; scrolling up stops auto-scroll and a "jump to latest"
pill appears. Actions: clear view, clear device buffer (asks first), copy line,
copy selection, download, wrap lines, "crashes only". The footer shows the line
count and the rate. Filters are saved per device in the browser.

## TUI

`l` (in the list) opens the **Logcat** tab for the selected device and focuses it.
Lines are colored like the web view. Keys in the tab:

- `/` search (highlighted; `/re/` for a regex), `esc` clears
- `f` filter popup: level, app (fuzzy search over labels and packages), tag, since
- `p` pause / resume, `c` clear the view, `C` clear the device's buffers (asks)
- `PgUp` / `PgDn`, `Home`, `End` scroll (`End` follows again), `Ctrl-]` back to the list

The TUI has no foreground-app pick (use the CLI's `--foreground` or the web view);
everything else of the web view's filters is there. `/` search filters the lines
on screen, the filter popup restarts the stream with server-side filters.

## Command line

```sh
adbhub logcat DEVICE [--app PKG|LABEL]... [--foreground] [--level W]
    [--tag GLOB]... [--exclude-tag GLOB]... [--grep TEXT|/re/]
    [--since 10m|ISO] [--until ...] [--buffer B]... [--dump] [--max N]
    [--tail N] [--crashes] [--json] [--clear]
```

It reaches the device through this host's adb server like `adbhub shell`, so it
works on the hub and on cluster nodes. `--json` prints one entry per line;
otherwise lines are `12:34:56.789 W com.x/Tag: message`, colored per `--color`
(and a bug icon on crashes with `--icons`). `--clear` empties the buffers (those
of `--buffer`, else all) and exits. `--app` takes a package, a label or a part of
either (several matches select all of them); on the hub labels come from the apps
list, on a node from the installed packages.

Completion: `DEVICE`, `--level`, `--buffer` complete their values; `--app` lists the
packages and labels of the device named on the command line, live.
