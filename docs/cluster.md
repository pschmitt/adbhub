# Cluster

Several hosts can each run adbhub with their own adb server and USB devices
(a laptop with a phone on USB, say). One of them, the **hub**, shows and drives
the devices of all of them. The other hosts are **nodes**.

**Nodes dial the hub.** Only the hub listens; a node needs no listener and no
open firewall port, which suits laptops that sleep and roam. The traffic is
meant for the NetBird/Tailscale mesh and is authenticated with a pre-shared
key (PSK).

## How it works

1. A node keeps one **control connection** to the hub (`CONTROL <name> <route>`),
   re-established with backoff (1 s up to 30 s) when it breaks. Both sides send
   a `PING` line every 15 s; a side that hears nothing for 45 s drops the link.
2. Every connected node appears on the hub as a loopback adb server on an
   ephemeral `127.0.0.1` port, so everything that speaks the adb server protocol
   (scrcpy, shell, file transfer, notifications, proxies, declaroid) works
   unchanged.
3. When the hub needs an adb connection to a node it sends `OPEN <id>` on the
   control connection. The node dials a **new** connection to the hub on the
   route in use, authenticates, sends `DATA <name> <id>` and relays it to its
   local adb server. The hub splices that connection to the one that asked. An
   `OPEN` that is not answered within 5 s fails.
4. The hub lists the devices of every connected node next to its own. A node
   that is not connected shows its devices as offline.

## Handshake

Every connection to the listener, control or data, starts with a mutual
challenge-response (protocol version 1, `src/cluster/handshake.rs`):

```text
hub  -> node   version (1 byte) || server_nonce (32 random bytes)
node -> hub    client_nonce (32 random bytes) || HMAC-SHA256(psk, "adbhub-cluster-v1" || server_nonce || client_nonce)
hub  -> node   HMAC-SHA256(psk, "adbhub-cluster-v1-server" || client_nonce || server_nonce)
```

The hub verifies the node first (constant-time) and sends nothing when that
fails; the node then verifies the hub, so both sides prove they know the PSK.
Fresh nonces on both sides make a recorded response useless; the two MACs use
different labels and orderings, so one cannot be reflected as the other. The
whole handshake has a 5 s timeout. After it, the node sends one request line
(`CONTROL ...` or `DATA ...`) and the socket is a plain byte pipe.

The PSK is never logged. The listener refuses to start when the file is missing
or shorter than 32 bytes (`head -c 48 /dev/urandom | base64 -w0 > psk`).

## Trust model

* The **PSK is membership**: whoever has it can join as a node (with a name in
  `cluster.nodes`) and use the cluster channel. It is one key for the whole
  cluster, and the node name in a request is the node's own claim, so the
  per-node device lists below limit honest nodes and mistakes, not a node whose
  key was stolen. Use a separate hub per trust domain if that matters.
* A node reaches hub devices **only through the cluster channel** (`PROXY`,
  below), never through the devices' TCP proxy ports. The hub refuses `PROXY`
  and leaves out of `DEVICES` the configured devices a node may not reach
  (`cluster.node_devices`, default: all configured devices), and logs every
  allowed `PROXY` connection at INFO (node and device; one per adb session, so
  `connect`, `scrcpy` and `shell` all show up) and every refusal as a warning.
  A node's own USB/Wi-Fi devices are on its own adb server and never restricted.
* The per-device proxy ports (`devices.<id>.proxy`) are **unauthenticated adb**
  for whoever can reach them. Many hosts treat their NetBird/Tailscale interfaces
  as trusted in the firewall, which exposes a `0.0.0.0` port to every host on
  the mesh. With the cluster channel in use, bind them to loopback
  (`proxy.listen = "127.0.0.1"`, or `proxyListen` / `proxy_listen` for all
  devices), or disable them (`proxy.enable = false`): `PROXY` does not use them.
  The default stays `0.0.0.0` for existing setups.
* On a node, the relay is a TCP listener on `127.0.0.1` with an ephemeral port
  (stable per device while the daemon runs). It must be TCP: `adb connect` only
  takes TCP, and scrcpy needs the device as a transport on the **local** adb
  server (for its forward/reverse tunnels), which a unix socket cannot provide.
  Any local user of the node can connect to it, like to the node's own adb
  server on `127.0.0.1:5037`. The local API socket itself is mode 0660.

## Hub protections

* Only source addresses inside `allowed_cidrs` are served; others are dropped
  before anything is read. The default, `100.64.0.0/10` and
  `fd7a:115c:a1e0::/48`, covers the ranges NetBird and Tailscale use. Add a LAN
  range there later without any code change.
* Only names in `cluster.nodes` may connect; the node name is sent after
  authentication. With `listen` set, `nodes` must not be empty.
