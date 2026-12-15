// Fallback H.264 player for browsers without WebCodecs `VideoDecoder`
// (Firefox for Android): the scrcpy stream is remuxed into fragmented MP4 and
// played through Media Source Extensions in a <video> placed right under the
// viewer's canvas. The canvas stays transparent on top and keeps the stream's
// size, so input mapping works exactly as with WebCodecs. (Drawing the video
// onto the canvas instead gives black frames on Firefox for Android, which
// cannot read back hardware-decoded video.)
//
// Each frame becomes one fragment (moof + mdat). The SourceBuffer runs in
// `sequence` mode with a fixed frame duration: scrcpy only sends frames when
// the screen changes, and real timestamps would leave gaps that stall
// playback. Playback is kept at the live edge by seeking when it falls behind.

import { emptyNerdStats, type NerdStats, type VideoMeta } from "./scrcpy";

const FLAG_CONFIG = 1n << 63n;
const FLAG_KEYFRAME = 1n << 62n;

const TIMESCALE = 90_000;
const FRAME_DURATION = 1_500; // 1/60 s
/** Seek to the live edge when playback is further behind than this. */
const MAX_LAG_S = 0.25;
/** Keep this much media behind the playhead. */
const KEEP_BEHIND_S = 5;

// ------------------------------------------------------------------ fMP4 boxes

function u8(n: number): number[] {
  return [n & 0xff];
}
function u16(n: number): number[] {
  return [(n >> 8) & 0xff, n & 0xff];
}
function u32(n: number): number[] {
  return [(n >>> 24) & 0xff, (n >>> 16) & 0xff, (n >>> 8) & 0xff, n & 0xff];
}
function u64(n: number): number[] {
  const hi = Math.floor(n / 2 ** 32);
  return [...u32(hi), ...u32(n >>> 0)];
}
function str(s: string): number[] {
  return Array.from(s, (c) => c.charCodeAt(0));
}

function concat(parts: (Uint8Array | number[])[]): Uint8Array<ArrayBuffer> {
  let len = 0;
  for (const p of parts) len += p.length;
  const out = new Uint8Array(len);
  let o = 0;
  for (const p of parts) {
    out.set(p, o);
    o += p.length;
  }
  return out;
}

function box(type: string, ...payload: (Uint8Array | number[])[]): Uint8Array<ArrayBuffer> {
  const body = concat(payload);
  return concat([u32(body.length + 8), str(type), body]);
}

/** Version (1 byte) and flags (3 bytes) of a full box. */
function full(version: number, flags: number): number[] {
  return [version, (flags >> 16) & 0xff, (flags >> 8) & 0xff, flags & 0xff];
}

const MATRIX = [0x00010000, 0, 0, 0, 0x00010000, 0, 0, 0, 0x40000000].flatMap(u32);

function avcC(sps: Uint8Array, pps: Uint8Array): Uint8Array {
  return box(
    "avcC",
    [1, sps[1], sps[2], sps[3], 0xff, 0xe1],
    u16(sps.length),
    sps,
    [1],
    u16(pps.length),
    pps,
  );
}

