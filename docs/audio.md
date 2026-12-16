# Device audio

The Screen view (and remote apps) can play the device's sound in the browser.
It is **off by default**: with it off, adbhub starts the scrcpy-server with
`audio=false` and opens no audio socket, exactly as before.

## Web UI

Switch **Audio** on in the Screen view's menu (the `...` overflow menu, or
"Device audio" in the command palette). The choice is remembered per device in
the browser (`localStorage`, `adbhub.audio.<device>`) and applies to the Screen
view and to remote apps. Toggling restarts the stream, because the audio socket
is opened when the scrcpy-server starts.

While audio is on, a speaker button in the top-left corner of the stream mutes
and unmutes (muting only silences the page; the stream keeps running). It shows:

- a pulsing speaker, "Click to start the audio": the browser keeps the audio
  context paused until the page got a click or key press (after a reload with
  audio remembered as on). Click the button, or the picture, once.
- a crossed speaker, "Audio unavailable: ...", with the reason (also shown as a
  notice): the video keeps working.

## Requirements and limits

- **Android 11 or newer.** Older devices answer with "audio disabled"; the page
  says so.
- **Apps may block capture.** An app that opts out of audio capture (some
  games, DRM players, banking apps) plays silence; the device may report the
  capture as refused ("Audio unavailable").
- The sound is the device's output mix (`audio_source=output`), Opus at 48 kHz
  stereo. While it is forwarded, a device before Android 13 stops playing it
  locally.
- A browser needs WebCodecs `AudioDecoder` (current Chrome, Edge and Firefox)
  and Web Audio; without them the page says "audio unavailable" and shows
  the video as usual.
- The page keeps a jitter buffer of about 80 ms; if it falls more than 300 ms
  behind it drops frames to catch up, and after an underrun it restarts with a
  fresh cushion. Expect roughly 100-200 ms of delay, not lip-sync for video
  calls.
- A device has one stream: a second viewer takes it over (the first shows
  "Opened in another window"), and the audio setting of the viewer that started
  the stream applies. Audio is never mixed or shared between tabs.

## Protocol

The scrcpy-server (the version of the `scrcpy` in use) is started with
`audio=true audio_codec=opus audio_source=output`. It accepts the sockets in
the order video, audio, control; adbhub connects in that order. The audio socket
opens with a 4-byte codec id (`opus`; `0` means the device cannot capture audio,
`1` an encoder error: the video goes on and the page gets
`{"type":"audio_unavailable","reason":...}`), then packets with the video
framing: an 8-byte header (config flag and PTS in microseconds), a 4-byte size,
the payload. The Opus config packet is the `OpusHead` that WebCodecs takes as
the decoder description.

On the stream WebSocket (`/api/ws/scrcpy/<id>?audio=true`) the text messages
`{"type":"audio","codec":"opus","sample_rate":48000,"channels":2}` and
`audio_unavailable` are added. Only when `audio=true` is requested, every binary
message gets a leading tag byte (`0` video frame, `1` audio frame, then the
usual 12-byte header and payload); without it the binary messages are the plain
video frames.

## CLI and TUI

`adbhub scrcpy <device> --audio` forwards the sound; without `--audio` the
scrcpy window runs with `--no-audio` (scrcpy itself would forward it by
default). Arguments after `--` go to scrcpy as before and can still override
this. The launchers written by `adbhub desktop-entries` and the TUI's `v` key
keep the default, audio off.

The TUI's Screen pane cannot play audio: it draws in a terminal, which has no
audio output, and playing it on the machine running the TUI would need a local
Opus decoder and sound server of its own. For sound from the terminal, run
`adbhub scrcpy <device> --audio` (a real scrcpy window).
