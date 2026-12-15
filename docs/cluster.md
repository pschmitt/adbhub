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

# node
services.adbhub = {
  web.enable = false;
  cluster = {
    hub.routes = [ "fnuc.netbird.example:5038" "fnuc.tailnet.example:5038" ];
    pskFile = config.sops.secrets."adbhub/cluster-psk".path;
  };
};
```

`cluster.hub.name` defaults to the host name. The PSK file is loaded as a
systemd credential, so root-only files work. `openFirewallInterfaces` is empty
by default and nothing is opened globally.
