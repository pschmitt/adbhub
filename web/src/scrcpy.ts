import { MseDecoder } from "./mse";

export interface VideoMeta {
  device_name: string;
  codec: string;
  width: number;
  height: number;
}

const FLAG_CONFIG = 1n << 63n;
const FLAG_KEYFRAME = 1n << 62n;
const PTS_MASK = (1n << 62n) - 1n;

/** Split an Annex-B H.264 byte stream into individual NAL units (without start codes). */
function splitAnnexBNalus(data: Uint8Array): Uint8Array[] {
  const nalus: Uint8Array[] = [];
  const starts: { pos: number; scLen: number }[] = [];

  for (let i = 0; i < data.length - 3; i++) {
    if (data[i] === 0 && data[i + 1] === 0) {
      if (data[i + 2] === 1) {
        starts.push({ pos: i, scLen: 3 });
        i += 2;
      } else if (i + 3 < data.length && data[i + 2] === 0 && data[i + 3] === 1) {
        starts.push({ pos: i, scLen: 4 });
        i += 3;
      }
    }
  }

  for (let i = 0; i < starts.length; i++) {
    const start = starts[i].pos + starts[i].scLen;
    const end = i + 1 < starts.length ? starts[i + 1].pos : data.length;
    if (end > start) {
      nalus.push(data.subarray(start, end));
    }
  }
  return nalus;
}

/** Build an ISO/IEC 14496-15 AVCDecoderConfigurationRecord (`avcC`) from SPS and PPS NALUs. */
function buildAvcC(
  sps: Uint8Array,
  pps: Uint8Array,
  overrideProfile?: number,
  overrideCompat?: number,
): { codec: string; description: Uint8Array } {
  const spsCopy = new Uint8Array(sps);
  if (overrideProfile !== undefined) spsCopy[1] = overrideProfile;
  if (overrideCompat !== undefined) spsCopy[2] = overrideCompat;

  const p = spsCopy[1];
  const c = spsCopy[2];
  const l = spsCopy[3];
  const profile = p.toString(16).padStart(2, "0");
  const compat = c.toString(16).padStart(2, "0");
  const level = l.toString(16).padStart(2, "0");
  const codec = `avc1.${profile}${compat}${level}`;

  const desc = new Uint8Array(11 + spsCopy.length + pps.length);
  let o = 0;
  desc[o++] = 1; // configurationVersion
  desc[o++] = p; // AVCProfileIndication
  desc[o++] = c; // profile_compatibility
  desc[o++] = l; // AVCLevelIndication
  desc[o++] = 0xff; // 4-byte NALU length prefix (lengthSizeMinusOne = 3)
  desc[o++] = 0xe1; // numOfSequenceParameterSets = 1
  desc[o++] = (spsCopy.length >> 8) & 0xff;
  desc[o++] = spsCopy.length & 0xff;
  desc.set(spsCopy, o);
  o += spsCopy.length;
  desc[o++] = 1; // numOfPictureParameterSets = 1
  desc[o++] = (pps.length >> 8) & 0xff;
  desc[o++] = pps.length & 0xff;
  desc.set(pps, o);

  return { codec, description: desc };
}

/** Re-encode NAL units into Annex-B (4-byte 00 00 00 01 start codes). */
function nalusToAnnexB(nalus: Uint8Array[]): Uint8Array {
  let total = 0;
  for (const n of nalus) total += 4 + n.length;
  const out = new Uint8Array(total);
  let offset = 0;
  for (const n of nalus) {
    out[offset++] = 0;
    out[offset++] = 0;
    out[offset++] = 0;
    out[offset++] = 1;
    out.set(n, offset);
    offset += n.length;
  }
  return out;
}

/** Convert Annex-B NAL units into 4-byte length-prefixed AVCC format for WebCodecs. */
function annexBToAvcc(nalus: Uint8Array[]): Uint8Array {
  let total = 0;
  for (const n of nalus) total += 4 + n.length;
  const out = new Uint8Array(total);
  const view = new DataView(out.buffer);
  let offset = 0;
  for (const n of nalus) {
    view.setUint32(offset, n.length, false);
    offset += 4;
    out.set(n, offset);
    offset += n.length;
  }
  return out;
}

