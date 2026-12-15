# Repository guidelines

adbhub is a Rust (axum) ADB device hub with a Preact/TypeScript web UI in
`web/` and a small Android helper app in `helper/`.

## Web UI rules

- **Every menu entry has a leading icon.** This covers the overflow menu,
  context menus (app tiles, shell), pickers, the command palette and any
  new menu: an entry is an icon plus a label, never a bare label. Rows
  that hold a widget (segmented controls, switches) get an icon and a
  title like the other entries, not an uppercase caption.
- **On/off settings use the switch widget** (`Switch` in `App.tsx`, class
  `.switch`), not "On"/"Off" text pills.
- Reuse the existing pieces before adding new ones: `.menu-item`,
  `.menu-item-icon`, `.menu-row` with `.segmented .menu-seg`, `Picker`,
  `.menu-split` for an action with a toggle at its end.
- Menus that open at the pointer (context menus) render into
  `document.body` with a portal, so no ancestor offsets them.
- Long-running states on the stream use the centred overlay
  (`.stream-overlay`), not a small pill.

## Checks

- Web: `cd web && npm ci && npx tsc --noEmit -p . && npm run build`.
- Rust (needs `web/dist`): `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`, `cargo test`.
- Package: `nix build .#adbhub`.
- After a change in `helper/`, rebuild the committed APK with
  `nix run .#update-helper`; the `helper-up-to-date` check fails otherwise.
- Never run destructive commands (uninstall, clear data, disable) against
  real devices to test a change.
