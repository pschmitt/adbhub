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

## Installing a whole device as an app

A device installs like a remote app, with its own scope so it never collides
with the hub (`/hub/`) or the remote apps (`/app/...`):

- Launch page: `/dev/<device>/` (scope and manifest id; `start_url` is
  `/dev/<device>/screen`)
- Manifest: `/dev/<device>/manifest.webmanifest` (name = the device's label)
- Icon: `/dev/<device>/icon.png`: the device's `image_url` photo (fetched by
  the hub, an http(s) URL) contained on the hub's dark background, or a
  generated icon when there is none; both carry the hub badge.

**Install as app** is in the device's overflow menu, its context menu (sidebar,
dashboard card) and the command palette. It uses Chrome's Web Install API where
there is one; elsewhere it opens `/dev/<device>/?install=1`, an install sheet
with the browser's prompt, or the Share / browser-menu steps (iOS, Firefox).

The installed device app opens on the device's Screen tab with the usual tabs
(Shell, Logcat, Files, Apps, ...). The hub's sidebar (and, on phones, the device
strip) stays hidden until you open it (the palette's "Show sidebar"); its state
is not remembered, so it does not change the hub's own choice. There is no CLI
or TUI counterpart: installing a web app is something only a browser does.

## Dashboard floating button

On phone-sized screens, and in the installed dashboard, the dashboard has the
same draggable floating button as the app pages. Its panel holds Add device
(with the new-devices count), Search, Refresh and, where the browser offers it,
Install adbhub as an app. The Back / Home / stream-settings keys of the app
pages do not apply to the dashboard.

## Controls on the app's page

The installed app has no overflow menu. Its navigation (Back and Home) sits
behind a floating button (drag it to a screen edge; a tap opens the panel) or in a
bottom bar. Both hold only Back, Home and the **Stream settings** gear;
everything else is in the dialog:

- **Stream settings** (gear): the same dialog as the hub's overflow menu (picture,
  sound, device, connection) plus the groups below. Changes that restart the stream
  are staged and applied together with "Apply and restart". The dialog opens inside
  the fullscreen element when the stream is fullscreen. "Stats for nerds" lives in
  it (Picture group), and the current size shows on "Display size".
- **Connection**: **Lite mode** (Auto, On, Off, with the current state and reason,
  see [lite mode](lite-mode.md)) and a **Reconnect** button.
- **Notifications**: whether this app's notifications are forwarded to this device
  ("Forwarded to this device", "Blocked: allow notifications in the app's
  settings", "Tap to enable notifications" or "Not set up"). In the installed app a
  "Check / repair" (or "Enable") button re-checks the push subscription and asks for
  permission when needed; in a browser tab it is an opt-in switch. Only shown where
  the browser supports Web Push.
- **Layout**: floating button or bottom bar for the navigation keys.

- **Back gesture to device** (Device group, installed app only, on by default):
  Android's native Back (gesture or button) presses Back on the device instead of
  closing the app. An open dialog (Stream settings on a phone) gets the Back first.
  Home and Recents still leave the app, and switching it off restores Android's
  default. One Back is one device key press. Chrome reports Back to the page through
  `CloseWatcher` (Chrome 120+; elsewhere a history entry stands in), which only
  works after the page has seen a tap or key press: Chrome treats a Back with no
  interaction since the last one as a request to leave, so after a long idle the
  first Back may still close the app. The hub page itself is unaffected (Back
  navigates its history). The `adbhub tui` has no counterpart: it is a browser-only
  concern, a terminal has no native Back.

## When the app closes

A remote app that finishes (the forwarded Back at its root, an in-app "Exit")
leaves its virtual display empty. The hub notices and tells every viewer
(`{"type":"app_exited","package":...}`):

- **Detection (event-driven)**: the hub runs a small watcher on the device
  (`dev.adbhub.TaskWatch`, in the same jar as the vibration watcher, started with
  `app_process` as the adb shell user, one per remote-app stream). It registers an
  `ITaskStackListener` with the activity task manager (`registerTaskStackListener`;
  the shell user holds `MANAGE_ACTIVITY_TASKS`, Android 13 or newer) and, on every
  callback (task created, removed, moved to the front or back, display changed,
  focus changed, stack changed), reads the task list (`getTasks`) and prints the
  difference per display: `task <display> <task> <package> front|back|removed
  <epoch ms> [home]`. The hub keeps the tasks of the session's display (its id
  comes from the scrcpy-server log) and judges the app **gone** when, for
  150 ms, it has no task there, or its tasks are covered by a home (launcher)
  task. That grace time absorbs an app that replaces its task by another within
  milliseconds (Files starts a trampoline task first). The viewers hear about it
  about 80 ms after the Back is injected (Pixel 5, Android 17; the callbacks
  `onTaskFocusChanged` and `onTaskStackChanged` come first, `onTaskRemoved`
  follows about 450 ms later, which is why the watcher does not wait for it).
  Nothing is polled. An app is only ever judged gone after it was seen running,
  so a slow start is not an exit. Another app's task on top (a custom tab, a
  share target) is not an exit either. A root activity that calls
  `moveTaskToBack` (Calculator) on a display with no launcher stays the only
  task: Android keeps it resumed and re-fronts it at once, nothing changes on
  screen and nothing is reported, so the app is correctly still "open".
  If the device ends the watcher (adb reconnect, Wi-Fi blip) the hub restarts it
  after 3 s (up to three times in a row) and judges again from its first report.