/**
 * Universal WebCodecs H.264 decoder (AVCC mode with `avcC` description).
 * Works across Firefox (Linux/macOS/Windows), Chrome, and Android Chrome.
 */
export class ScrcpyDecoder {
  private decoder: VideoDecoder | null = null;
  private sps: Uint8Array | null = null;
  private pps: Uint8Array | null = null;
  private configured = false;
  private configuring = false;
  private useAnnexB = false;
  private hasKeyframe = false;
  private candidateIdx = 0;
  private lastKeyframe: { pts: number; nalus: Uint8Array[] } | null = null;
  private pending: Array<{ isKey: boolean; pts: number; nalus: Uint8Array[] }> = [];
  private canvas: HTMLCanvasElement;
  private ctx: CanvasRenderingContext2D;
  private onError?: (msg: string) => void;
  private lastFrameAt = 0;
  private lastPacketAt = 0;
  /** Arrival time of the packet being fed (or replayed: the replay's). */
  private arrivedAt = 0;
  private nerd = emptyNerdStats("WebCodecs");
  /** Arrival time of chunks in the decoder, by timestamp. */
  private arrivals = new Map<number, number>();
  /** The stream the decoder was set up for (codec and size). */
  private meta: VideoMeta | null = null;

  constructor(canvas: HTMLCanvasElement, onError?: (msg: string) => void) {
    this.canvas = canvas;
    this.onError = onError;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("2D canvas context unavailable");
    this.ctx = ctx;
  }

  configure(meta: VideoMeta) {
    // The same stream again (a viewer joined, a keyframe was requested): keep
    // the decoder. Resetting it here used to wait for SPS/PPS that the hub
    // had already sent, and the picture stayed black.
    const prev = this.meta;
    this.meta = { ...meta };
    if (
      prev &&
      prev.codec === meta.codec &&
      prev.width === meta.width &&
      prev.height === meta.height &&
      this.decoder &&
      this.decoder.state !== "closed"
    ) {
      return;
    }
    this.canvas.width = meta.width;
    this.canvas.height = meta.height;
    this.hasKeyframe = false;
    this.configured = false;
    this.configuring = false;
    this.useAnnexB = false;
    this.candidateIdx = 0;
    this.lastKeyframe = null;
    this.pending = [];

    if (!("VideoDecoder" in window)) {
      throw new Error("WebCodecs VideoDecoder is not supported in this browser");
    }

    this.createDecoder();
    // SPS/PPS seen before this (re)configuration still describe the stream
    // until the device sends new ones (handled in feedPacket).
    void this.configureFromSpsPps();
  }

  private createDecoder() {
    if (this.decoder && this.decoder.state !== "closed") {
      this.decoder.close();
    }
    this.decoder = new VideoDecoder({
      output: (frame: VideoFrame) => {
        if (
          this.canvas.width !== frame.displayWidth ||
          this.canvas.height !== frame.displayHeight
        ) {
          this.canvas.width = frame.displayWidth;
          this.canvas.height = frame.displayHeight;
        }
        this.ctx.drawImage(frame, 0, 0, this.canvas.width, this.canvas.height);
        const ts = frame.timestamp;
        frame.close();
        this.lastFrameAt = performance.now();
        this.nerd.decoded += 1;
        const arrived = this.arrivals.get(ts);
        if (arrived !== undefined) {
          this.arrivals.delete(ts);
          this.nerd.latencyMs += this.lastFrameAt - arrived;
          this.nerd.latencySamples += 1;
        }
      },
      error: (err) => {
        console.error("WebCodecs decode error:", err);
        this.nerd.dropped += 1;
        this.arrivals.clear();
        // The browser took the decoder back (Chrome does that to pages in
        // the background). The config was fine: rebuild the same one and
        // let the viewer ask for a keyframe.
        if (err.name === "QuotaExceededError" || /reclaim/i.test(err.message) || document.hidden) {
          this.restart();
          return;
        }
        // Automatically fall back to next decoder config candidate and replay last keyframe
        this.nerd.restarts += 1;
        this.configured = false;
        this.hasKeyframe = false;
        this.candidateIdx++;
        if (this.sps && this.pps && this.candidateIdx < 6) {
          if (this.lastKeyframe) {
            this.pending = [
              { isKey: true, pts: this.lastKeyframe.pts, nalus: this.lastKeyframe.nalus },
            ];
          }
          this.createDecoder();
          void this.configureFromSpsPps();
        } else {
          this.onError?.(`Decoder error: ${err.message}`);
        }
      },
    });
  }

