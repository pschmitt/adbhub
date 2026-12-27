# Joining a phone

A phone can connect itself to the hub: the helper app keeps an outgoing HTTPS
connection open, and the hub's adb reaches the phone through it. It works from any
network, without a VPN, an SSH tunnel or an open port on the phone.

**Whoever can use the hub gets full control of a joined phone**: screen, files, apps
and a shell. The app says so before it joins, and can leave at any time.

## Steps

1. On the hub, create a one-time code: **Add device** → **Join a phone** in the web UI,
   `n` then `J` in the TUI, or `adbhub join`. If the phone is one of the configured
   devices, choose it there ("This phone is", `--device`).
2. Scan the QR code with the phone's camera. The page offers the helper APK, then
   **Open in the helper**. Confirm the hub the app names.
3. Tap **Pair** in the app, once. The hub's adb key has to be paired with the phone:
   - With [Shizuku](https://shizuku.rikka.app) the app does it by itself.
   - Without it, the app opens the developer options (enable them first: tap the build
     number seven times). Open **Wireless debugging** → **Pair device with pairing
     code** and type the six digits into the helper's notification. Android closes that
     dialog when you leave it, hence the notification.

Without a camera (a TV), type the hub's address and the code into the app. With the
address only, the app opens the hub in the browser: after signing in there it gets a
code by itself.

A code works once and for ten minutes. The web UI, the TUI (`d`) and
`adbhub join list` / `adbhub join remove ID` show and remove the phones that joined; a
removed phone is cut off at once and needs a new code.

## What to expect

- Needs Android 11 or later for Wireless debugging. A phone that has `adb tcpip` on
  port 5555 works too.
- Android turns Wireless debugging off without Wi-Fi and back on with it. It asks once
  per Wi-Fi network whether to allow it.
- After a reboot the helper connects once the phone was unlocked.
- When the hub installs or updates the helper, it also grants what the app needs:
  notification access, showing notifications (unless you turned that off) and an exemption
  from battery optimisation, so the connection survives an idle phone. A phone that got
  the app from the join page gets the exemption once adb works.
- If Shizuku is installed, the hub allows the helper to use it (once: withdraw it in the
  Shizuku app and it stays withdrawn) and starts it when it is not running, at most once
  per boot. See [Shizuku](notifications.md#shizuku).
- Some ROMs block the network for apps that were installed without the internet
  permission, and the helper had none before version 7. The hub lifts that block once,
  with the update to version 11. Without adb the app says so: tap **Open**, then **Wi-Fi
  data usage** → **Allow network access**.

## Configuration

```toml
[web]
public_url = "https://adb.example.com"   # Nix: services.adbhub.publicUrl
```

`public_url` is the address in the join links. Without it they use the address the
request came to, which is wrong for `adbhub join` on the hub itself.

The hub must be reachable over HTTPS with a certificate the phone trusts, and the
reverse proxy has to pass WebSockets on `/api/join/`. These paths need no login (they
check the code or the phone's credential themselves): `/join`, `/join/helper.apk`,
`/api/join/redeem`, `/api/join/leave`, `/api/join/control`, `/api/join/data/`.

## Security

- The code stands after the `#` of the link, so it is not in any access log. The hub
  keeps only hashes of the codes and of each phone's credential
  (`joined-devices.json` in the cache directory).
- Every phone has its own credential. It can only offer that phone: it gives no access
  to the hub, its API or other devices, and is no cluster PSK.
- A phone is a configured device only if that device was chosen when the code was made,
  never because of the model it reports. Otherwise another phone of the same model
  could be sent that device's unlock PIN. It appears as `joined-<id>` instead.
- Failed codes and credentials are limited to 60 per minute.

## Protocol

The phone opens a control WebSocket (`/api/join/control`, `Authorization: Bearer`) with
text lines:

| Line | From | Meaning |
|---|---|---|
| `READY` | phone | adbd listens, maybe on a new port: connect adb |
| `PAIR <code>` | phone | the phone's pairing service is open: `adb pair` with this code |
| `OPEN <id> adb\|pair` | hub | open `/api/join/data/<id>` and relay it to adbd or the pairing service |
| `ADB <state>` | hub | what adb says about the phone (`device`, `unauthorized`, `offline`) |
| `PAIRED`, `PAIR_FAILED <why>` | hub | result of the pairing |

The hub gives every joined phone a loopback port and runs `adb connect` on it; each
connection becomes one data WebSocket. The app only copies bytes to its own phone, adb
does the authentication and encryption. The hub pings every 45 seconds, drops a phone
that was silent for two minutes, and connects adb again when its adb server restarted.