- **Fallback**: where the watcher cannot run (Android before 13, or the
  registration is refused) the hub reads the activity manager's task list once
  (`dumpsys activity activities`, filtered on the device to the `Display #`
  headers and `* Hist` records) 0.8 s after each forwarded Back and judges the
  app gone when it has no activity on the display. Nothing is polled there
  either, so an app that quits without a Back there is not noticed.
- **Installed app (standalone)**: the Back interception is released at once
  and the page calls `window.close()`. Chrome allows that for a window with
  fewer than two session history entries, which an installed app has (the
  `CloseWatcher` path adds none); where it refuses, the next Back gesture
  closes the app natively.
- **Everywhere** (installed app, hub page, desktop): a snackbar says "<app>
  closed" (with "Swipe back to leave" in the installed app) and offers
  **Reopen**, which starts the app on the display again (`start_app`). The app
  is never restarted on its own.

The `adbhub tui` has no counterpart: it has no app streams.

The app page keeps its own display-size choice (`adbhub.appDisplayPreset`, default
"Window"), separate from the hub's.

## App listing and icons

`adbhub` discovers launchable apps via `cmd package` / `scrcpy-server` and
caches icons on disk. It runs the `Apps` class of its helper APK (`helper/`,
see [Notifications](notifications.md)) over `app_process` to fetch full app
labels and adaptive PNG icons directly from the device's `PackageManager`.

## Keeping the app list current

The hub keeps the list of every device it has listed once up to date, so the
Apps tab, the command palette, the TUI's app view and `adbhub apps` show what
is on the device now (`src/appsync.rs`):

- **Installed, removed, updated, enabled or disabled apps** are reported by
  one of two mechanisms, never both at once:
  - **The helper app (preferred).** Its service registers a broadcast receiver
    at runtime (a manifest receiver does not get these implicit broadcasts
    since Android 8) for package added, removed, replaced, changed, fully
    removed, suspended and unsuspended, and streams each as a JSON line on its
    abstract socket `adbhub-pkgs` (only adb may connect):
    `{"event":"pkg","kind":"added|removed|replaced|changed|fully_removed|suspended|unsuspended","package":...,"replacing":bool,"uid":n,"user":n,"t":ms,"info":{"label","version_name","version_code","enabled","system","launchable"}}`.
    `info` is what the package manager says now and is left out for a removed
    package; `changed` also has `whole` (the package itself, not just one of
    its components, was enabled or disabled). The hub logs it but still reads
    the entry from the device's app list (icon, launcher activity and the
    secure/system flags are not in the event). Needs the install-time
    permission `QUERY_ALL_PACKAGES` on Android 11+, which a sideloaded helper
    is granted automatically; the hub verifies it with `dumpsys package`,
    logs a warning if it is missing and polls instead.
  - **The polling watcher (fallback).** Used while the helper's channel is
    not up (helper not installed yet, an older helper, the permission missing,
    the connection lost). `PkgWatch` in `helper/vibwatch/`, run with
    `app_process` like the task watcher, polls the package manager's change
    log (`getChangedPackages`, Android 8+) every two seconds. It does not say
    what happened to a package, only that something did.

  The hub tries the helper's channel first (and again every 10 s, doubling to
  5 minutes, while it is down); the poller starts if the helper is not ready
  within 5 s or is lost, and stops as soon as the helper reports ready. When
  the source changes, the packages are checked against the fingerprint, so
  events missed in between are caught.

  A burst is batched (1.5 s quiet, at most 10 s) and the last event of a
  package decides: an update is removed and added with `replacing` set, so it
  stays a change; an uninstall (removed without `replacing`, or fully removed)
  with nothing after it is a removal. Then only the affected entries are
  refreshed and their icons dropped: the other entries and icons stay. The
  helper service can only list all apps, so an installed or updated package
  costs one full read; a removed one costs none.
