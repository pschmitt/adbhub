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

## Building the helper

Android build tools exist for x86_64 only, so the APK is built there and
committed as `helper/adbhub-helper.apk`:

```bash
nix run '.#update-helper'
```

The check `helper-up-to-date` fails when the committed APK no longer matches
`helper/`. Each build signs with a new key; adbhub reinstalls the helper when
the installed one differs.
