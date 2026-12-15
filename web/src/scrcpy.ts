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
  const p = overrideProfile ?? sps[1];
  const c = overrideCompat ?? sps[2];
  const l = sps[3];
  const profile = p.toString(16).padStart(2, "0");
  const compat = c.toString(16).padStart(2, "0");
  const level = l.toString(16).padStart(2, "0");
  const codec = `avc1.${profile}${compat}${level}`;

  const desc = new Uint8Array(11 + sps.length + pps.length);
  let o = 0;
  desc[o++] = 1; // configurationVersion
  desc[o++] = p; // AVCProfileIndication
  desc[o++] = c; // profile_compatibility
  desc[o++] = l; // AVCLevelIndication
  desc[o++] = 0xff; // 4-byte NALU length prefix (lengthSizeMinusOne = 3)
  desc[o++] = 0xe1; // numOfSequenceParameterSets = 1
  desc[o++] = (sps.length >> 8) & 0xff;
  desc[o++] = sps.length & 0xff;
  desc.set(sps, o);
  o += sps.length;
  desc[o++] = 1; // numOfPictureParameterSets = 1
  desc[o++] = (pps.length >> 8) & 0xff;
  desc[o++] = pps.length & 0xff;
  desc.set(pps, o);

  return { codec, description: desc };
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
  private hasKeyframe = false;
  private candidateIdx = 0;
  private pending: Array<{ isKey: boolean; pts: number; nalus: Uint8Array[] }> = [];
  private canvas: HTMLCanvasElement;
  private ctx: CanvasRenderingContext2D;
  private onError?: (msg: string) => void;

  constructor(canvas: HTMLCanvasElement, onError?: (msg: string) => void) {
    this.canvas = canvas;
    this.onError = onError;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("2D canvas context unavailable");
    this.ctx = ctx;
  }

  configure(meta: VideoMeta) {
    this.canvas.width = meta.width;
    this.canvas.height = meta.height;
    this.hasKeyframe = false;
    this.configured = false;
    this.configuring = false;
    this.candidateIdx = 0;
    this.pending = [];

    if (!("VideoDecoder" in window)) {
      throw new Error("WebCodecs VideoDecoder is not supported in this browser");
    }

    this.createDecoder();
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
        frame.close();
      },
      error: (err) => {
        console.error("WebCodecs decode error:", err);
        // Automatically fall back to next decoder config candidate (e.g. Constrained Baseline / software decode)
        this.configured = false;
        this.hasKeyframe = false;
        this.candidateIdx++;
        if (this.sps && this.pps && this.candidateIdx < 6) {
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
    const exact = buildAvcC(this.sps, this.pps);
    // Older Qualcomm encoders (e.g. Snapdragon 660 / Mi Pad 4) emit Baseline with compat=0x80
    // (avc1.428032), which Firefox's WebCodecs parser rejects; Constrained Baseline (0x42 0xe0)
    // and High (0x64 0x00) decode the exact same bitstream cleanly.
    const constrained = buildAvcC(this.sps, this.pps, 0x42, 0xe0);
    const high = buildAvcC(this.sps, this.pps, 0x64, 0x00);

    const candidates: VideoDecoderConfig[] = [
      { codec: exact.codec, description: exact.description, optimizeForLatency: true },
      { codec: constrained.codec, description: constrained.description, optimizeForLatency: true },
      {
        codec: constrained.codec,
        description: constrained.description,
        hardwareAcceleration: "prefer-software",
        optimizeForLatency: true,
      },
      { codec: high.codec, description: high.description, optimizeForLatency: true },
      {
        codec: high.codec,
        description: high.description,
        hardwareAcceleration: "prefer-software",
      },
      {
        codec: exact.codec,
        description: exact.description,
        hardwareAcceleration: "prefer-software",
      },
    ];

    try {
      for (let i = this.candidateIdx; i < candidates.length; i++) {
        const cfg = candidates[i];
        try {
          const res = await VideoDecoder.isConfigSupported(cfg);
          if (res.supported && this.decoder && this.decoder.state !== "closed") {
            this.candidateIdx = i;
            this.decoder.configure(cfg);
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
    if (!this.hasKeyframe && !isKey) return;
    if (isKey) this.hasKeyframe = true;

    const avcc = annexBToAvcc(nalus);
    if (avcc.byteLength === 0) return;

    try {
      this.decoder.decode(
        new EncodedVideoChunk({
          type: isKey ? "key" : "delta",
          timestamp: pts,
          data: avcc,
        }),
      );
    } catch (err) {
      console.warn("dropping frame:", err);
    }
  }

  feedPacket(buffer: ArrayBuffer) {
    if (!this.decoder || buffer.byteLength < 12) return;
    const view = new DataView(buffer);
    const ptsFlags = view.getBigUint64(0, false);
    const payload = new Uint8Array(buffer, 12);

    const isConfig = (ptsFlags & FLAG_CONFIG) !== 0n;
    const isKey = (ptsFlags & FLAG_KEYFRAME) !== 0n;
    const pts = Number(ptsFlags & PTS_MASK);

    const nalus = splitAnnexBNalus(payload);
    if (nalus.length === 0) return;

    const mediaNalus: Uint8Array[] = [];
    let updatedParams = false;

    for (const n of nalus) {
      const naluType = n[0] & 0x1f;
      if (naluType === 7) {
        this.sps = new Uint8Array(n);
        updatedParams = true;
      } else if (naluType === 8) {
        this.pps = new Uint8Array(n);
        updatedParams = true;
      } else {
        mediaNalus.push(n);
      }
    }

    if (updatedParams && this.sps && this.pps && !this.configured) {
      void this.configureFromSpsPps();
    }

    if (isConfig || mediaNalus.length === 0) {
      return;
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