* At most 32 connections may be unauthenticated at once, and a source IP with
  10 failed handshakes in a minute is dropped without being read. Failures are
  logged at most once a minute per source IP.

## Requests on the control connection and `PROXY`

Besides `OPEN`/`PING`, the control connection carries (every side ignores lines it
does not know, so a hub or node without them keeps working):

| Line | From | Meaning |
|------|------|---------|
| `DEVICES <id>` | node | ask for the device list |
| `DEVICES <id> <json>` | hub | answer: the `/api/devices` entries this node may see (configured devices it may reach, plus the devices on its own adb server) |
| `LOCALPROXY <port>` | node | a loopback port the node relays hub devices on; the hub ignores tcp devices `127.0.0.1:<port>` of that node's adb server, so a relayed connection never shows up as a device (re-sent after every reconnect) |

| `SCAN <id> <json opts>` | hub | run a network scan on the node (see [Network scan](scan.md)); `opts` is `{"subnets": [...], "ports": [...]}` |
| `SCAN <id> <json reply>` | node | answer: `{"found": [...], "problems": [...], "error": null}`. A node from before scans never answers, so the hub's request times out after 60 s |
| `SCANREPORT <json reply>` | node | the result of a scheduled scan the node ran by itself (only with `scan.interval` set on the node) |

A new connection can also start with `PROXY <node> <device>` (after the PSK
handshake). The hub hands the stream to the same adb transport code the proxy
ports use, in the same process and independent of whether the device's proxy port
is enabled; the node's adb server is the client. The hub also ignores any tcp
serial of a node whose port is one of the hub's own proxy ports.

## The CLI on a node

The node daemon serves a local API on a unix socket (`cluster.hub.socket`,
`/run/adbhub/node.sock`, mode 0660, group `cluster.hub.socket_group`). The
`adbhub` CLI uses it automatically when it exists (or with
`--url unix:/path`):

```sh
adbhub devices                       # the hub's devices, as this node may see them
adbhub connect zf10                  # print the serial on this host's adb server
adbhub scrcpy zf10 [--notify] [-- --max-size 1600]
adbhub shell zf10 [-- ls /sdcard]    # adb shell, exit code passed through
adbhub desktop-entries               # adbhub-scrcpy-<id>.desktop launchers
```

`connect` puts the device on this host's adb server: when it is attached there
(same serial) that serial is printed; otherwise the daemon opens the loopback
relay and the CLI runs `adb connect 127.0.0.1:<port>`. `scrcpy` first focuses an
existing window titled `scrcpy (<device>)` (Hyprland: `hyprctl`; niri: `niri
msg`); else it takes a per-device lock in `$XDG_RUNTIME_DIR` (when held it
says "already connecting" and exits 0), connects and runs `scrcpy --serial ...
--window-title 'scrcpy (<device>)'`. When scrcpy ends with a failure (exit 1 or 2:
start failure, device disconnected) it reconnects with a backoff of 1 s doubling
to 30 s; a closed window (exit 0) ends it. `--notify` shows desktop notifications.
The `--adb`/`ADBHUB_ADB` and `--scrcpy`/`ADBHUB_SCRCPY` options choose the binaries;
the Nix package brings `adb` and `scrcpy` itself. Against a hub's HTTP API (no node
socket) the device's proxy port on the hub is used instead.

### Plain `adb` on a node

With `cluster.hub.auto_connect` (default on; NixOS `cluster.hub.autoConnect`) the
node daemon keeps every hub device it may reach, that is online and not
attached to this node's own adb server, `adb connect`-ed on the local adb
server, so plain `adb` and everything built on it sees it:

```sh
adbhub devices                         # LOCAL column: the serial on this host's adb server
adb -s 127.0.0.1:55558 shell           # zf10
adb devices                            # lists it next to the USB devices
```

The relay of a device is the same one `adbhub connect` uses (one transport for
both). It listens on `127.0.0.1` on `relay_port_base` (default **55555**) plus the
device's position in the sorted list of **all** the hub's configured device IDs,
not just the ones that are online or allowed for this node, so adding or removing
access never shifts a port and every node uses the same numbers. For hub devices
mp4, p11, px5 and zf10 that is:

| Device | Serial |
|--------|--------|
| mp4 | `127.0.0.1:55555` |
| p11 | `127.0.0.1:55556` |
| px5 | `127.0.0.1:55557` |
| zf10 | `127.0.0.1:55558` |

