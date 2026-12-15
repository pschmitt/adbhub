export interface VideoMeta {
  device_name: string;
  codec: string;
  width: number;
  height: number;
}

const FLAG_CONFIG = 1n << 63n;
const FLAG_KEYFRAME = 1n << 62n;
const PTS_MASK = (1n << 62n) - 1n;

function parseAvcCodecFromAnnexB(data: Uint8Array): string {
  // Find SPS NAL unit (type 7) in Annex-B byte stream and build avc1.PPCCLL
  for (let i = 0; i + 6 < data.length; i++) {
    let naluStart = -1;
    if (data[i] === 0 && data[i + 1] === 0 && data[i + 2] === 1) {
      naluStart = i + 3;
    } else if (
      data[i] === 0 &&
      data[i + 1] === 0 &&
      data[i + 2] === 0 &&
      data[i + 3] === 1
    ) {
      naluStart = i + 4;
    }
    if (naluStart !== -1 && naluStart + 3 < data.length && (data[naluStart] & 0x1f) === 7) {
      const profile = data[naluStart + 1].toString(16).padStart(2, "0");
      const compat = data[naluStart + 2].toString(16).padStart(2, "0");
      const level = data[naluStart + 3].toString(16).padStart(2, "0");
      return `avc1.${profile}${compat}${level}`;
    }
  }
  return "avc1.640028";
}

/**
 * WebCodecs H.264 Annex-B decoder for scrcpy raw video packets.
 * Each binary WebSocket message is `[pts_flags: 8B BE][size: 4B BE][payload]`.
 */
export class ScrcpyDecoder {
  private decoder: VideoDecoder | null = null;
  private configData: Uint8Array | null = null;
  private configuredCodec: string | null = null;
  private hasKeyframe = false;
  private canvas: HTMLCanvasElement;
  private ctx: CanvasRenderingContext2D;

  constructor(canvas: HTMLCanvasElement) {
    this.canvas = canvas;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("2D canvas context unavailable");
    this.ctx = ctx;
  }

  configure(meta: VideoMeta) {
    this.canvas.width = meta.width;
    this.canvas.height = meta.height;
    this.hasKeyframe = false;
    this.configuredCodec = null;

    if (!("VideoDecoder" in window)) {
      throw new Error("WebCodecs VideoDecoder is not supported in this browser");
    }

    this.decoder?.close();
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
      },
    });
  }

  private ensureConfigured(codec: string) {
    if (!this.decoder || this.configuredCodec === codec) return;
    this.decoder.configure({
      codec,
      optimizeForLatency: true,
    });
    this.configuredCodec = codec;
  }

  feedPacket(buffer: ArrayBuffer) {
    if (!this.decoder || buffer.byteLength < 12) return;
    const view = new DataView(buffer);
    const ptsFlags = view.getBigUint64(0, false);
    const payload = new Uint8Array(buffer, 12);

    const isConfig = (ptsFlags & FLAG_CONFIG) !== 0n;
    const isKey = (ptsFlags & FLAG_KEYFRAME) !== 0n;
    const pts = Number(ptsFlags & PTS_MASK);

    if (isConfig) {
      this.configData = new Uint8Array(payload);
      this.ensureConfigured(parseAvcCodecFromAnnexB(this.configData));
      return;
    }

    if (!this.hasKeyframe && !isKey) {
      return;
    }

    if (!this.configuredCodec) {
      this.ensureConfigured(parseAvcCodecFromAnnexB(payload));
    }

    let data: Uint8Array = payload;
    if (isKey && this.configData) {
      const merged = new Uint8Array(this.configData.length + payload.length);
      merged.set(this.configData, 0);
      merged.set(payload, this.configData.length);
      data = merged;
    }

    if (isKey) {
      this.hasKeyframe = true;
    }

    try {
      this.decoder.decode(
        new EncodedVideoChunk({
          type: isKey ? "key" : "delta",
          timestamp: pts,
          data,
        }),
      );
    } catch (err) {
      console.warn("dropping frame:", err);
    }
  }

  close() {
    if (this.decoder && this.decoder.state !== "closed") {
      this.decoder.close();
    }
    this.decoder = null;
  }
}
