# Network scan

adbhub can look for ADB devices on the network: devices with wireless debugging on, or
`adb tcpip` on a port, that are not yet one of its devices. The same scan is in the web
UI (**Scan network**), the TUI (`n`) and the CLI (`adbhub scan`).

## What a scan does

1. **mDNS**: `avahi-browse` for `_adb-tls-connect._tcp`, `_adb-tls-pairing._tcp` and
   `_adb._tcp`. The pairing service is what a device shows in the "Pair device with
   pairing code" dialog.
2. **Probe**: a TCP connect (300 ms timeout) to every address of the host's own subnets
   on `scan.ports` (default 5555), then the ADB `CNXN` handshake. The answer tells the
   device's model and name from its banner, and whether it needs authorization
   (`AUTH`) or speaks ADB over TLS (`STLS`).

The subnets are those of the host's IPv4 interfaces plus `scan.subnets`. Interfaces of
VPNs (`nb-`, `wt`, `tailscale`), containers (`docker`, `br-`, `virbr`, `veth`,
`podman`) and loopback are skipped, and so is any subnet larger than a /22 (1022
addresses): name those explicitly with `--subnet` if you mean it. At most 128 probes
run at once for a manual scan, 32 for a background one, and one scan at a time per host.

Each result has an address, the device (model or name), its sources (`mDNS`, `probe`)
and a state:

| State | Meaning | Action |
| --- | --- | --- |
| connectable | answers the handshake | Connect (`adb connect`) |
| needs pairing | only the pairing service is advertised | Pair with the code |
| needs authorization | answers, but wants the RSA key accepted | accept on the device, then Connect |

A result is **known** when it is already one of the devices: a configured connect
target (same address; the port may differ, since wireless debugging ports change), a
transport serial equal to it, or the serial in its mDNS name. Known results show the
device id. **Dismissing** a result hides it (and keeps it from counting as new);
restoring brings it back. Both are kept per host.

## Hosts

The hub scans its own networks. A cluster node scans its own networks too, on request
from the hub (`SCAN` on the control channel, see [Cluster](cluster.md)), so devices on a
node's LAN are found from the hub's UI or CLI: pick the node in the host picker or pass
`--node NAME`. Results are kept per host in `scan.json` in the cache directory.

## Periodic scans

`scan.interval` sets how often a host scans in the background; every wait is jittered
by 10 % and a tick is skipped while a scan runs. It takes `30m`, `1h`, `1d12h`; `off`
or `0` disables it.

- **The hub** scans every hour by default.
- **A cluster node** (`cluster.hub` set, or `web.enable = false`) does **not** scan in
  the background by default; it still scans on demand. Set `scan.interval` on it to
  opt in: it then reports its findings to the hub.

Only **new** devices are surfaced (not known, not dismissed, and not announced before):
a count badge on the web UI's scan entry and the dashboard button, a toast
("New ADB device on gk4: Pixel 4a (192.168.1.9)"), a marker on `n` in the TUI, and a
Web Push for browsers that turned on **Notify me about new devices** in the scan
dialog (it opens the dialog). A manual scan marks what it showed as seen, so it does not
notify afterwards.

## Configuration

```toml
[scan]
enable = true            # allow scanning from this host
subnets = ["192.168.7.0/24"]
ports = [5555]
interval = "1h"          # unset: 1h on the hub, off on a node; "off" disables
```

NixOS: `services.adbhub.scan.{enable,subnets,ports,interval}` (see [NixOS](nix.md)).
The service gets `avahi` and `iproute2` in its `PATH`.

## HTTP API

All routes need the usual sign-in or API token.

| Route | Purpose |
| --- | --- |
| `GET /api/scan` | cached results of every host (`enabled`, `hosts[]` with `results[]`, `new`) |
| `POST /api/scan` | scan; body `{"host", "subnets", "ports"}`, all optional; server-sent events `progress`, `result`, `error`, then `done` |
| `POST /api/scan/dismiss` | `{"host", "target", "undo"}` |
| `POST /api/scan/connect` | `{"host", "target"}`: `adb connect` on that host's adb server |

A result row has `ip`, `port`, `sources`, `state`, `model`, `name`, `status`
(`new`, `known`, `dismissed`) and `device_id` (the known device). On a node's local
socket the same routes exist without bodies (`POST /api/scan?subnets=a,b&ports=1,2`,
`POST /api/scan/dismiss?target=ip:port&undo=1`), as the CLI uses them.

The events WebSocket sends `{"type": "scan", "new": N, "found": [...]}` when a
background scan finds new devices. Web Push uses the reserved subscription device
`@scan`.

## CLI

```sh
adbhub scan [--node NODE] [--subnet CIDR]... [--port N]... [--json]
adbhub scan --cached [--node NODE] [--json]   # the last results, no scan
adbhub scan dismiss <ip:port> [--node NODE] [--undo]
adbhub scan connect <ip:port> [--node NODE]
```

`--node` and the targets complete live (nodes from the hub, targets from the cached
results). `--node` needs the hub; a node's own socket scans the node itself.
