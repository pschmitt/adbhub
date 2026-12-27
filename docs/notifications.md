# Notifications

adbhub forwards the notifications of a device to browsers by Web Push.

## Where they go

- **An installed remote app** (the WebAPK or PWA of one app, see
  [Remote apps](remote-apps.md)) has a bell in its dock. Turned on, that app's
  notifications on the device show up on the phone that installed it, as that
  app, and nothing else. Tapping one opens the remote app.
- **The hub** has a bell in the device toolbar. It forwards a device's
  notifications to this browser: from every app, or from the apps you choose.
  Tapping one opens the app in the hub. Use "Send test" to check delivery.

Each browser decides for itself; subscriptions are kept per browser and device
in `<cache_dir>/push-subscriptions.json`. Ongoing notifications (media,
downloads), group summaries and updates that change neither title nor text are
not forwarded.

## The notification manager

The device's Notifications tab (web), `N` in the TUI and `adbhub notifications`
list what the device shows right now, live in the web UI.

### Hiding from the view

"Hide" is not "dismiss" and not "mute": it changes adbhub's view only, the
notification stays on the phone (Mute and Dismiss change the phone). It exists
for what you do not want to look at: a notification, a whole app (say Google
Play services) or a channel of an app.

- The hub keeps the rules per device in `<cache_dir>/hidden-notifications.json`,
  so the web UI, the TUI and the CLI agree and they survive reloads.
- A **notification** is hidden by the key Android gives it (package, id, tag,
  user). An update of the notification keeps the key and stays hidden; a new
  notification is visible. Hidden keys are forgotten once the notification is
  gone from the device (when it is removed, and at each snapshot), so the file
  does not grow.