export function initSegment(sps: Uint8Array, pps: Uint8Array, width: number, height: number): Uint8Array<ArrayBuffer> {
  const ftyp = box("ftyp", str("isom"), u32(0x200), str("isom"), str("iso2"), str("avc1"), str("mp41"));
  const mvhd = box(
    "mvhd",
    full(0, 0),
    u32(0),
    u32(0),
    u32(TIMESCALE),
    u32(0),
    u32(0x00010000),
    u16(0x0100),
    u16(0),
    u32(0),
    u32(0),
    MATRIX,
    new Array(24).fill(0),
    u32(2),
  );
  const tkhd = box(
    "tkhd",
    full(0, 3),
    u32(0),
    u32(0),
    u32(1),
    u32(0),
    u32(0),
    u32(0),
    u32(0),
    u16(0),
    u16(0),
    u16(0),
    u16(0),
    MATRIX,
    u32(width << 16),
    u32(height << 16),
  );
  const mdhd = box("mdhd", full(0, 0), u32(0), u32(0), u32(TIMESCALE), u32(0), u16(0x55c4), u16(0));
  const hdlr = box(
    "hdlr",
    full(0, 0),
    u32(0),
    str("vide"),
    u32(0),
    u32(0),
    u32(0),
    str("VideoHandler"),
    [0],
  );
  const vmhd = box("vmhd", full(0, 1), u16(0), u16(0), u16(0), u16(0));
  const dinf = box("dinf", box("dref", full(0, 0), u32(1), box("url ", full(0, 1))));
  const avc1 = box(
    "avc1",
    new Array(6).fill(0),
    u16(1),
    u16(0),
    u16(0),
    new Array(12).fill(0),
    u16(width),
    u16(height),
    u32(0x00480000),
    u32(0x00480000),
    u32(0),
    u16(1),
    new Array(32).fill(0),
    u16(0x0018),
    u16(0xffff),
    avcC(sps, pps),
  );
  const stbl = box(
    "stbl",
    box("stsd", full(0, 0), u32(1), avc1),
    box("stts", full(0, 0), u32(0)),
    box("stsc", full(0, 0), u32(0)),
    box("stsz", full(0, 0), u32(0), u32(0)),
    box("stco", full(0, 0), u32(0)),
  );
  const minf = box("minf", vmhd, dinf, stbl);
  const mdia = box("mdia", mdhd, hdlr, minf);
  const trak = box("trak", tkhd, mdia);
  const mvex = box("mvex", box("trex", full(0, 0), u32(1), u32(1), u32(0), u32(0), u32(0)));
  return concat([ftyp, box("moov", mvhd, trak, mvex)]);
}

export function mediaSegment(seq: number, decodeTime: number, isKey: boolean, data: Uint8Array): Uint8Array<ArrayBuffer> {
  // Key frames: sample_depends_on = 2 (no other); others: depends_on = 1, non-sync.
  const sampleFlags = isKey ? 0x02000000 : 0x01010000;
  const trunFlags = 0x000001 | 0x000100 | 0x000200 | 0x000400;
  const build = (dataOffset: number) =>
    box(
      "moof",
      box("mfhd", full(0, 0), u32(seq)),
      box(
        "traf",
        box("tfhd", full(0, 0x020000), u32(1)),
        box("tfdt", full(1, 0), u64(decodeTime)),
        box(
          "trun",
          full(0, trunFlags),
          u32(1),
          u32(dataOffset),
          u32(FRAME_DURATION),
          u32(data.length),
          u32(sampleFlags),
        ),
      ),
    );
  const moofLen = build(0).length;
  return concat([build(moofLen + 8), box("mdat", data)]);
}

// --------------------------------------------------------------- H.264 helpers

export function splitAnnexB(data: Uint8Array): Uint8Array[] {
  const starts: { pos: number; len: number }[] = [];
  for (let i = 0; i + 3 < data.length; i++) {
    if (data[i] === 0 && data[i + 1] === 0) {
      if (data[i + 2] === 1) {
        starts.push({ pos: i, len: 3 });
        i += 2;
      } else if (data[i + 2] === 0 && data[i + 3] === 1) {
        starts.push({ pos: i, len: 4 });
        i += 3;
      }
    }
  }
  const out: Uint8Array[] = [];
  for (let i = 0; i < starts.length; i++) {
    const s = starts[i].pos + starts[i].len;
    const e = i + 1 < starts.length ? starts[i + 1].pos : data.length;
    if (e > s) out.push(data.subarray(s, e));
  }
  return out;
}

export function toAvcc(nalus: Uint8Array[]): Uint8Array {
  return concat(nalus.flatMap((n) => [u32(n.length), n]));
}

function codecString(sps: Uint8Array): string {
  const hex = (n: number) => n.toString(16).padStart(2, "0");
  return `avc1.${hex(sps[1])}${hex(sps[2])}${hex(sps[3])}`;
}

