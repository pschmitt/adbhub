/**
 * The device's sound in the browser: scrcpy's Opus packets (forwarded over
 * the stream WebSocket) decoded with WebCodecs `AudioDecoder` and played
 * through an AudioContext with a small jitter buffer.
 */

/** Audio frames are scheduled this far ahead of the clock (jitter buffer). */
const TARGET_LATENCY = 0.08;
/** More than this much queued: the page fell behind, drop frames to catch up. */
const MAX_LATENCY = 0.3;
/** Opus on Android: always 48 kHz stereo. */
const SAMPLE_RATE = 48000;
const CHANNELS = 2;

const FLAG_CONFIG = 1n << 63n;
const PTS_MASK = (1n << 62n) - 1n;

export type AudioState =
  /** Waiting for the device's codec message and the first packets. */
  | "starting"
  /** Decoding and playing. */
  | "playing"
  /** The browser holds the AudioContext until the page gets a click or key. */
  | "blocked"
  /** No sound; `reason` says why. */
  | "unavailable";

export interface AudioStatus {
  state: AudioState;
  muted: boolean;
  /** Playback volume of this browser, 0 to 1 (the device's own volume is separate). */
  volume?: number;
  reason?: string;
}

/** Why this browser cannot play the stream's audio, or null. */
export function audioUnsupported(): string | null {
  if (typeof AudioDecoder === "undefined" || typeof EncodedAudioChunk === "undefined") {
    return "this browser has no WebCodecs AudioDecoder";
  }
  if (typeof AudioContext === "undefined") return "this browser has no Web Audio";
  return null;
}

const key = (deviceId: string) => `adbhub.audio.${deviceId}`;

/** The remembered choice for a device (off by default). */
export function loadAudio(deviceId: string): boolean {
  try {
    return localStorage.getItem(key(deviceId)) === "true";
  } catch {
    return false;
  }
}

export function saveAudio(deviceId: string, on: boolean) {
  try {
    if (on) localStorage.setItem(key(deviceId), "true");
    else localStorage.removeItem(key(deviceId));
  } catch {
    /* storage unavailable: the choice lasts for this page only */
  }
}

const appKey = (deviceId: string, pkg: string) => `adbhub.audio.${deviceId}.${pkg}`;

/** A remote app's own choice (set when it is installed or on its page), or null: the device's. */
export function loadAppAudio(deviceId: string, pkg: string): boolean | null {
  try {
    const v = localStorage.getItem(appKey(deviceId, pkg));
    return v === null ? null : v === "true";
  } catch {
    return null;
  }
}

export function saveAppAudio(deviceId: string, pkg: string, on: boolean) {
  try {
    localStorage.setItem(appKey(deviceId, pkg), on ? "true" : "false");
  } catch {
    /* storage unavailable: the choice lasts for this page only */
  }
}

/** Whether a page streams sound: a remote app's own choice, else the device's. */
export function effectiveAudio(deviceId: string, pkg?: string): boolean {
  const own = pkg ? loadAppAudio(deviceId, pkg) : null;
  return own ?? loadAudio(deviceId);
}

/** Remembers the choice where `effectiveAudio` reads it: the app's, or the device's. */
export function saveEffectiveAudio(deviceId: string, pkg: string | undefined, on: boolean) {
  if (pkg) saveAppAudio(deviceId, pkg, on);
  else saveAudio(deviceId, on);
}

const volumeKey = (deviceId: string) => `adbhub.volume.${deviceId}`;

/** Keep a playback volume within 0 to 1 (anything else, such as NaN, is full volume). */
export function clampVolume(v: number): number {
  return Number.isFinite(v) ? Math.min(1, Math.max(0, v)) : 1;
}

/** The remembered playback volume of this browser for a device (default: full). */
export function loadVolume(deviceId: string): number {
  try {
    const raw = localStorage.getItem(volumeKey(deviceId));
    return raw === null ? 1 : clampVolume(Number(raw));
  } catch {
    return 1;
  }
}

export function saveVolume(deviceId: string, volume: number) {
  try {
    if (volume >= 1) localStorage.removeItem(volumeKey(deviceId));
    else localStorage.setItem(volumeKey(deviceId), String(clampVolume(volume)));
  } catch {
    /* storage unavailable: the choice lasts for this page only */
  }
}

/** A binary stream message of the audio kind, header and payload. */
export interface AudioFrame {
  config: boolean;
  /** Presentation time in microseconds. */
  pts: number;
  data: Uint8Array;
}

/** Parses `[8 bytes config<<63 | pts][4 bytes size][payload]`. */
export function parseAudioFrame(buf: ArrayBuffer): AudioFrame | null {
  if (buf.byteLength < 12) return null;
  const view = new DataView(buf);
  const flags = view.getBigUint64(0, false);
  const size = view.getUint32(8, false);
  if (buf.byteLength < 12 + size) return null;
  return {
    config: (flags & FLAG_CONFIG) !== 0n,
    pts: Number(flags & PTS_MASK),
    data: new Uint8Array(buf, 12, size),
  };
}

export class AudioPlayer {
  private ctx: AudioContext;
  private gain: GainNode;
  private decoder: AudioDecoder | null = null;
  private nextTime = 0;
  private muted = false;
  private volume = 1;
  private state: AudioState = "starting";
  private reason: string | undefined;
  private closed = false;
  private gestureHandler: (() => void) | null = null;

