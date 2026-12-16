# Lite mode

On a phone over mobile data the web UI is too heavy: 60 fps animations, an 8 Mbit/s
stream and a dashboard that pulls a new PNG per device every 10 seconds. Lite mode
notices a slow, metered or flaky connection and trims all of that. It is **web only**:
the TUI and the CLI run in a terminal on a host, where animations, a stream and
browser-side polling do not exist, so there is nothing to lighten.

## Turning it on

Setting: **Auto** (default), **On** or **Off**, kept per browser (`adbhub.liteMode` in
localStorage). The overflow menu (`⋮`) has a "Lite mode" row that shows the current
state ("Auto · on: cellular") and cycles Auto, On, Off on a click. The same choice is in
the **Stream settings** dialog (group "Connection", with the reason and a button for the
live signals), on an installed remote app's page (which has no overflow menu) as a
leaf button in the floating button's panel and in the bottom dock (same cycle; pressed
while lite mode is effectively on), in the command palette (`Ctrl+K`, "Lite mode: ...") and in the dialog
behind the leaf badge. While lite mode is
active the header shows a leaf badge with a tooltip naming the reason ("Lite mode:
cellular"); clicking it opens the dialog with the mode and the live signals.

## What Auto looks at

The first signal that applies turns lite mode on; the decision lives in `decide()` in
`web/src/connection.ts`.

| Signal | Source | Lite when |
| --- | --- | --- |
| Cellular | Network Information API `type` | `cellular` |
| Data saver | Network Information API `saveData` | on |
| Reduced data | `prefers-reduced-data` media query | `reduce` |
| Slow network | Network Information API `effectiveType` | `slow-2g`, `2g`, `3g` |
| Low bandwidth | Network Information API `downlink` | below 1.5 Mbit/s |
| Slow responses | measured: `GET /api/health` round trip | median of the last 5 at or above 600 ms; back to normal below 300 ms |
| Unstable stream | the screen stream had to recover | 3 recoveries within 2 minutes |

The Network Information API exists in Chrome and Android PWAs; Firefox and Safari do
not have it, so there only the measured signals and `prefers-reduced-data` apply. The
round trip is measured every 20 s (every 60 s in lite mode, never while the tab is
hidden); the first request is not counted, since it pays for the connection setup. The
two thresholds for the round trip give hysteresis, so the mode does not flap on a link
near the limit. A failed or timed-out ping counts as 5 s.

`prefers-reduced-motion` is honoured by the stylesheet on its own (animations off); it
says nothing about bandwidth, so it does not turn on the rest of lite mode.

## What it changes

All of it is mapped in one place, `policy()` in `connection.ts`, and `web/src/lite.css`.

- **Motion and blur:** `html.lite` removes animations and transitions (spinners keep
  turning), drops `backdrop-filter` (translucent panels become solid) and the large
  shadows.
- **Screen stream:** requested with `max_size` 1024, 2 Mbit/s and 30 fps instead of
  1920 / 8 Mbit/s / 60. This applies when a stream connects; a mode change does not
  restart a running stream. Stats for nerds shows a "Lite mode" row.
- **Audio is off:** while lite mode is on the stream is never asked for audio, whatever
  the per-device Audio switch says (the Stream settings dialog shows "Off in lite mode").
  **Use audio anyway in lite mode** there overrides it for the page session. Turning lite
  mode on during a stream with audio mutes the browser playback at once and drops the
  audio at the next (re)connect, like the other stream settings; see
  [audio](audio.md#lite-mode-keeps-audio-off). Vibration is not affected (tiny data).
- **Dashboard:** device thumbnails are 240 px JPEGs (see below) refreshed every 60 s
  (10 s normally); battery and screen state every 2 min (30 s); the notification card
  every 2 min (30 s).
- **Elsewhere:** the cluster list refreshes every 30 s (10 s), the do-not-disturb state
  every 60 s (20 s), the lock-screen check of a stream every 30 s (10 s), and the logcat
  view keeps at most 5000 rows (20000). App and notification icons are lazy-loaded in
  every mode.

## Server support

`GET /api/devices/{id}/screenshot` (thumbnails, not `full=1`) takes two optional
parameters: `max_side` (longest side in pixels, 96 to 480, default 480) and `format`
(`png`, the default, or `jpeg`). Invalid formats answer 400. The dashboard sends
`max_side=240&format=jpeg` in lite mode, which is a fraction of the size of the default
PNG. The CLI and the TUI use the full-size path and are unchanged.
