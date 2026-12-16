# Network scan

adbhub can look for ADB devices on the network: devices with wireless debugging on, or
`adb tcpip` on a port, that are not yet one of its devices. The same scan is in the web
UI (**Add device**), the TUI (`n`) and the CLI (`adbhub scan`).

## One view to add a device

The web UI has a single **Add device** dialog (the `+` in the header, the dashboard
button, the mobile chip and the command palette all open it; a notification opens it
with the scan section focused, `/?scan=1`). It holds the scan and, below it, the manual
**Connect or pair** form (host and port, pairing code, or QR code):

- The dialog is wide on desktop (up to 1100 px) with the results scrolling inside it,
  and the rows become cards on a phone. A row shows the address, the device name with
  its MAC, vendor and reverse-DNS name underneath, the source as a small badge and the
  state as a coloured pill.
- It shows the last results at once and scans on its own only when the host was never
  scanned; **Scan** rescans. Each result offers Connect or Pair, copy of the Nix
  snippet and dismiss. For a known device the name is its label with its phone, tablet
  or TV icon, and a click opens it; an `authorized` or `open` result has Connect as its
  primary button. The **(i)** next to the State header (and the pills' tooltips)
  explain the states. A wireless-debugging row of a host that also has a probed
  classic row is dimmed: it is the same device.
- **Hide connected devices** (on by default, remembered in the browser) leaves out the
  results whose device is already known and online in adbhub; the list says how many
  ("4 connected hidden"). A known device that is offline is still listed: it may be
  worth reconnecting. The "new" badge does not depend on this filter.
- **Pair** on a result fills the manual form below (pairing code tab, address and node
  prefilled) and focuses the code field: no second dialog.
- With scanning off (`scan.enable = false`) the scan section only says so; the manual
  form stays.

The TUI's `n` view is the same one view: the results plus `m`, which types a host:port
to connect to (Enter) or, after `tab`, a pairing code to pair with. `p` on a result
prefills that address and asks for the code. `o` shows or hides the connected devices
(hidden by default, the status line counts them) and `?` lists the states.

## What a scan does

1. **mDNS**: `avahi-browse` for `_adb-tls-connect._tcp`, `_adb-tls-pairing._tcp` and
   `_adb._tcp`. The pairing service is what a device shows in the "Pair device with
   pairing code" dialog.
2. **Probe**: a TCP connect (300 ms timeout) to every address of the host's own subnets
   on `scan.ports` (default 5555), then the ADB `CNXN` handshake. The answer tells the
   device's model and name from its banner, and whether it needs authorization
   (`AUTH`) or speaks ADB over TLS (`STLS`). When the device sends an `AUTH` token it
   is signed with the adb key of the user running adbhub (the files of
   `ADB_VENDOR_KEYS`, then `$ANDROID_USER_HOME/.android/adbkey`, then
   `~/.android/adbkey`; RSA PKCS#1 v1.5 over the token, as adb does). A device that
   trusts that key answers with its full banner (state `authorized`, with product and
   model); one that does not sends a new token and stays `needs authorization`. Only
   the signature is ever sent, never the public key, so a scan cannot make a stranger's
   device show an authorization prompt. The connection is closed right after.
   The results of mDNS are probed too, even outside the swept subnets (a TV on another
   VLAN is found by mDNS only): every `ip:port` of a plain `_adb._tcp` service and the
   classic port 5555 of every host mDNS found get the same handshake (bounded by the
   same concurrency and timeouts). The TLS and pairing ports are not probed, a plain
   handshake cannot verify them.
3. **Identify**: the scanning host's neighbour table (`/proc/net/arp`) gives each found
   address its **MAC**, when the device is on the same L2 segment (a routed device has
   none). Its **vendor** comes from an OUI database, never fetched at runtime: the Nix
   package points `ADBHUB_OUI_FILE` at nmap's `nmap-mac-prefixes` (lines of
   `XXXXXX Vendor`); without the variable (a development build) no vendors are shown.
   A locally administered MAC (bit `0x02` of the first octet: the private addresses of
   phones) shows `randomized MAC` instead of a vendor. The **reverse-DNS** name of the
   address (`getent hosts`, 1.5 s timeout, cached for an hour) is kept as `hostname`.
   The cluster channel carries all of it, so a node's results have them too (the
   fields are optional: an older node simply sends none).

A result is named, best first: the known device's label, the banner's model, product or
device, the mDNS name, the reverse-DNS name, `<vendor> device`, and only then
`unknown device`.

The subnets are those of the host's IPv4 interfaces plus `scan.subnets`. Interfaces of
VPNs (`nb-`, `wt`, `tailscale`), containers (`docker`, `br-`, `virbr`, `veth`,
`podman`) and loopback are skipped, and so is any subnet larger than a /22 (1022
addresses): name those explicitly with `--subnet` if you mean it. At most 128 probes
run at once for a manual scan, 32 for a background one, and one scan at a time per host.

