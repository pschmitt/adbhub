# Remote apps

`adbhub` lets you open individual Android apps hosted on any managed device in
their own scrcpy virtual display, and install them as standalone Progressive Web
Apps (WebAPKs on Android Chrome).

## How virtual-display launch works

When you launch a remote app for `<device>` and `<package>`, `adbhub` starts a
`scrcpy-server` session with:

- `new_display=<width>x<height>/<dpi>` sized to match the client viewport
- `start_app=<package>` to launch the app directly on the virtual display
- `display_ime_policy=local` so soft-keyboard input stays on the virtual display

Closing the browser tab or PWA tears down the virtual display cleanly.

## Installing remote apps as Android WebAPKs

Each remote app has its own dedicated scope, manifest, and badged icon served by
`adbhub`:

- Launch page: `/app/<device>/<package>/`
- Manifest: `/app/<device>/<package>/manifest.webmanifest`
- Icon: `/app/<device>/<package>/icon.png` (PNG with optional device badge)

Open the launch page in Chrome on Android and tap **Install app** (or **Add to
Home screen**):

- In **Chrome** (with Play Services), Android mints a WebAPK: the remote app
  appears in both the App Drawer and Home Screen with its own icon and Recents
  entry, and runs fullscreen (`display: standalone`).
- In **Firefox** or de-Googled browsers, it installs as a fullscreen home-screen
  shortcut with the app's icon.

## Controls on the app's page

The installed app has no overflow menu. Its navigation (Back, Home, Recents) sits
behind a floating button (drag it to a screen edge; a tap opens the panel) or in a
bottom bar; the same buttons are in both:

- **Stream settings** (gear): the same dialog as the hub's overflow menu (picture,
  sound, device, connection). Changes that restart the stream are staged and applied
  together with "Apply and restart". The dialog opens inside the fullscreen element
  when the stream is fullscreen. "Stats for nerds" lives in it (Picture group).
- **Lite mode** (leaf): cycles Auto, On, Off; the tooltip shows the state
  ("Lite mode: Auto · on: cellular"); pressed while lite mode is effectively on.
  See [lite mode](lite-mode.md).
- Notifications, Reconnect, and the switch between the floating button and the bar.

The app page keeps its own display-size choice (`adbhub.appDisplayPreset`, default
"Window"), separate from the hub's.

## App listing and icons

`adbhub` discovers launchable apps via `cmd package` / `scrcpy-server` and
caches icons on disk. It runs the `Apps` class of its helper APK (`helper/`,
see [Notifications](notifications.md)) over `app_process` to fetch full app
labels and adaptive PNG icons directly from the device's `PackageManager`.

## Managing apps

Every tile in the Apps tab has a three-dot menu: Open, App info (opens the
system screen on the device), Install as app / PWA, Force stop, Clear cache,
Clear data, Enable, Disable and Uninstall. **Select** in the toolbar switches to
multi-select with a bulk bar (Force stop, Clear cache, Clear data, Uninstall,
Disable) that reports ok or the error per app. Clear data, Disable and Uninstall
ask for confirmation first.

- `POST /api/devices/<device>/apps/actions` with
  `{"action": "force_stop|clear_cache|clear_data|uninstall|disable|enable|app_info", "packages": ["com.example.app"]}`
  returns `[{"package", "ok", "output"}]`. Package names are validated strictly.
- Clear cache uses `pm clear --cache-only` and reports an error on devices that
  do not support it; it never falls back to clearing data.
- Uninstall tries `pm uninstall` and, for system apps, `pm uninstall --user 0`.
- After uninstall, disable or enable the cached app list is dropped and the UI
  reloads it.
