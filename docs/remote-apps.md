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