  private async configureFromSpsPps() {
    if (!this.decoder || !this.sps || !this.pps || this.configuring || this.configured) {
      return;
    }
    this.configuring = true;
    const spsUsed = this.sps;
    const ppsUsed = this.pps;
    const exact = buildAvcC(this.sps, this.pps);
    // Older Qualcomm encoders (e.g. Snapdragon 660 / Mi Pad 4) emit Baseline with compat=0x80
    // (avc1.428032), which Firefox's WebCodecs rejects; Constrained Baseline (0x42 0xe0)
    // and Annex-B decode cleanly across both Firefox and Chrome.
    const constrained = buildAvcC(this.sps, this.pps, 0x42, 0xe0);
    const isQualcomm4280 = this.sps[1] === 0x42 && this.sps[2] === 0x80;

    const candidates: Array<{ cfg: VideoDecoderConfig; annexB: boolean }> = isQualcomm4280
      ? [
          {
            cfg: {
              codec: constrained.codec,
              description: constrained.description,
              optimizeForLatency: true,
            },
            annexB: false,
          },
          {
            cfg: {
              codec: constrained.codec,
              avc: { format: "annexb" },
              optimizeForLatency: true,
            } as VideoDecoderConfig,
            annexB: true,
          },
          {
            cfg: {
              codec: constrained.codec,
              avc: { format: "annexb" },
              hardwareAcceleration: "prefer-software",
            } as VideoDecoderConfig,
            annexB: true,
          },
          {
            cfg: {
              codec: constrained.codec,
              description: constrained.description,
              hardwareAcceleration: "prefer-software",
            },
            annexB: false,
          },
          {
            cfg: { codec: exact.codec, description: exact.description, optimizeForLatency: true },
            annexB: false,
          },
          {
            cfg: {
              codec: exact.codec,
              description: exact.description,
              hardwareAcceleration: "prefer-software",
            },
            annexB: false,
          },
        ]
      : [
          {
            cfg: { codec: exact.codec, description: exact.description, optimizeForLatency: true },
            annexB: false,
          },
          {
            cfg: {
              codec: exact.codec,
              avc: { format: "annexb" },
              optimizeForLatency: true,
            } as VideoDecoderConfig,
            annexB: true,
          },
          {
            cfg: {
              codec: exact.codec,
              description: exact.description,
              hardwareAcceleration: "prefer-software",
            },
            annexB: false,
          },
          {
            cfg: {
              codec: constrained.codec,
              description: constrained.description,
              hardwareAcceleration: "prefer-software",
            },
            annexB: false,
          },
          {
            cfg: {
              codec: constrained.codec,
              avc: { format: "annexb" },
              hardwareAcceleration: "prefer-software",
            } as VideoDecoderConfig,
            annexB: true,
          },
        ];

    try {
      for (let i = this.candidateIdx; i < candidates.length; i++) {
        const { cfg, annexB } = candidates[i];
        try {
          const res = await VideoDecoder.isConfigSupported(cfg);
          if (res.supported && this.decoder && this.decoder.state !== "closed") {
            this.candidateIdx = i;
            this.useAnnexB = annexB;
            this.decoder.configure(cfg);
            this.nerd.codec = cfg.codec;
            this.nerd.path = `WebCodecs, ${
              cfg.hardwareAcceleration === "prefer-software" ? "software" : "hardware preferred"
            }, ${annexB ? "Annex-B" : "AVCC"}`;
            this.configured = true;
            this.flushPending();
            return;
          }
        } catch {
          // Try next candidate
        }
      }
      this.onError?.(`Browser does not support H.264 codec ${exact.codec}`);
    } finally {
      this.configuring = false;
      // New SPS/PPS arrived while this was being set up: redo it with those.
      if (this.sps !== spsUsed || this.pps !== ppsUsed) {
        if (this.configured) {
          this.configured = false;
          this.hasKeyframe = false;
          this.createDecoder();
        }
        void this.configureFromSpsPps();
      }
    }
  }

