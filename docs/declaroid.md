# Declaroid

`adbhub` integrates with [declaroid](https://github.com/pschmitt/declaroid) to
inspect drift and apply declarative app configurations from the Web UI or CLI.

## Configuration

Set `declaroid_bin` (defaults to `declaroid` on `PATH`) and optionally
`declaroid_config` (path to the device or fleet YAML config) in `adbhub.toml`
or `services.adbhub`.

Each device entry in `adbhub.toml` can also specify a `declaroid_config` path
override.

## Operations

- **Diff**: runs `declaroid diff --full -d <serial>` and streams the plan. The
  plan always includes the apps that are not in the config ("enforce would
  remove"), exactly the rows `declaroid apply --enforce` would uninstall
  (declaroid's own `list_extra_pkgs`, so system apps, plumbing and
  `obtainium:` entries are excluded the same way). adbhub's own helper app is
  never listed. The extra `pm list packages` makes a plan a few seconds
  slower.
- **Apply**: runs `declaroid apply --yes --no-enforce -d <serial>`, which
  installs and updates but removes nothing, even when the config sets
  `enforce: true`.
- **Apply with enforce**: the client sends the packages the user confirmed
  (`POST .../declaroid/apply` with `{"enforce_only": [...]}`) and the hub runs
  `declaroid apply --yes --enforce-only pkg,pkg`. declaroid removes only those
  packages, and only if they are still unconfigured at that moment, so nothing
  outside the confirmed preview can be removed. Modules and su grants are not
  enforced by this path. The API has no "enforce everything" switch
  (`?enforce=true` is rejected). It needs a declaroid with `--enforce-only` and
  `--no-enforce`; older builds get a 409.
- **Parts of an apply**: the body of `POST .../declaroid/apply` also takes
  `only` (any of `install`, `update`, `remove`, `enforce`) and `packages`, which
  become declaroid's `--only` and `--packages`. The web UI's section buttons
  ("Install (N)", "Remove (N)", ...) use them with the rows that are ticked;
  `enforce` needs `enforce_only`, the confirmed packages. The CLI has the same:
  `adbhub declaroid apply --only install --packages a.b,c.d`.
- **Applies are hub jobs**: `POST .../declaroid/apply` starts the run on the hub
  and answers `202` with the job (`id`, `device`, `spec`, `items`, `done`, `ok`).
  Closing the panel, the browser or the CLI does not stop it. The same request
  while it runs joins it; a different one on that device gets `409` with the
  running job. `GET /api/declaroid/jobs[/{id}]` and
  `GET /api/devices/{id}/declaroid/jobs` list them (finished ones for ten
  minutes), `GET /api/declaroid/jobs/{id}/stream` replays the output and follows
  the rest (the usual declaroid SSE lines). The event stream pushes
  `declaroid_jobs` / `declaroid_job` messages. The body may carry `expected`,
  the packages the client expects to see touched; each job item goes
  `waiting`, `running`, `ok` or `error` (with the reason) from declaroid's
  per-package `step` events, which the panel shows per row. A toast follows a
  run while its panel is closed. A run that ends with an error marks the items
it never reached as failed, with the last error it printed (or "run failed
before this step"). Opening the tab while a run goes on follows it at once
(the log and the row status, built from the run's own items) and plans only
when it is over. The log folds lines that differ only by a Nix store path
("copying path ...", "path ... is required, but there is no substituter ...")
into one line with a count. `adbhub declaroid apply` follows the job
  and prints its id; Ctrl-C only stops watching, and `adbhub jobs` lists the
  runs next to the app actions.
- **No config for a device**: when declaroid reports the
  `no_config_for_device` error event, the panel shows a calm "No declaroid
  config for <device>" note with a hint (add a `devices/<name>.yaml` leaf whose
  `device:` matches it), disables Apply and enforce and shows no error banner;
  the CLI prints the same hint. The Declaroid tab stays visible for such
  devices (the hub does not parse the meta config up front).
- **Web UI**: the apply button is a split button. The main part is
  Apply; its menu has "Apply with enforce", which lists the exact packages in
  a confirmation dialog (and re-plans first when the plan is older than five
  minutes).
- **Row detail dialog**: clicking a row (or Enter/Space on it; the checkbox
  keeps toggling the selection) opens a dialog with the app's icon, label,
  package (copy button), status and source. It shows the provenance (store,
  repository or F-Droid repo, download URL, installed and locked version, the
  lock's sha256 or Play NAR hash, the Nix store path of the APK in the bundle,
  the config file the entry comes from), links (store page, repository,
  release; all open in a new tab), the device side from the app-info endpoint
  (version, install and update dates, installer, state, size) and contextual
  actions: Install / Update through the panel's own declaroid job
  (`--only ... --packages PKG`), Uninstall for config-marked and unconfigured
  apps through declaroid, and Open, Force stop, Clear cache, Enable/Disable,
  Clear data and Uninstall (apps the config keeps) as app-admin jobs. Every
  destructive one asks first inside the dialog; progress and result show in the
  dialog, and the plan is re-read afterwards. adbhub's own helper gets no
  action. Root modules and grants have their own, read-only variant. The data
  comes from `GET /api/devices/{id}/declaroid/app/{pkg}` (declaroid's
  `show --json` plus the APK in the bundle); an older declaroid without `show`
  leaves the provenance empty. The signing certificate is not shown: neither
  the lock nor declaroid knows it.
- **Icons**: a row whose app is not on the device gets its icon from the APK in
  the bundle, else the store (Google Play, the default F-Droid/IzzyOnDroid
  index), else what the config says: the app's own F-Droid repo (`fdroid_repo:`
  or the repo of the locked download) and, last, the avatar of the GitHub
  owner. These are cached.
- **Confirmations**: Install, Update, Remove and Apply list the apps with
  their icons, the store or version change, and checkboxes; the button count
  follows the ticked rows.
- **CLI**: `adbhub declaroid show <device> <package> [--json]` prints what the
  config and the lock file say about one package (same data as the dialog's
  provenance). `adbhub declaroid diff [device]` prints the changes and the enforce
  set; `adbhub declaroid apply [device] --enforce [-y]` prints the list and asks
  before removing exactly those apps. There is no declaroid view in the TUI
  (it has no app provisioning panel), so there is nothing to mirror there.
- **Devices**: exposes declaroid's view of attached devices alongside `adbhub`'s
  live ADB device inventory.