Each result has an address, the device (model or name), its sources (`mDNS`, `probe`)
and a state:

| State | Meaning | Action |
| --- | --- | --- |
| authorized | the handshake was signed with this host's key and accepted | Connect (primary), no prompt |
| open, no auth (`open`) | adbd answered without asking for a key: it accepts anyone (insecure) | Connect (primary) |
| advertised | seen via mDNS only (`_adb._tcp`), not verified: unreachable from here or not probed | Connect |
| wireless debugging (`wireless_debugging`) | a TLS endpoint (`_adb-tls-connect._tcp`, or `STLS` on a probe): works only if this host was paired with the device before | Connect, else Pair |
| needs pairing (`needs_pairing`) | only the pairing service is advertised | Pair with the code |
| needs authorization (`needs_authorization`) | answers, but does not trust this host's key (or this host has none) | Connect: the device asks to accept the key |

A first-hand probe beats what mDNS implies: a row that was probed never falls back to
`advertised` because mDNS also listed it (only an open pairing dialog wins over a probe).
Results stored or reported by older versions say `connectable`; it reads back as
`wireless_debugging` for a TLS result, `open` when the port was probed and `advertised`
when only mDNS saw it.

A result is **known** when it is already one of the devices. Its address is compared with
everything adbhub knows about each device's addresses:

- the host of a configured connect target, including **hostnames**: they are resolved
  (DNS, 3 s timeout, cached for 5 minutes) and every address counts, so `phone.lan:5555`
  matches a result on the IP it resolves to;
- the addresses the **device reports itself** (`ip -o addr`, global IPv4/IPv6 addresses,
  no loopback, link-local or mobile-data interfaces). adbhub asks every online device,
  over USB, Wi-Fi or through its cluster node, when it connects, every 15 minutes and
  when a scan's results are matched (answers under 2 to 5 minutes old are reused), so a
  device without any connect target is recognised by its Wi-Fi address. The last answer
  is kept for a day for devices that went away;
- a transport serial equal to `ip:port`, or on that address;
- the serial in the result's mDNS name or banner.

The port does not matter (wireless debugging ports change). The model alone never
matches: two phones of the same model are different devices. Matching reads the caches
only, so it never waits for DNS or a device, and results already stored turn known as
soon as an address is learned, without a new scan. Known results show the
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
The service gets `avahi` and `iproute2` in its `PATH`; the package's wrapper adds `getent`
and sets `ADBHUB_OUI_FILE`.

## HTTP API

All routes need the usual sign-in or API token.

| Route | Purpose |
| --- | --- |
| `GET /api/scan` | cached results of every host (`enabled`, `hosts[]` with `results[]`, `new`) |
| `POST /api/scan` | scan; body `{"host", "subnets", "ports"}`, all optional; server-sent events `progress`, `result`, `error`, then `done` |
| `POST /api/scan/dismiss` | `{"host", "target", "undo"}` |
| `POST /api/scan/connect` | `{"host", "target"}`: `adb connect` on that host's adb server |

A result row has `ip`, `port`, `sources`, `state` (`authorized`, `open`, `advertised`,
`wireless_debugging`, `needs_pairing`, `needs_authorization`), `model`, `name`, `mac`, `vendor`, `mac_random`,
`hostname`, `status` (`new`, `known`, `dismissed`), `connected` (the known device is online),
`device_id` (the known device) and
for a known device `device_label` and `device_kind` (`phone`, `tablet`, `tv`). On a node's local
socket the same routes exist without bodies (`POST /api/scan?subnets=a,b&ports=1,2`,
`POST /api/scan/dismiss?target=ip:port&undo=1`), as the CLI uses them.

The events WebSocket sends `{"type": "scan", "new": N, "found": [...]}` when a
background scan finds new devices. Web Push uses the reserved subscription device
`@scan`.

## CLI

```sh
adbhub scan [--node NODE] [--subnet CIDR]... [--port N]... [--json]   # table with MAC and vendor columns
adbhub scan --cached [--node NODE] [--json]   # the last results, no scan
adbhub scan [--cached] --show-connected       # also list devices that are connected already
adbhub scan dismiss <ip:port> [--node NODE] [--undo]
adbhub scan connect <ip:port> [--node NODE]
```

`--node` and the targets complete live (nodes from the hub, targets from the cached
results). `--node` needs the hub; a node's own socket scans the node itself.

The table leaves out the results of devices that are already connected (known and
online) and says how many ("4 connected hidden (--show-connected)"); `--show-connected`
lists them. `--json` always carries every result, each with a `connected` field, so
scripts are not affected by the default.
