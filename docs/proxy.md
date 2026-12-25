# Proxy

`adbhub` exposes locally attached or Wi-Fi/tunnel-reachable ADB devices on TCP
ports so other hosts on the network can run `adb connect host:port`.

## Direct mode

Each configured device with a `proxy.port` spawns a listener speaking the
device-side ADB transport protocol (`CNXN`, `AUTH`, `OPEN`, `WRTE`, `OKAY`,
`CLSE`). Every `OPEN` stream is relayed to the matched device through the host's
`adb-server` (`host:transport:<serial>`).

- The target device does not need `adb tcpip` enabled.
- Matching uses a case-insensitive substring of the device's serial, model,
  product, or device codename as reported by `adb devices -l`.
- When a device appears over both USB and TCP, USB wins by default
  (`prefer_usb = true`).

## Client authentication

Set `authorized_keys_file` (in `adbhub.toml` or `services.adbhub`) to a file
containing standard `adbkey.pub` lines. When configured, the proxy sends an
`AUTH_TOKEN` challenge and verifies the client's RSA signature before accepting
the connection. Without `authorized_keys_file`, network access (firewall /
mesh) is the only gate.

## Reconnect targets and reverse SSH tunnels

Devices with `connect = ["phone.lan:5555", "127.0.0.1:15566"]` are probed in
order whenever no matching device is online in `adb-server`, both periodically
(`connect_interval`) and immediately when a client connects.

On NixOS, setting `reverseTunnel.port` and `reverseTunnel.authorizedKeys` in
`services.adbhub.devices.<name>` provisions a restricted `adb-tunnel-<name>`
SSH user that may only open `-R 127.0.0.1:<port>:127.0.0.1:5555`.
sshd drops such a session about 90 seconds after its client vanished, so the
port is free again when the device reconnects.

## USB self-heal

Every 60 s adbhub checks each configured device (`usb_selfheal = true`, the
default; NixOS: `usbSelfHeal`). If the device is online over the network, reads
as attached to a USB host (`dumpsys usb` connected, else
`/sys/class/power_supply/usb/online`), but adb lists no USB transport, and this
persists for two checks, adbhub runs `su -c 'setprop ctl.restart adbd'` on the
device so it re-enumerates (rooted devices only, at most once per 10 minutes;
the network session drops briefly and `connect` targets bring it back).
Without root it logs a warning once and sets `usb_stuck: true` on the device
in `/api/devices`. Unknown readings never trigger an action.

## Who can reach the proxy ports

A proxy port gives unauthenticated adb (unless `authorized_keys_file` is set) to
whoever can reach it, and hosts often trust their mesh interfaces in the
firewall. Bind the ports to loopback with `devices.<id>.proxy.listen = "127.0.0.1"`
or for all devices with `proxy_listen` (NixOS: `proxyListen`); the default stays
`0.0.0.0`. [Cluster](cluster.md#trust-model) nodes do not use these ports (they
use the authenticated cluster channel), so they can be loopback-only or disabled.
