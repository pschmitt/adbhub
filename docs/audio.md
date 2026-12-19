# Device audio

The Screen view (and remote apps) can play the device's sound in the browser.
It is **off by default**: with it off, adbhub starts the scrcpy-server with
`audio=false` and opens no audio socket, exactly as before.

## Web UI

Switch **Audio** on in the Screen view's **Stream settings** dialog (overflow
menu, "Settings...", `Alt+Shift+O`, group "Sound & haptics"; or "Device audio" in
the command palette). The choice is remembered per device in the browser
(`localStorage`, `adbhub.audio.<device>`) and applies to the Screen view and to
remote apps. A remote app can have its own choice instead: the **Sound** switch
of its install screen ("Install as app") and the Audio switch on its own page
set `adbhub.audio.<device>.<package>`, which wins over the device's; off, the
app never asks the device for audio. Installing is web-only, so this has no TUI
or CLI counterpart. Changing it restarts the stream, because the audio socket is opened
when the scrcpy-server starts; the dialog stages such changes and applies them
together with one restart ("Apply and restart"). The same group has the playback
volume of this browser.

### Lite mode keeps audio off

While [lite mode](lite-mode.md) is on (by choice or by Auto), adbhub never asks
the device for audio, even when the per-device Audio switch is on: the dialog's
Audio row then says "Off in lite mode" and the speaker button in the stream shows
"Audio unavailable: off in lite mode". A second switch, **Use audio anyway in lite
mode**, overrides this for the current page session only (not remembered; it
restarts the stream like Audio does).

When lite mode turns on while audio is playing, the stream is not restarted: the
browser playback is muted at once (with a toast, and the speaker button reads
"Muted by lite mode"; unmuting it is allowed) and the next (re)connect of the
stream runs without audio. Vibration (where offered) stays allowed in lite mode: it
is a few bytes.

While audio is on, a speaker button in the top-left corner of the stream mutes
and unmutes (muting only silences the page; the stream keeps running). It shows:

Hover or focus the speaker for the **volume popover**: one row per volume, each
a mute toggle (the speaker icon), a slider and the value.

- **This browser**: the playback volume of this page (a Web Audio `GainNode` on
  the decoded sound; the device is not touched). It is remembered per device
  (`localStorage`, `adbhub.volume.<device>`, full volume by default). The mouse
  wheel over the speaker changes it in 5 % steps, and so does
  `Shift+Alt+↑` / `Shift+Alt+↓` while the stream has focus. Raising it unmutes.
- **Device**: the device's media level and mute. It changes what the phone's
  speaker does (and what is captured when the device mixes volume into the
  stream), not the browser's volume. `Alt+↓`, `Alt+↑` and `Alt+M` in the stream
  press the device's volume keys, see [Device actions](device-actions.md).

When the device is muted or at 0 the device's speaker turns red and a line below
says you hear nothing; its toggle unmutes.

On a remote app's own page (an installed app) the speaker is not over the
stream: it is a key in the floating button (and the bar), showing the same
states, and opens an **Audio** sheet with the same rows, plus *Play it here* or
*Turn on audio* when audio plays elsewhere or the stream runs without it.

Further states of the speaker:

