export interface VideoMeta {
  device_name: string;
  codec: string;
  width: number;
  height: number;
}

const FLAG_CONFIG = 1n << 63n;
const FLAG_KEYFRAME = 1n << 62n;
const PTS_MASK = (1n << 62n) - 1n;

/**
 * WebCodecs H.264 Annex-B decoder for scrcpy raw video packets.
 * Each binary WebSocket message is `[pts_flags: 8B BE][size: 4B BE][payload]`.
 */
export class ScrcpyDecoder {
  private decoder: VideoDecoder | null = null;
  private configData: Uint8Array | null = null;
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

    this.decoder.configure({
      codec: "avc1.640028",
      optimizeForLatency: true,
    });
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
      return;
    }

    if (!this.hasKeyframe && !isKey) {
      return;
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
