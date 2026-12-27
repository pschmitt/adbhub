<p align="center">
  <img src="assets/logo.svg" width="128" alt="adbhub logo">
</p>

<p align="center">
  <a href="https://build.brkn.lol/badge/adbhub"><img src="https://build.brkn.lol/badge/adbhub.svg" alt="circus"></a>
</p>

<h1 align="center">adbhub</h1>

<p align="center">
  ADB device hub: TCP proxy, WebCodecs scrcpy UI, PWA remote apps, declaroid
  integration, and CLI/TUI backed by a single host ADB server.
</p>

`adbhub` connects to the host's existing `adb` server (`127.0.0.1:5037`) and
exposes every attached phone, tablet or TV through one daemon. Other machines can
`adb connect` through its direct ADB protocol proxy, browsers can mirror
screens and launch individual remote apps as installable PWAs (WebAPKs on
Android), and `declaroid` plans and applies run from the same UI or CLI.

## Features

- **Direct ADB TCP proxy**: exposes matched devices on TCP ports or network
  interfaces (`CNXN`, `AUTH` with `adbkey.pub` authorization, `OPEN`/`WRTE`/
  `OKAY`/`CLSE` stream relay) without enabling adb-over-TCP on the device, with
  USB preference and Wi-Fi/tunnel reconnect targets. See [Proxy](docs/proxy.md).
- **WebCodecs scrcpy UI**: hardware-decoded H.264/H.265 mirroring over
  WebSockets with touch, keyboard, clipboard, and navigation controls, embedded
  in the binary. Browsers without WebCodecs `VideoDecoder` (Firefox for
  Android) play H.264 through Media Source Extensions instead (`?decoder=mse`
  forces that path). See [Architecture](docs/architecture.md).
- **OIDC sign-in**: optional native OpenID Connect login (code flow with PKCE,
  group check) for the web UI and API; the local CLI uses an API token the
  daemon writes to `/run/adbhub/api-token`. See [NixOS](docs/nix.md#sign-in-oidc).
- **PWA remote apps**: lists launchable apps and icons on each device, opens
  any app in its own scrcpy virtual display, and serves per-app
  `manifest.webmanifest` and badged icons so Android Chrome installs each
  remote app as a standalone WebAPK in the launcher. See
  [Remote apps](docs/remote-apps.md).
- **Notification forwarding**: a helper app on each device (installed and
  granted over adb, no root) streams its notifications to adbhub, which sends
  them to browsers by Web Push: an installed remote app gets its own app's
  notifications, the hub all apps' or a chosen few. See
  [Notifications](docs/notifications.md).
- **Declaroid integration**: runs `declaroid devices`, `diff`, and `apply`
  against managed devices and streams plan and apply output to the Web UI and
  CLI. See [Declaroid](docs/declaroid.md).
- **Settings tab**: quick toggles, sliders and selects for brightness, screen
  timeout, Wi-Fi, Bluetooth, dark mode, volume, animation scales and more, plus
  a raw editor for the `system`, `secure` and `global` settings tables, all as
  the ADB shell user. See [Settings](docs/settings.md).
- **CLI and TUI**: thin client over the HTTP/WebSocket API for listing devices,
  browsing apps, running declaroid, and monitoring the fleet in a `ratatui`
  terminal dashboard. On a cluster node, `adbhub connect`, `scrcpy` and `shell`
  put a hub device on the local adb server over the authenticated cluster channel.
  See [CLI and TUI](docs/cli.md).
- **Device actions**: a right-click (long-press, `⋯`) menu on every device in the
  sidebar and dashboard (screen on/off, home, back, power, volume, mute,
  unlock, screenshot, views), the same in the TUI (`a`) and as `adbhub key` /
  `adbhub screen`, plus scrcpy-style shortcuts in the screen view. See
  [Device actions](docs/device-actions.md).
- **Network scan**: finds ADB devices on the network (mDNS and an ADB handshake
  probe) from the hub or any node, in the Web UI (one Add device dialog that also
  connects and pairs by hand), the TUI and the CLI, and tells you about new ones. See [Network scan](docs/scan.md).
- **Join a phone**: scan a QR code and the helper app connects the phone to the hub by
  itself, from any network, without a VPN or tunnel. See [Joining a phone](docs/join.md).
- **NixOS module**: configures the daemon, `adb-server`, per-device proxy
  ports, reverse SSH tunnel accounts, and firewall rules declaratively. See
  [NixOS](docs/nix.md).

## Install

Add the flake input and enable the NixOS module (see [NixOS](docs/nix.md) for
all options):

```nix
{
  inputs.adbhub.url = "github:pschmitt/adbhub";

  services.adbhub = {
    enable = true;
    devices.phone = {
      match = "Pixel";
      proxy.port = 15555;
    };
  };
}
```

Or run directly with Nix:

```sh
nix run github:pschmitt/adbhub -- --help
```

## Quick start

```sh
adbhub serve --config adbhub.toml             # start daemon, proxies and web UI
adbhub devices                                # list devices via the daemon API
adbhub apps phone                             # list launchable apps on a device
adbhub declaroid diff phone                   # check declaroid drift
adbhub tui                                    # open the terminal dashboard
```

Open `http://127.0.0.1:8080` in a browser to mirror devices or install remote
apps as PWAs.

## Documentation

| Topic | |
|---|---|
| [Architecture](docs/architecture.md) | Daemon layout, ADB server protocol, WebCodecs scrcpy streaming |
| [Cluster](docs/cluster.md) | Several hosts, one hub: nodes dial in, shared devices, PSK handshake, routes |
| [Proxy](docs/proxy.md) | Direct ADB TCP proxy, key auth, reconnect targets, reverse SSH tunnels |
| [Remote apps](docs/remote-apps.md) | Virtual displays, per-app PWA manifests, Android WebAPK installation |
| [Notifications](docs/notifications.md) | Helper app, Web Push, per-app and per-device forwarding |
| [Declaroid](docs/declaroid.md) | Declarative app provisioning integration and streaming logs |
| [Settings](docs/settings.md) | Settings tab: quick settings, raw settings editor, HTTP endpoints |
| [Lite mode](docs/lite-mode.md) | Web UI on a slow or mobile connection: detection, thresholds, what it trims |
| [Joining a phone](docs/join.md) | One-time QR codes, pairing with or without Shizuku, security, protocol |
| [Network scan](docs/scan.md) | Finding devices on the network: mDNS, probe, nodes, periodic scans, API |
| [Screenshots](docs/screenshot.md) | Smart screenshots (screencap, scrcpy for secure windows) in the web UI, TUI and CLI |
| [Device audio](docs/audio.md) | Optional device audio in the web Screen view (Opus over WebCodecs), `adbhub scrcpy --audio` |
| [Logcat](docs/logcat.md) | Device log: filters, API, web view, TUI tab, `adbhub logcat` |
| [Vibration](docs/vibration.md) | Forward the device's vibrations to the browser; `adbhub vibrations` |
| [CLI and TUI](docs/cli.md) | Subcommands, environment variables, terminal dashboard keybindings |
| [NixOS](docs/nix.md) | Flake outputs, `services.adbhub` module options, nginx reverse proxy |

## License

GPL-3.0-only. See [LICENSE](LICENSE).