- An **app** (`PACKAGE`) or **channel** (`PACKAGE:CHANNEL`, the channel's id) is
  a rule: it stays until you remove it and hides every notification that comes
  later. The reason is shown as "Hidden", "App hidden" or "Channel hidden".
  The channel's id is all the helper reports, so it is shown as a name made from
  it (`usb_debugging` is "Usb debugging").
- Hidden notifications are not forwarded by Web Push either, and the dashboard's
  counts leave them out.
- Web: the eye icon on a notification, its menu ("Hide this notification", "Hide all
  from <app>", "Hide channel ..."), and the app header's menu. An Undo snackbar
  follows. Filter menu: **Show hidden** (dimmed, with Unhide), **Hide silent
  notifications**, **Hide system notifications**, and the list of hidden apps and
  channels to unhide. The choices are kept per browser (default: hidden not shown,
  silent and system shown). The dashboard's notification counts follow them.
- CLI: `adbhub notification hide DEVICE KEY` (a unique part of the key works),
  `--app PACKAGE`, `--channel PACKAGE:CHANNEL`; `unhide` the same; `rules` lists
  what is hidden. `adbhub notifications DEVICE` lists the visible ones;
  `--all` adds the hidden ones (marked), `--hidden` shows only them, `--no-silent`
  and `--no-system` apply the other filters. Completion offers keys, packages and
  channels of the device (only the hidden ones for `unhide`).
- API: `GET /api/devices/{id}/notifications?show_hidden=&hide_silent=&hide_system=`,
  `POST .../notifications/{key}/hide|unhide`, `GET .../notifications/rules`,
  `POST .../notifications/rules/hide|unhide` with `{"app": PKG}` or
  `{"channel": "PKG:CHANNEL"}`. The live stream sends a `view` event with the
  hidden keys, apps, channels and the system packages.

### Silent notifications

A notification is silent when Android ranks its importance as low or minimum
(2 or 1): the "Silent" section of the shade. The helper reports the ranking's
importance for each notification (`importance`); one without it counts as not
silent.

### System notifications

"Hide system notifications" hides the notifications of a curated list of OS
packages, not of every preinstalled app (that would hide Messages and Phone):
`android` (USB debugging, charging, Vector and similar status), `com.android.systemui`,
`com.android.permissioncontroller`, `com.google.android.permissioncontroller`,
`com.android.settings`, `com.google.android.settings.intelligence`,
`com.android.shell` and `com.android.traceur`. Downloads, Bluetooth pairing, Wi-Fi
sign-in, phone and messaging apps stay visible. The hub's configuration changes it:

```toml
[notifications]
system_packages = ["android", "com.android.systemui"]  # replaces the built-in list
extra_system_packages = ["com.google.android.gms"]     # added to it
```

NixOS: `services.adbhub.notifications.systemPackages` and `.extraSystemPackages`.

### Dismissing, swiping and Undo

Dismissing in the web UI (the button, a swipe, "Dismiss all") takes the
notification out of the list at once and shows a snackbar ("Dismissed ...",
"Dismissed 3 notifications from <app>") with **Undo**. Only when the snackbar
times out (5 seconds), another message replaces it or the page closes does the
dismissal reach the phone; a later dismissal joins the batch. Undo never touches
the phone. Pending dismissals are sent with a keep-alive request when the page
is hidden or unloaded. "Dismiss all" dismisses the clearable notifications that
are listed (hidden and ongoing ones stay). In the TUI, `d` does the same and `u`
undoes it; the CLI has no deferral.

Android will not clear ongoing notifications (media, USB debugging, a running
service) or ones that are flagged non-clearable. A swipe on one springs back and
a snackbar says it cannot be dismissed, with **Hide instead**.

A notification without a title is listed with its subtext, the first line of its
text, its channel's name or the app's name.

## How it works

The helper app (`helper/`, package `dev.pschmitt.adbhub.helper`) contains a
`NotificationListenerService`. While at least one browser subscribes to a
device, adbhub installs the helper over adb (`pm install`), grants it listener
access (`cmd notification allow_listener`), and keeps a stream open to the
abstract socket `adbhub-notify` through adb. Both work as the shell user, so
no root is needed. The socket accepts only root and shell peers, so other apps
on the device cannot read the notifications through it. Events arrive as soon
as Android posts them.

adbhub sends each notification with Web Push (RFC 8030, VAPID). The VAPID key
is created on first start in `<cache_dir>/vapid.key`. Browsers subscribe from
the service worker of the hub or of the remote app, so a remote app's WebAPK
receives the notifications itself.

The listener service also serves the app list on the abstract socket
`adbhub-apps` (same peer check): labels and icons rendered with the helper's
own identity, so icons work on unrooted devices. That needs
`QUERY_ALL_PACKAGES`. The same APK carries the `Apps` class adbhub runs with
`app_process` as a fallback (icons only on rooted devices).

It also streams package changes (installed, removed, updated, enabled,
disabled) on `adbhub-pkgs`, from a runtime-registered broadcast receiver; see
[Remote apps](remote-apps.md#keeping-the-app-list-current). adbhub updates the
helper on a device by comparing the installed APK's SHA-256 with the bundled
one and reinstalling on a difference (`helper::ensure_installed`).

### Shizuku

On a device that runs [Shizuku](https://shizuku.rikka.app) (or Sui), the
helper can set itself up without adb: its status screen then has a Shizuku
card, and once allowed there, **Grant** turns on notification access with the
same command adbhub uses over adb. The command runs in a small process
Shizuku starts as the shell user (`ShellService`), which only the helper can
reach and which ends after each command. Without Shizuku nothing changes.

The hub sets this up over adb when it installs the helper: it allows the helper in
Shizuku, and starts Shizuku when it is not running (without root it ends with every
reboot; the hub starts it at most once per boot, so it stays off when you stop it). A
Shizuku that already runs is not restarted. It notices the new permission at its next
start; until then, tap **Allow** in the helper.

## Building the helper

Android build tools exist for x86_64 only, so the APK is built there and
committed as `helper/adbhub-helper.apk`:

```bash
nix run '.#update-helper'
```

The check `helper-up-to-date` fails when the committed APK no longer matches
`helper/` or is not signed with the permanent key.

### Signing

The APK is signed with one permanent key, so an installed helper updates in
place and keeps its data. The certificate's SHA-256 is pinned in
`helper/signer.sha256`. The keystore is in the maintainer's password manager
(`update-helper` reads it with `rbw`, which must be unlocked) and in the
repository's Actions secrets `CI_KEYSTORE_BASE64`, `CI_KEYSTORE_PASSWORD`,
`CI_KEY_ALIAS` and `CI_KEY_PASSWORD`: a pull request that changes the helper
gets the signed APK committed to its branch (`.github/workflows/helper-apk.yaml`).
Helpers from before the permanent key had a throwaway one; adbhub uninstalls
and reinstalls those once.
