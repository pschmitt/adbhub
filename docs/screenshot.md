# Screenshots

A smart screenshot of any device, from the web UI, the TUI and the CLI.

## Why two methods

`adb exec-out screencap -p` is fast, but returns a black frame for a window with
`FLAG_SECURE` (banking apps, password managers). scrcpy's display mirroring is not
subject to that. adbhub picks the method like this (mode `auto`, the default):

1. If `dumpsys window windows` lists a window with `SECURE` among its flags that is
   ready for display (`isReadyForDisplay()=true`), take the picture through scrcpy.
2. Otherwise `screencap`. When the result is black (the brightest sampled pixel has a
   luma of 16 or less), retry through scrcpy.

Forced modes: `screencap` and `scrcpy`. If scrcpy fails in `auto`, the (possibly black)
`screencap` is returned and the note says so.

The scrcpy path starts a short-lived scrcpy-server (own random `scid`, its own jar
path on the device, video only, no stay-awake), reads the config packet and the first
keyframe, decodes that H.264 frame in process and encodes a PNG. The server is stopped
right away, so a running web stream is not disturbed. Startup is limited to 8 s and
the wait for a frame to 5 s. There is no ffmpeg involved.

## CLI

```sh
adbhub screenshot [DEVICE] [-o FILE|-] [-s|--force-scrcpy | --screencap] [--copy] [--open] [-y]
```

- Without `-o` the image is drawn in the terminal (kitty graphics, also ghostty; the
  iTerm2 protocol, also WezTerm). Other terminals, and tmux/screen, get
  `./<device>-<yyyymmdd-HHMMSS>.png` instead and its path is printed.
  `ADBHUB_IMAGE_PROTOCOL=kitty|iterm2|none` overrides the detection (for tmux: set
  `allow-passthrough on` first).
- `-o FILE` writes the PNG; `-o -` writes it to stdout (refused on a terminal).
- `-s` / `--force-scrcpy`: always scrcpy; `--screencap`: always `screencap`.
  (`--scrcpy` is taken by the global option naming the scrcpy binary.)
- `--copy`: also put it on the clipboard (`wl-copy` under Wayland, else `xclip`).
- `--open`: open it in the default viewer (a temp file without `-o`).
- A status line on stderr names the method: `screenshot of p11 via scrcpy (secure
  window on screen)`.

On the hub the CLI calls the HTTP API; on a node it captures locally through the
relay with this host's adb and scrcpy (the version comes from `scrcpy --version`, the
jar from `SCRCPY_SERVER_PATH` or next to the `scrcpy` binary).

## API

`GET /api/devices/{id}/screenshot?mode=auto|screencap|scrcpy&full=1&max_side=N&format=png|jpeg`

- `mode`: default `auto`.
- `full=1`: the full-size PNG. Without it, a thumbnail (longest side 480 px) that is
  cached for a few seconds and answers `409` while the screen is off; the dashboard
  asks for `mode=screencap` so that polling never starts scrcpy.
- `max_side`, `format`: thumbnails only. The longest side (96 to 480, default 480) and the
  encoding (`png`, default, or `jpeg`); the dashboard asks for small JPEGs in
  [lite mode](lite-mode.md).
- Response headers: `X-Screenshot-Method` (`screencap` or `scrcpy`) and
  `X-Screenshot-Reason`.

## Web UI

Overflow menu, command palette and the stream's right-click menu: **Screenshot**
(also `Alt+Shift+S`, also while the stream has focus), a single action: `auto` mode
already uses scrcpy for secure windows and retries through it on a black capture. The
forced modes stay in the CLI flags and the API `mode=` parameter, for debugging. A dialog shows the picture with a note on the method, and offers
**Download PNG** (`<device>-<timestamp>.png`), **Copy** (image to the clipboard; needs
HTTPS or localhost) and **Retake via scrcpy**. Every step gives a toast; a scrcpy
capture names its reason.

## TUI

`P` in the device list or on the Info tab, and `F10` on any tab: the screenshot is
saved to `$XDG_PICTURES_DIR/adbhub/` (else `~/Pictures/adbhub/`) and the notice shows
the path and the method.

## Decoding and licenses

H.264 is decoded with the `openh264` crate (BSD-2-Clause) and its bundled Cisco
OpenH264 source (BSD-2-Clause), compiled into the binary (a C++ compiler is needed to
build; `nasm` speeds it up on x86). Cisco's patent grant covers only the binary builds
they distribute; building from source leaves H.264 patent licensing to the
distributor, as with any software H.264 decoder.
