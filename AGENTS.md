# Repository guidelines

adbhub is a Rust (axum) ADB device hub with a Preact/TypeScript web UI in
`web/` and a small Android helper app in `helper/`.

## Web UI rules

- **Every menu entry has a leading icon.** This covers the overflow menu,
  context menus (app tiles, shell), pickers, the command palette and any
  new menu: an entry is an icon plus a label, never a bare label. Rows
  that hold a widget (segmented controls, switches) get an icon and a
  title like the other entries, not an uppercase caption.
- **On/off settings use a switch**, not "On"/"Off" text pills: in menus
  `Switch` in `App.tsx` (class `.mswitch`), in the settings page the
  checkbox switch (`label.switch` in `components/settings.css`).
- All CSS is global: before adding a class, `rg` for it in `web/src` so
  it does not collide with an existing one (`.switch` once broke every
  settings toggle).
- Reuse the existing pieces before adding new ones: `.menu-item`,
  `.menu-item-icon`, `.menu-row` with `.segmented .menu-seg`, `Picker`,
  `.menu-split` for an action with a toggle at its end.
- Menus that open at the pointer (context menus) render into
  `document.body` with a portal, so no ancestor offsets them.
- **Every action gives visible feedback.** An action whose effect is not
  instantly visible (reconnect, resize, copy, device commands) reports
  through `web/src/toast.tsx`: `withToast` (busy spinner, then the
  outcome) or `toast`. Never fire a request and drop its result.
- Settings and actions look different: a setting is a switch or a
  segmented choice showing its current value; an action is a button or
  chip with a text label. Do not mix the two in one control group.
- Controls react to presses and popups ease in (see the motion rules at
  the end of `styles.css`); keep new animations short and honour
  `prefers-reduced-motion`.
- Long-running states on the stream use the centred overlay
  (`.stream-overlay`), not a small pill.

## Feature parity and completions

- **Every feature ships in the web UI and in the TUI.** A new device
  action, view or setting is not done until `adbhub tui` offers it too
  (and the CLI, where it fits a command). Do not land web-only or TUI-only
  features; if one side truly cannot support it, say why in the commit
  message and in `docs/`. Parity means the capability is reachable from
  both, not that they look alike: each keeps its own layout and idioms,
  and frontend-only presentation (CLI `--color`, the TUI's panes) needs no
  counterpart.
- **Shell completions are always complete and current.** Every subcommand,
  flag and flag value completes, and arguments that name something live
  (devices, apps/packages, nodes) complete dynamically from the hub or the
  node socket, with descriptions. Adding or renaming a command, flag or
  argument includes its completion in the same commit; a test covers each
  dynamic completer.

## Checks

- Web: `cd web && npm ci && npx tsc --noEmit -p . && npm run build`.
- Rust (needs `web/dist`): `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`, `cargo test`.
- Package: `nix build .#adbhub`.
- After a change in `helper/`, rebuild the committed APK with
  `nix run .#update-helper`; the `helper-up-to-date` check fails otherwise.
  It signs the APK with the permanent key, read from `rbw` (unlock it first);
  never commit an APK signed with another key, or every device has to
  uninstall its helper.
  The same command refreshes `helper/vibwatch.jar` and `helper/scrcpy-server`
  (checks `vibwatch-up-to-date`, `scrcpy-server-up-to-date`). Hosts use the
  committed jars, never the from-source builds (they need the x86_64-only
  Android SDK).
- Never run destructive commands (uninstall, clear data, disable) against
  real devices to test a change.