function sameBytes(a: Uint8Array | null, b: Uint8Array): boolean {
  if (!a || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

// ---------------------------------------------------------------------- player

export function mseSupported(): boolean {
  return (
    typeof MediaSource !== "undefined" &&
    MediaSource.isTypeSupported('video/mp4; codecs="avc1.42E01E"')
  );
}

export class MseDecoder {
  private canvas: HTMLCanvasElement;
  private onError?: (msg: string) => void;
  private video: HTMLVideoElement;
  private mediaSource: MediaSource | null = null;
  private sourceBuffer: SourceBuffer | null = null;
  private queue: Uint8Array<ArrayBuffer>[] = [];
  private sps: Uint8Array | null = null;
  private pps: Uint8Array | null = null;
  private width = 0;
  private height = 0;
  private needKeyframe = true;
  private seq = 1;
  private decodeTime = 0;
  private closed = false;
  private lastPacketAt = 0;
  private lastFrameAt = 0;
  private lastTime = -1;
  private nerd = emptyNerdStats("MSE fallback (<video>)");
  /** Frames the <video> showed / dropped before the last pipeline reset. */
  private baseDecoded = 0;
  private baseDropped = 0;

  constructor(canvas: HTMLCanvasElement, onError?: (msg: string) => void) {
    this.canvas = canvas;
    this.onError = onError;
    const video = document.createElement("video");
    video.muted = true;
    video.playsInline = true;
    video.autoplay = true;
    video.className = "viewer-video";
    canvas.classList.add("over-video");
    // Same box as the canvas (both fill the stage, object-fit: contain).
    canvas.parentElement?.insertBefore(video, canvas);
    video.addEventListener("resize", () => {
      if (video.videoWidth > 0 && (canvas.width !== video.videoWidth || canvas.height !== video.videoHeight)) {
        canvas.width = video.videoWidth;
        canvas.height = video.videoHeight;
      }
    });
    this.video = video;
  }

  configure(meta: VideoMeta) {
    // The viewer shows errors thrown here as its status.
    if (!mseSupported()) {
      throw new Error("Neither WebCodecs nor Media Source Extensions (H.264) are supported in this browser");
    }
    this.width = meta.width;
    this.height = meta.height;
    this.canvas.width = meta.width;
    this.canvas.height = meta.height;
    this.reset();
  }

  /** Tears the media pipeline down; the next SPS/PPS and key frame start it again. */
  private reset() {
    this.collectQuality();
    this.sourceBuffer = null;
    this.queue = [];
    this.needKeyframe = true;
    this.seq = 1;
    this.decodeTime = 0;
    if (this.video.src) {
      URL.revokeObjectURL(this.video.src);
      this.video.removeAttribute("src");
      this.video.load();
    }
    this.mediaSource = null;
  }

  private start(sps: Uint8Array, pps: Uint8Array) {
    this.reset();
    const ms = new MediaSource();
    this.mediaSource = ms;
    const mime = `video/mp4; codecs="${codecString(sps)}"`;
    ms.addEventListener(
      "sourceopen",
      () => {
        if (this.mediaSource !== ms || this.closed) return;
        let sb: SourceBuffer;
        try {
          sb = ms.addSourceBuffer(MediaSource.isTypeSupported(mime) ? mime : 'video/mp4; codecs="avc1.42E01E"');
        } catch (err) {
          this.onError?.(`MSE: cannot play this stream (${String(err)})`);
          return;
        }
        sb.mode = "sequence";
        sb.addEventListener("updateend", () => this.pump());
        sb.addEventListener("error", () => this.onError?.("MSE: source buffer error"));
        this.sourceBuffer = sb;
        const w = this.width || 1920;
        const h = this.height || 1080;
        this.queue.unshift(initSegment(sps, pps, w, h));
        this.pump();
      },
      { once: true },
    );
    this.video.src = URL.createObjectURL(ms);
    void this.video.play().catch(() => {});
  }

  private pump() {
    const sb = this.sourceBuffer;
    if (!sb || sb.updating || this.closed) return;
    this.followLiveEdge();
    if (this.prune(sb)) return;
    const next = this.queue.shift();
    if (!next) return;
    try {
      sb.appendBuffer(next);
    } catch (err) {
      // QuotaExceeded or a closed buffer: start over at the next key frame.
      console.warn("MSE append failed:", err);
      if (this.sps && this.pps) this.start(this.sps, this.pps);
    }
  }

  /** Drops media long behind the playhead; true when a removal is running. */
  private prune(sb: SourceBuffer): boolean {
    const b = sb.buffered;
    if (b.length === 0) return false;
    const until = this.video.currentTime - KEEP_BEHIND_S;
    if (until - b.start(0) > KEEP_BEHIND_S) {
      try {
        sb.remove(b.start(0), until);
        return true;
      } catch {
        return false;
      }
    }
    return false;
  }

  private followLiveEdge() {
    const b = this.video.buffered;
    if (b.length === 0) return;
    const end = b.end(b.length - 1);
    if (end - this.video.currentTime > MAX_LAG_S) {
      this.video.currentTime = Math.max(b.start(b.length - 1), end - 0.02);
    }
    if (this.video.paused) void this.video.play().catch(() => {});
  }

  stats() {
    // A frame was shown when the playback position moved.
    if (this.video.currentTime !== this.lastTime) {
      this.lastTime = this.video.currentTime;
      if (this.lastTime > 0) this.lastFrameAt = performance.now();
    }
    return {
      lastPacketAt: this.lastPacketAt,
      lastFrameAt: this.lastFrameAt,
      broken: Boolean(this.video.error),
    };
  }

  /** Banks the <video> frame counters, which restart with each new source. */
  private collectQuality() {
    const q = this.video.getVideoPlaybackQuality?.();
    if (!q) return;
    this.baseDecoded += q.totalVideoFrames;
    this.baseDropped += q.droppedVideoFrames;
  }

  nerdStats(): NerdStats {
    const q = this.video.getVideoPlaybackQuality?.();
    return {
      ...this.nerd,
      decoded: this.baseDecoded + (q?.totalVideoFrames ?? 0),
      dropped: this.nerd.dropped + this.baseDropped + (q?.droppedVideoFrames ?? 0),
      queue: this.queue.length,
    };
  }

  /** Drops the pipeline; the next SPS/PPS (reset_video) rebuilds it. */
  restart() {
    this.nerd.restarts += 1;
    this.reset();
    this.sps = null;
    this.pps = null;
    this.lastTime = -1;
  }

  feedPacket(buffer: ArrayBuffer) {
    if (this.closed || buffer.byteLength < 12) return;
    this.lastPacketAt = performance.now();
    this.nerd.packets += 1;
    this.nerd.bytes += buffer.byteLength - 12;
    const view = new DataView(buffer);
    const ptsFlags = view.getBigUint64(0, false);
    const isConfig = (ptsFlags & FLAG_CONFIG) !== 0n;
    const isKey = (ptsFlags & FLAG_KEYFRAME) !== 0n;
    if (isKey && !isConfig) this.nerd.keyframes += 1;

    const nalus = splitAnnexB(new Uint8Array(buffer, 12));
    const media: Uint8Array[] = [];
    let sps: Uint8Array | null = null;
    let pps: Uint8Array | null = null;
    for (const n of nalus) {
      const type = n[0] & 0x1f;
      if (type === 7) sps = new Uint8Array(n);
      else if (type === 8) pps = new Uint8Array(n);
      else media.push(n);
    }

    // New stream parameters (start, rotation, resize): rebuild the pipeline.
    if (sps || pps) {
      const nextSps = sps ?? this.sps;
      const nextPps = pps ?? this.pps;
      const changed = (sps && !sameBytes(this.sps, sps)) || (pps && !sameBytes(this.pps, pps));
      this.sps = nextSps;
      this.pps = nextPps;
      if (nextSps) this.nerd.codec = codecString(nextSps);
      if (changed && nextSps && nextPps) this.start(nextSps, nextPps);
    }
    if (isConfig || media.length === 0 || !this.mediaSource) return;

    if (this.needKeyframe) {
      if (!isKey) return;
      this.needKeyframe = false;
    }
    this.queue.push(mediaSegment(this.seq++, this.decodeTime, isKey, toAvcc(media)));
    this.decodeTime += FRAME_DURATION;
    // A backlog means the browser cannot keep up: skip to the next key frame.
    if (this.queue.length > 120) {
      this.nerd.dropped += this.queue.length;
      this.queue = [];
      this.needKeyframe = true;
      return;
    }
    this.pump();
  }

  close() {
    this.closed = true;
    this.canvas.classList.remove("over-video");
    this.reset();
    this.video.remove();
  }
}