  private flushPending() {
    const queue = this.pending;
    this.pending = [];
    for (const item of queue) {
      this.decodeNalus(item.isKey, item.pts, item.nalus);
    }
  }

  private decodeNalus(isKey: boolean, pts: number, nalus: Uint8Array[]) {
    if (!this.decoder || !this.configured || this.decoder.state !== "configured") return;
    if (!this.hasKeyframe && !isKey) {
      this.nerd.dropped += 1;
      return;
    }
    if (isKey) this.hasKeyframe = true;

    const data = this.useAnnexB
      ? nalusToAnnexB(isKey && this.sps && this.pps ? [this.sps, this.pps, ...nalus] : nalus)
      : annexBToAvcc(nalus);
    if (data.byteLength === 0) return;

    try {
      this.arrivals.set(pts, this.arrivedAt);
      if (this.arrivals.size > 120) {
        // Frames that never came out (dropped by the decoder): forget the oldest.
        const oldest = this.arrivals.keys().next().value;
        if (oldest !== undefined) this.arrivals.delete(oldest);
      }
      this.decoder.decode(
        new EncodedVideoChunk({
          type: isKey ? "key" : "delta",
          timestamp: pts,
          data,
        }),
      );
    } catch (err) {
      console.warn("dropping frame:", err);
      this.nerd.dropped += 1;
    }
  }

  /** When the last packet arrived and the last frame was drawn (performance.now()). */
  stats(): SinkStats {
    return {
      lastPacketAt: this.lastPacketAt,
      lastFrameAt: this.lastFrameAt,
      broken: !this.decoder || this.decoder.state === "closed",
    };
  }

  /**
   * Starts decoding afresh with the config that worked: from the next
   * SPS/PPS and keyframe, which the viewer requests (reset_video).
   */
  restart() {
    this.nerd.restarts += 1;
    this.arrivals.clear();
    if (!this.sps || !this.pps) return;
    this.configured = false;
    this.configuring = false;
    this.hasKeyframe = false;
    this.pending = [];
    this.createDecoder();
    void this.configureFromSpsPps();
  }

  nerdStats(): NerdStats {
    return {
      ...this.nerd,
      queue: this.decoder && this.decoder.state !== "closed" ? this.decoder.decodeQueueSize : 0,
    };
  }

  feedPacket(buffer: ArrayBuffer) {
    if (!this.decoder || buffer.byteLength < 12) return;
    this.lastPacketAt = performance.now();
    this.arrivedAt = this.lastPacketAt;
    this.nerd.packets += 1;
    this.nerd.bytes += buffer.byteLength - 12;
    const view = new DataView(buffer);
    const ptsFlags = view.getBigUint64(0, false);
    const payload = new Uint8Array(buffer, 12);

    const isConfig = (ptsFlags & FLAG_CONFIG) !== 0n;
    const isKey = (ptsFlags & FLAG_KEYFRAME) !== 0n;
    const pts = Number(ptsFlags & PTS_MASK);
    if (isKey && !isConfig) this.nerd.keyframes += 1;

    const nalus = splitAnnexBNalus(payload);
    if (nalus.length === 0) return;

    const mediaNalus: Uint8Array[] = [];
    let updatedParams = false;

    let changedParams = false;
    for (const n of nalus) {
      const naluType = n[0] & 0x1f;
      if (naluType === 7) {
        if (!this.sps || !sameBytes(this.sps, n)) {
          changedParams = true;
          this.sps = new Uint8Array(n);
        }
        updatedParams = true;
      } else if (naluType === 8) {
        if (!this.pps || !sameBytes(this.pps, n)) {
          changedParams = true;
          this.pps = new Uint8Array(n);
        }
        updatedParams = true;
      } else {
        mediaNalus.push(n);
      }
    }

    if (changedParams && (this.configured || this.configuring)) {
      // New parameters (rotation, encoder restart) for a decoder set up with
      // the old ones: start over with these.
      this.configured = false;
      this.hasKeyframe = false;
      this.pending = [];
      this.createDecoder();
    }
    if (updatedParams && this.sps && this.pps && !this.configured) {
      void this.configureFromSpsPps();
    }

    if (isConfig || mediaNalus.length === 0) {
      return;
    }

    if (isKey) {
      this.lastKeyframe = { pts, nalus: mediaNalus.map((n) => new Uint8Array(n)) };
    }

    if (!this.configured) {
      if (isKey) {
        this.pending = [{ isKey, pts, nalus: mediaNalus }];
      } else if (this.pending.length > 0 && this.pending.length < 30) {
        this.pending.push({ isKey, pts, nalus: mediaNalus });
      }
      return;
    }

    this.decodeNalus(isKey, pts, mediaNalus);
  }

