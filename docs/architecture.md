# Architecture

`adbhub` is a single Rust binary (`axum` + `tokio`) with an embedded Preact
TypeScript web UI (`web/dist`). It does not run its own ADB server; instead it
speaks the ADB host protocol directly to the host's `adb-server` on
`127.0.0.1:5037` (configurable via `--adb-addr`).

## Components

```text
                +--------------------------------------------------+
                |                     adbhub                       |
  adb-server    |                                                  |
  127.0.0.1:5037|<-- host:track-devices-l / host:transport:<ser> --+
                |    |                  |                    |     |
                |    v                  v                    v     |
                |  ADB Proxy      Scrcpy Manager       App Catalog |
                |  (TCP ports)    (app_process +       (icon cache |
                |                  raw H.264/H.265      + badging) |
                |                  + control socket)               |
                |                       |                    |     |
                |                       +---------+----------+     |
                |                                 v                |
                |                      axum HTTP + WS API          |
                |                      + embedded Preact PWA       |
                |                      + declaroid runner          |
                +--------------------------------------------------+
                     ^                           ^
                     |                           |
           Remote `adb connect`        Browser / Android WebAPK
           clients on mesh             & `adbhub` CLI / TUI
```

## Subsystems

- **ADB client (`src/adb/`)**: async client for the ADB smart-socket protocol
  (`0x0000` hex-length-prefixed commands). Tracks live device changes via
  `host:track-devices-l`, resolves configured device names to active serials
  (preferring USB over TCP when both exist), runs `shell:` commands, and
  pushes binaries over `sync:`.
- **Direct ADB proxy (`src/proxy/`)**: implements the device-side ADB transport
  protocol (`CNXN`, `AUTH`, `OPEN`, `WRTE`, `OKAY`, `CLSE`) on configured TCP
  listeners and relays every stream through `host:transport:<serial>` on the
  local ADB server.
- **Scrcpy session manager (`src/scrcpy/`)**: pushes `scrcpy-server` to
  `/data/local/tmp/adbhub-scrcpy-server.jar`, launches it via `app_process`
  with raw video streaming and control enabled, forwards the `localabstract:`
  sockets over the ADB server, and bridges them to WebSocket frames for
  browser WebCodecs decoders. One session per device is shared by all its web
  viewers (`src/scrcpy/share.rs` fan-out, `src/web/stream.rs` lifecycle): late
  joiners get the cached codec config and a requested keyframe, a slow viewer
  drops video up to the next keyframe, audio goes to the audio owner only (see
  [Device audio](audio.md#shared-viewing-and-the-audio-owner)).
- **Vibration watcher (`src/vibration.rs`, `helper/vibwatch/`)**: a dex jar run with `app_process` that reports
  the device's vibrator on/off events; the hub forwards them to one web viewer (see [Device vibration](vibration.md)).
- **Task watcher (`src/taskwatch.rs`, same jar, class `TaskWatch`)**: reports task changes per display from the
  activity task manager; the hub tells remote-app viewers the moment their app leaves its virtual display
  (see [Remote apps](remote-apps.md#when-the-app-closes)).
- **Package events (`src/pkgwatch.rs`) and `src/appsync.rs`**: the helper app's broadcast receiver (socket
  `adbhub-pkgs`, exact events) is preferred; the polling watcher (same jar, class `PkgWatch`) is the fallback.
  They report packages that were installed, removed or updated; the hub refreshes those entries of the app catalog and tells the viewers
  (see [Remote apps](remote-apps.md#keeping-the-app-list-current)).
- **App catalog (`src/apps/`)**: discovers launchable packages (using `cmd
  package` / `scrcpy --list-apps` or an optional helper APK) and caches app
  metadata and PNG icons on disk. Generates device-badged icons on the fly for
  per-app PWA manifests.
- **Declaroid runner (`src/declaroid/`)**: invokes the `declaroid` binary with
  `--serial` / device targeting and streams stdout/stderr over SSE or
  WebSockets.
- **Web UI (`web/`)**: Preact + TypeScript + Vite SPA embedded into the binary
  with `rust-embed`. Uses WebCodecs (`VideoDecoder`) for hardware-accelerated
  video playback and Pointer Events for touch/mouse input.