- **When a device comes online**, and after a watcher that died is started
  again, the list is read again.
- **Every `apps.refresh_interval`** (15 minutes; `services.adbhub.apps.refreshInterval`;
  `off` disables it) a fingerprint of the device's package files and disabled
  packages is compared with the last one; the list is read again only if it
  differs. This is the fallback for a device that cannot run the watcher and
  catches what the watcher cannot see.

Each refresh tells the viewers: the web UI over its events socket
(`{"type":"apps","device":ID,"generation":N,"added":[{package,label}],"removed":[...],"updated":[...]}`),
the TUI by polling `GET /api/devices/{id}/apps/generation` every three seconds
while its app view is open. The web UI reloads its list at once and can
announce "Installed X on DEVICE" / "Removed X on DEVICE" with the *Announce
changes* switch in the Apps tab (off by default). `adbhub apps --refresh`
forces a full read.

## Managing apps

Every tile in the Apps tab has a three-dot menu: Open, App info (opens the
system screen on the device), Install as app / PWA, Force stop, Clear cache,
Clear data, Enable, Disable and Uninstall. **Select** in the toolbar switches to
multi-select with a bulk bar (Force stop, Clear cache, Clear data, Uninstall,
Disable) that reports ok or the error per app. Clear data, Disable and Uninstall
ask for confirmation first.

- `POST /api/devices/<device>/apps/actions` with
  `{"action": "launch|force_stop|clear_cache|clear_data|uninstall|uninstall_user|disable|enable|app_info", "packages": ["com.example.app"]}`
  returns `[{"package", "ok", "output"}]`. Package names are validated strictly.
- Clear cache uses `pm clear --cache-only` and reports an error on devices that
  do not support it; it never falls back to clearing data.
- Uninstall tries `pm uninstall` and, for system apps, `pm uninstall --user 0`.
- After uninstall, disable or enable the cached app list is dropped and the UI
  reloads it.

## Installing APKs and split bundles

Drop one or more files on a device to install them: on its card in the
dashboard, its row in the sidebar, the Apps tab or the Screen view. The target
lights up ("Drop to install on <device>") while files are dragged over it; only
drags that carry files react. Accepted are plain `.apk` files, split bundles
(`.apks` from bundletool and SAI, `.xapk` with its `manifest.json` and expansion
files, `.apkm`) and several loose split APKs of one app dropped together (a base
and its `split_config.*.apk`, grouped by package). Anything else is reported,
never silently ignored.

Each file goes up **once**, to the hub, which spools it, reads it and answers what
it is. The dialog then shows, per app, the launcher icon, label, package, version,
what it means for this device (**New install**, **Update 1.1 (40) → 1.2 (42)**,
**Downgrade ...**, **Same version**), the APKs that will be installed (and the
splits skipped), the size, and warnings: a `minSdkVersion` above the device's
Android version, native code for ABIs the device does not run, an installed newer
version. A problem that cannot work (no base APK, no standalone variant for the
device) is red and disables **Install**. The dialog has switches for **Grant all
permissions** and, for a downgrade, **Allow downgrade**; "Don't ask again" skips
the question for this session or for good (kept in the browser, undo it under
**Settings > Install by drag and drop**) and installs straight away, still showing
the parsed information in the progress list. A refused downgrade offers **Allow
downgrade**; the retry installs from what the hub kept, without uploading again.
The app list refreshes after a success. Nothing is installed without the drop.

Bundles install through a package-install session (`pm install-create -S <total>`,
`pm install-write` per APK, `pm install-commit`; abandoned on failure). The splits
are chosen like bundletool and SAI do it, from the device's ABIs
(`ro.product.cpu.abilist`, the best match only), screen density (`wm density`
override honoured) and languages; feature splits are always installed. `.xapk`
expansion files (`Android/obb/<package>/`) are pushed to `/sdcard/Android/obb/`
after the install (a failure there is a warning, the app is installed). A
plain single APK without expansion files streams straight into
`cmd package install -S <size>` as before. The `.apkm` format has an encrypted
variant (Android App Bundle, "APKM encrypted"): it is recognised and refused with a
clear message; the unencrypted `.apkm` works.

The hub keeps uploads in `<cache dir>/install-spool/` (a temp file per upload, the
zip directory needs random access), checks the free space (twice the size plus 64 MiB)
before it reads a byte, caps the size at `web.max_install_mb` (default 2048), keeps
at most 8 at a time and drops each after 30 minutes, when the install succeeded, or
when the client discards it. The spool is emptied at startup.