  close() {
    if (this.decoder && this.decoder.state !== "closed") {
      this.decoder.close();
    }
    this.decoder = null;
    this.configured = false;
    this.pending = [];
  }
}

export interface SinkStats {
  lastPacketAt: number;
  lastFrameAt: number;
  /** The decoder is gone and needs a restart. */
  broken: boolean;
}

/** Cumulative counters for the "Stats for nerds" overlay. */
export interface NerdStats {
  /** Video bytes received (payload, without the 12-byte packet header). */
  bytes: number;
  packets: number;
  keyframes: number;
  /** Frames decoded and drawn. */
  decoded: number;
  /** Frames discarded or failed to decode. */
  dropped: number;
  /** Pending chunks in the decoder (0 where unknown). */
  queue: number;
  /** Sum of the time from packet arrival to frame output, in ms, over `latencySamples`. */
  latencyMs: number;
  latencySamples: number;
  /** Decoder rebuilds (restart() calls and fallbacks to another config). */
  restarts: number;
  /** The H.264 codec string the decoder was configured with ("" before). */
  codec: string;
  /** How the stream is decoded. */
  path: string;
}

export function emptyNerdStats(path: string): NerdStats {
  return {
    bytes: 0,
    packets: 0,
    keyframes: 0,
    decoded: 0,
    dropped: 0,
    queue: 0,
    latencyMs: 0,
    latencySamples: 0,
    restarts: 0,
    codec: "",
    path,
  };
}

const PROFILES: Record<number, string> = {
  0x42: "Baseline",
  0x4d: "Main",
  0x58: "Extended",
  0x64: "High",
  0x6e: "High 10",
  0x7a: "High 4:2:2",
  0xf4: "High 4:4:4",
};

/** "avc1.64002a" as "High, level 4.2". */
export function describeAvc(codec: string): string {
  const m = /^avc1\.([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(codec);
  if (!m) return "";
  const profile = PROFILES[parseInt(m[1], 16)] ?? `profile 0x${m[1]}`;
  const lvl = parseInt(m[3], 16);
  const level = lvl % 10 === 0 ? String(lvl / 10) : (lvl / 10).toFixed(1);
  return `${profile}, level ${level}`;
}

export interface VideoSink {
  configure(meta: VideoMeta): void;
  feedPacket(buffer: ArrayBuffer): void;
  stats(): SinkStats;
  /** Counters for the "Stats for nerds" overlay. */
  nerdStats(): NerdStats;
  /** Rebuild the decoder; the caller then asks the device for a keyframe. */
  restart(): void;
  close(): void;
}

/**
 * WebCodecs where the browser has `VideoDecoder`; otherwise (Firefox for
 * Android) the MSE fallback, which remuxes the stream into fragmented MP4.
 * `?decoder=mse` forces the fallback, for testing it on any browser.
 */
export function createDecoder(canvas: HTMLCanvasElement, onError?: (msg: string) => void): VideoSink {
  const forceMse = new URLSearchParams(window.location.search).get("decoder") === "mse";
  if ("VideoDecoder" in window && !forceMse) return new ScrcpyDecoder(canvas, onError);
  return new MseDecoder(canvas, onError);
}

function sameBytes(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}