(Adding a configured device shifts the ones after it in the sort order; pin a
port with `devices.<id>.relay_port` on the hub, sent to the nodes with the
device list, if a number must never change.) Unconfigured devices have no
relay, since the hub only serves configured ones. A port that is taken is logged
and replaced by a free one. This is independent of the hub's proxy port numbers.
The loop compares the hub's
device list and the local adb server every 5 s: a device that goes offline or
away, or gets plugged into this host (then it is used as attached), is
`adb disconnect`-ed; a transport that died with the hub link is connected
again. An unreachable hub changes nothing. The hub keeps ignoring these
connections: the node announces its relay ports (`LOCALPROXY`), including the
stable ones. A node does this for every device `cluster.node_devices` allows it,
`confirm.connect` devices and TVs included: their confirmation guards adbhub's own
streams and unlocks, not plain `adb` on a node (anyone who may use the node's adb
server can already reach every allowed device).
The hub side has no counterpart (its proxy ports and `adb connect` to them
already do the job there).

## Routes

A node has an ordered list of routes to the hub (for example its NetBird and
its Tailscale name). Each new connection tries the route that worked last
first, then the others in order, with a 2 s connect timeout per route. Every 5
minutes the node probes the routes that are preferred over the current one and,
when one works, moves the control connection back to it. The route in use is
reported to the hub and shown in the UI.

## Configuration

Hub (`adbhub.toml`):

```toml
[cluster]
listen = ["100.64.0.10:5038", "[fd7a:115c:a1e0::10]:5038"]
allowed_cidrs = ["100.64.0.0/10", "fd7a:115c:a1e0::/48"]   # the default
nodes = ["gk4"]
psk_file = "/run/credentials/adbhub.service/cluster-psk"

[devices.gk4-phone]
match_str = "PIXEL"
server = "gk4"             # the device hangs off node gk4's adb server
```

Node (may run without the web UI):

```toml
[web]
enable = false

[cluster]
psk_file = "/run/credentials/adbhub.service/cluster-psk"

[cluster.hub]
name = "gk4"
routes = ["fnuc.netbird.example:5038", "fnuc.tailnet.example:5038"]
socket = "/run/adbhub/node.sock"     # local API for the CLI
auto_connect = true                  # keep reachable hub devices adb-connected here
relay_port_base = 55555              # first relay port (hub: devices.<id>.relay_port pins one)
```

Hub: restrict what a node may reach (default: everything configured):

```toml
proxy_listen = "127.0.0.1"           # proxy ports: loopback only

[cluster.node_devices]
gk4 = ["zf10", "px5"]
```

`serve --no-web` is the command line equivalent of `web.enable = false`. A
host can be hub and node at once.

### Devices

* A device in `devices.<id>` is matched across **all** servers, the local one and
  every connected node: it shows up wherever it is plugged in, and moving the
  cable from one host to another moves the device (and its proxy port, streams,
  declaroid runs, ...) with it. When it is visible on several servers the local
  one comes first, and USB beats Wi-Fi/tunnel transports as usual.
  `server = "<node>"` pins it to that node's devices only.
* Unconfigured devices of a node get the ID `<node>-<serial>` (local ones keep
  their serial).
* `POST /api/adb/connect`, `/disconnect` and `/pair` take an optional
  `"server": "<node>"` to act on that node's adb server; the default is the
  local one.
* A device bound to a node also gets its proxy, USB self-heal and declaroid
  runs through that node's adb server.

## API and UI

* `/api/devices` entries have `"server"`: the node name or `null`.
* `GET /api/cluster` lists the nodes: `name`, `up`, `since` (Unix seconds),
  `route` (as reported by the node), `remote` (source address of its control
  connection) and `last_error`.
* The dashboard card, the sidebar and the device header show "via <node>" for
  remote devices; the sidebar lists the nodes with their state and route.

## NixOS

```nix
# hub
services.adbhub.cluster = {
  listen = [ "100.64.0.10" ];            # NetBird / Tailscale addresses
  nodes = [ "gk4" ];
  pskFile = config.sops.secrets."adbhub/cluster-psk".path;
  openFirewallInterfaces = [ "wt0" "tailscale0" ];   # only these interfaces
};
services.adbhub.devices.gk4-phone = { match = "PIXEL"; server = "gk4"; };
services.adbhub.proxyListen = "127.0.0.1";
services.adbhub.cluster.nodeDevices.gk4 = [ "gk4-phone" ];

# node
services.adbhub = {
  web.enable = false;
  cluster = {
    hub.routes = [ "fnuc.netbird.example:5038" "fnuc.tailnet.example:5038" ];
    pskFile = config.sops.secrets."adbhub/cluster-psk".path;
  };
};
```

`cluster.hub.name` defaults to the host name. A node also gets the `adbhub`
package (bundling `adb` and `scrcpy`) in the system profile, and
`cluster.hub.socketGroup` lets the CLI's users into the local socket (the
daemon joins that group). The PSK file is loaded as a
systemd credential, so root-only files work. `openFirewallInterfaces` is empty
by default and nothing is opened globally.