  constructor(
    private onChange: (s: AudioStatus) => void,
    volume = 1,
  ) {
    this.volume = clampVolume(volume);
    this.ctx = new AudioContext({ latencyHint: "interactive" });
    this.gain = this.ctx.createGain();
    this.gain.gain.value = this.volume;
    this.gain.connect(this.ctx.destination);
    this.ctx.onstatechange = () => this.syncState();
    void this.resume();
    this.syncState();
  }

  /** Resume the context (needs a user gesture in the page's history). */
  async resume(): Promise<void> {
    if (this.closed || this.running()) return;
    try {
      await this.ctx.resume();
    } catch {
      /* stays suspended */
    }
    this.syncState();
    // Still held back: the first click or key press frees it.
    if (!this.running() && !this.gestureHandler) {
      const go = () => void this.resume();
      this.gestureHandler = go;
      window.addEventListener("pointerdown", go, true);
      window.addEventListener("keydown", go, true);
    }
  }

  /** Read through a method: TypeScript narrows `ctx.state` across awaits. */
  private running(): boolean {
    return this.ctx.state === "running";
  }

  setMuted(muted: boolean) {
    this.muted = muted;
    this.gain.gain.value = muted ? 0 : this.volume;
    this.emit();
  }

  /** Playback volume of this browser, 0 to 1 (a GainNode: the device's volume is untouched). */
  setVolume(volume: number) {
    this.volume = clampVolume(volume);
    if (!this.muted) this.gain.gain.value = this.volume;
    this.emit();
  }

  getVolume(): number {
    return this.volume;
  }

  isMuted(): boolean {
    return this.muted;
  }

  /** The server said there is no sound on this device. */
  unavailable(reason: string) {
    this.state = "unavailable";
    this.reason = reason;
    this.emit();
  }

  /** A binary audio message of the stream (the tag byte already removed). */
  feed(buf: ArrayBuffer) {
    if (this.closed || this.state === "unavailable") return;
    const frame = parseAudioFrame(buf);
    if (!frame) return;
    if (frame.config) {
      this.configure(frame.data);
      return;
    }
    const dec = this.decoder;
    // Held back (no gesture yet) or still configuring: drop, stay live.
    if (!dec || dec.state !== "configured" || this.ctx.state !== "running") return;
    // A decoder that fell far behind would add delay: skip until it drains.
    if (dec.decodeQueueSize > 20) return;
    try {
      dec.decode(new EncodedAudioChunk({ type: "key", timestamp: frame.pts, data: frame.data }));
    } catch (err) {
      this.fail(`decoder error: ${err}`);
    }
  }

  private configure(description: Uint8Array) {
    this.decoder?.close();
    this.decoder = new AudioDecoder({
      output: (data) => this.play(data),
      error: (err) => this.fail(`decoder error: ${err.message}`),
    });
    // The config packet is the OpusHead the decoder takes as description.
    const config: AudioDecoderConfig = {
      codec: "opus",
      sampleRate: SAMPLE_RATE,
      numberOfChannels: CHANNELS,
      description: description.slice(),
    };
    try {
      this.decoder.configure(config);
    } catch (err) {
      this.fail(`cannot decode Opus: ${err}`);
    }
  }

  private play(data: AudioData) {
    try {
      if (this.closed || this.ctx.state !== "running") return;
      const frames = data.numberOfFrames;
      const channels = Math.min(data.numberOfChannels, CHANNELS);
      const buffer = this.ctx.createBuffer(channels, frames, data.sampleRate);
      const plane = new Float32Array(frames);
      for (let c = 0; c < channels; c++) {
        data.copyTo(plane, { planeIndex: c, format: "f32-planar" });
        buffer.copyToChannel(plane, c);
      }
      const now = this.ctx.currentTime;
      if (this.nextTime < now + 0.005) {
        // First frame, or an underrun: start again with a fresh cushion.
        this.nextTime = now + TARGET_LATENCY;
      } else if (this.nextTime > now + MAX_LATENCY) {
        return; // too far ahead: drop this frame to bring the delay back down
      }
      const src = this.ctx.createBufferSource();
      src.buffer = buffer;
      src.connect(this.gain);
      src.start(this.nextTime);
      this.nextTime += frames / data.sampleRate;
      if (this.state === "starting" || this.state === "blocked") {
        this.state = "playing";
        this.emit();
      }
    } finally {
      data.close();
    }
  }

  private fail(reason: string) {
    if (this.state === "unavailable") return;
    this.unavailable(reason);
  }

  private syncState() {
    if (this.closed || this.state === "unavailable") return;
    if (this.ctx.state === "running") {
      if (this.state === "blocked") this.state = "starting";
      if (this.gestureHandler) this.dropGestureHandler();
    } else if (this.ctx.state === "suspended") {
      this.state = "blocked";
    }
    this.emit();
  }

  private dropGestureHandler() {
    if (!this.gestureHandler) return;
    window.removeEventListener("pointerdown", this.gestureHandler, true);
    window.removeEventListener("keydown", this.gestureHandler, true);
    this.gestureHandler = null;
  }

  private emit() {
    if (this.closed) return;
    this.onChange({ state: this.state, muted: this.muted, volume: this.volume, reason: this.reason });
  }

  close() {
    this.closed = true;
    this.dropGestureHandler();
    try {
      this.decoder?.close();
    } catch {
      /* already closed */
    }
    this.decoder = null;
    this.ctx.onstatechange = null;
    void this.ctx.close().catch(() => {});
  }
}