### Command line and TUI

- `adbhub install <device> FILE... [--no-replace] [-d|--downgrade] [-g|--grant] [-n|--dry-run]`
  uploads each file (progress on a terminal), prints what it is and how it
  compares with the device, and installs everything once (splits given as separate
  files are one app). `--dry-run` stops after the report. Exits non-zero when
  anything failed. It needs the hub's HTTP API.
- `adbhub apk inspect FILE... [--json] [--icon FILE.png]` reads files locally,
  without a hub or a device, and prints package, version, label, SDK range,
  native code, permissions and the splits; `--icon` saves the launcher icon.
- `adbhub apps <device>` and `adbhub app <device> <package> launch|stop|uninstall|remove-user|disable|enable|clear|clear-cache|info`
  list and manage apps (see [CLI and TUI](cli.md#the-apps-view)).
- The TUI has an apps view (`A`) with **I** to install from a path, path completion
  and the same review as the web dialog.

### API

- `POST /api/apk/inspect?name=<file>[&device=<id>]` with the raw file as the body
  (and its `Content-Length`) answers
  `{"token", "name", "size", "packages": [{"package", "label", "version_name", "version_code", "min_sdk", "target_sdk", "abis", "permissions", "kind", "icon" (a PNG data URL), "parts", "obbs", "notes", "device": {"relation", "installed", "warnings", "problems", "plan"}}]}`.
  `device` is present when the query names one.
- `GET /api/apk/plan?device=<id>&stage=<token>...` answers the same `packages`
  for what several uploads make together.
- `POST /api/devices/<device>/install?stage=<token>[&stage=<token>...][&replace=0][&downgrade=1][&grant=1]`
  installs the staged uploads and answers `{"results": [{"package", "label", "ok", "message", "code", "output", "retry", "warnings", "parts"}]}`.
  An upload kept after a failure can be installed again; the hub drops what it installed. 410: the upload expired.
- `DELETE /api/apk/inspect/<token>` drops an upload.
- `POST /api/devices/<device>/install?name=<file.apk>[&replace=0][&downgrade=1][&grant=1]`
  streams one plain APK straight to the device with nothing spooled and answers
  `{"ok", "message", "code", "output", "retry", "name", "size"}`; bundles get a 415 that
  points at the staged flow. Refusals before the upload: 415 (not an APK or bundle), 411 (no
  Content-Length), 413 (above `web.max_install_mb`), 507 (not enough free space on the hub),
  429 (too many uploads waiting), 409 (device offline).
- `GET /api/devices/<device>/apps/inventory` answers
  `[{"package", "version_name", "version_code", "enabled", "system"}]` for every installed package.
- `POST /api/devices/<device>/apps/actions` also accepts `"launch"`.

The readers (binary XML, `resources.arsc`, zip) are the hub's own; see `src/apk/mod.rs`
for why no crate is used.

## Icons of installed apps

The app a device installs as (`/dev/<device>/`) and a single remote app
(`/app/<device>/<package>/`) each have icon settings, kept by the hub in
`<cache_dir>/pwa-icons/` (a JSON file per target, 0600 in a 0700 directory;
the uploaded picture is re-encoded to a PNG of at most 512 px beside it):

- `badge` (default on): the adbhub badge in the lower right, on whichever
  picture the icon shows (the device photo, the app's icon or an uploaded one).
- A custom picture replaces the device photo (or the app's own icon). PNG,
  JPEG, WebP and GIF up to 2 MB; SVG is rejected (nothing here rasterizes it).
- `fit`: `contain` (default; the picture stays inside the launcher's safe
  area) or `cover` (it fills the icon, the edges are cropped).

Every change bumps a revision that is part of the icon URL's `v=` in the
manifest, the `<link rel="icon">` and the sheet's preview, so browsers refetch.
Chrome refreshes an installed app's icon on its own schedule; reinstall it if
it does not.

The web UI has these in the "Install as an app" sheet (switch, upload button
and drop on the icon, reset). The CLI: `adbhub pwa-icon`. The TUI has no
counterpart: it has no install-as-app flow (installing a PWA is the browser's).

- `GET|PUT /api/devices/<device>/pwa-icon` read or change `{"badge", "fit"}`
  (PUT takes either, answers `{"badge", "fit", "custom", "version"}`).
- `POST /api/devices/<device>/pwa-icon/image` takes the raw image as the body
  (413 above 2 MB, 415 for SVG, 422 for anything that does not decode);
  `DELETE` drops it.
- The same under `/api/devices/<device>/apps/<package>/pwa-icon`.