- a **red muted speaker with a dot**, "Device is muted" (or "Device volume is 0"):
  the device's media stream is silent, so the browser gets silence too. The popover
  says so below the Device row, whose speaker unmutes. See
  [Device volume and mute](#device-volume-and-mute).

- a pulsing speaker, "Click to start the audio": the browser keeps the audio
  context paused until the page got a click or key press (after a reload with
  audio remembered as on). Click the button, or the picture, once.
- a crossed speaker, "Audio unavailable: ...", with the reason (also shown as a
  notice): the video keeps working.

## Device volume and mute

The popover's Device group shows the device's real media volume (`STREAM_MUSIC`):
the **Device level** slider (draggable, `7/15` or "muted"), `-`, `+` and a
Mute / Unmute button that follows the state. It is read while the speaker is
shown (every 8 s, every 2 s while the popover is open) and right after a volume key.
The hub reads it with `cmd media_session volume --stream 3 --get` and the mute flag
from `dumpsys audio`, sets the level with `cmd media_session volume --set` (and
mutes with the mute key, which only toggles), through `GET` / `POST
/api/devices/<id>/volume` (`{"level":N}` and/or `{"muted":bool}`). While audio is
forwarded Android reports the level of the capture route, which is what the browser hears.

On the CLI: `adbhub volume <device>` prints `7/15 (47%)` (and `, muted`);
`adbhub volume <device> 7`, `50%`, `+2`, `-1`, `mute` or `unmute` changes it. The TUI's
action menu has **Show volume** (`v`), and the volume and mute keys report the new level.

**Unmute for audio.** A muted device forwards silence, so when a stream starts with
audio (or audio is switched on) and the media stream is muted, adbhub unmutes it and
puts the mute back when the last audio stream of the device ends (like
keep-awake: the record is in `unmute.json` in the cache directory, a record left by a crash
is restored once the device is online). It never changes the level (a level of 0 stays;
the speaker shows the warning). The hub logs "unmuted media for audio streaming" and
"restored mute after audio streaming" at info. Turn it off per device with
`devices.<id>.unmute_for_audio = false` (NixOS:
`services.adbhub.devices.<id>.unmuteForAudio = false`, default on).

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
- Audio is for one window at a time, see [Shared viewing](#shared-viewing-and-the-audio-owner).

## Shared viewing and the audio owner

A device runs one scrcpy session, and every window (tab, browser, PWA) that
opens the Screen view of that device **shares** it: the hub reads the session
once and fans the video out to all of them, and all of them can control the
device (touch, keys, clipboard). The overlay shows "2 viewers" when the stream
is shared. The session stops when the last window leaves. A window that asks for
another app or the other kind of display (a remote app's virtual display, the
physical screen) is a different stream: it replaces the running one, and the
other windows show "Opened in another window" (Reconnect takes it back).

- **Joining** never restarts the stream: a new window gets the codec config
  and a keyframe (the hub asks the device for one) and shows the picture within
  a moment. It runs with the settings of the running session.
- **Changing a setting** in a window (audio, orientation, keep awake, display
  size; all in the Stream settings dialog) restarts the shared session with the new settings for everybody; the
  other windows toast "settings changed by another viewer" and pick the
  stream up again by themselves. A plain reconnect or a page reload is not a
  change: it joins.
- A slow window (a bad connection, a throttled background tab) does not slow
  the others: its queue is bounded, it drops video up to the next keyframe and
  the hub asks the device for a fresh one.

Exactly **one window plays the audio**, the audio owner, and the hub sends
audio to that window only (no bandwidth for the others):

- The owner is the window that started the session with audio, or that turned
  audio on (the Audio switch restarts the session with audio, see above). A
  window that joins never takes the audio away.
- Every other window shows a **Take over audio** button (speaker icon and
  label, top left of the stream; also in the overflow menu and the command
  palette). A click makes that window the owner: it starts playing, the previous
  owner is told and shows "Audio playing in another window" with its own
  button.
- When the owner leaves, nobody owns the audio (the session keeps running);
  the remaining windows show **Take over audio**.
- If the session runs without audio, a window with Audio switched on shows
  **Turn on audio**, which restarts the session with audio and makes that
  window the owner. Switching Audio off in any window restarts the session
  without audio for everybody (the device captures nothing then).

The TUI's Screen pane and `adbhub scrcpy` have their own scrcpy sessions on the
device (each with its own `scid`, see [TUI](cli.md#tui)); they neither kick nor
join the shared web stream. Do not run more than the device's encoder allows:
a device that cannot run two encoders at once makes one of them fail to start.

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

On the stream WebSocket (`/api/ws/scrcpy/<id>`) the text messages
`{"type":"audio","codec":"opus","sample_rate":48000,"channels":2}` (to the
audio owner, when it starts playing) and `audio_unavailable` (to everybody) are
added. When the page asks for `audio=true` or `tagged=true`, every binary
message gets a leading tag byte (`0` video frame, `1` audio frame, then the
usual 12-byte header and payload); without either the binary messages are the
plain video frames. The web UI always sends `tagged=true`, so a window can be
given the audio later.

Shared viewing adds, server to page: `{"type":"audio_owner","session_audio":
bool,"owner":bool}` (sent on joining and whenever ownership changes),
`{"type":"viewers","count":n}` and `{"type":"restarting","reason":...}`. Page
to server: `{"type":"take_audio"}`, and `{"type":"reset_video"}` (that window
lost its decoder: it gets the config and the next keyframe again). The query
parameter `restart=true` marks a connect that changes a setting: if the
session-level settings (max size, bitrate, fps, orientation, keep awake,
audio, virtual display size) differ from the running session's, the session
restarts for every window; without it a connect always joins. Control events
(touch, keys, clipboard) from every window go to the one control socket.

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

Vibrations follow the audio owner too, see [Device vibration](vibration.md#who-gets-the-vibrations).

## Keep awake

The Screen view's "Keep screen awake" switch (Stream settings, group "Device") keeps the device on while a
stream runs. adbhub owns this, not scrcpy (it always starts the server with
`stay_awake=false`): scrcpy restores "the original" `stay_on_while_plugged_in`
on exit, but a server that starts while another session's value is still in
place reads that value as the original, and the device stayed on forever.

- The first keep-awake session of a device reads its
  `stay_on_while_plugged_in`, saves it **once** in `keepawake.json` in the
  cache directory (`cache_dir`) and sets `7` (AC, USB and wireless). Further
  sessions, and restarts, do not touch the record, so adbhub never saves its
  own value as the original.
- When the last keep-awake session of the device ends, whatever the reason,
  the saved value is put back (`settings delete` if it was unset) and the
  record is deleted.
- A record nobody holds (adbhub crashed, or the device was offline when the
  session ended) is restored as soon as the device is online: when the daemon
  starts and every 30 seconds after.
- A TV defaults to keep awake off (the switch is remembered separately for TVs
  in the browser); everything else to on.
- A browser tab that stays hidden for 2 minutes drops its stream and
  reconnects when shown again. The last viewer leaving ends the session and so
  releases keep-awake.
- The device information dialog shows "Kept awake: by adbhub" while a session
  holds the device. The TUI's Screen pane uses its own embedded scrcpy
  session and has no keep-awake switch; there is no CLI counterpart.
