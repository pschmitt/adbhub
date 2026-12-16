import { useEffect, useRef, useState } from "preact/hooks";
import { describeAvc, NerdStats, VideoMeta, VideoSink } from "../scrcpy";

export const STATS_KEY = "adbhub.statsForNerds";

export function loadStatsForNerds(): boolean {
  return localStorage.getItem(STATS_KEY) === "true";
}

export function saveStatsForNerds(on: boolean) {
  localStorage.setItem(STATS_KEY, on ? "true" : "false");
}

interface Props {
  /** The live decoder of the current connection (null between connections). */
  decoder: () => VideoSink | null;
  canvas: () => HTMLCanvasElement | null;
  meta: VideoMeta | null;
  /** Video encoder reported by scrcpy-server (null while unknown). */
  encoder: string | null;
  virtual: boolean;
  /** The device's ADB transport ("usb", "tcp", ...), when known. */
  transport?: string | null;
  requestedFps: number;
  requestedBitrate: number;
  /** The stream was requested with lite mode's reduced settings. */
  lite?: boolean;
  /** performance.now() when this connection started. */
  startedAt: () => number;
}

interface Sample {
  at: number;
  dec: VideoSink;
  s: NerdStats;
}

type Row = [label: string, value: string];

function uptime(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  return h > 0 ? `${h}h ${m}m ${sec}s` : m > 0 ? `${m}m ${sec}s` : `${sec}s`;
}

/** Monospace panel in the stream's top-left corner, refreshed about once a second. */
export function StatsForNerds(props: Props) {
  const [rows, setRows] = useState<Row[]>([]);
  const prev = useRef<Sample | null>(null);
  const propsRef = useRef(props);
  propsRef.current = props;

  useEffect(() => {
    const tick = () => {
      const p = propsRef.current;
      const dec = p.decoder();
      const canvas = p.canvas();
      const now = performance.now();
      const s = dec?.nerdStats() ?? null;
      let fps = 0;
      let mbit = 0;
      let latency = NaN;
      const last = prev.current;
      if (dec && s && last && last.dec === dec && now > last.at) {
        const dt = (now - last.at) / 1000;
        fps = Math.max(0, s.decoded - last.s.decoded) / dt;
        mbit = (Math.max(0, s.bytes - last.s.bytes) * 8) / dt / 1e6;
        const n = s.latencySamples - last.s.latencySamples;
        if (n > 0) latency = (s.latencyMs - last.s.latencyMs) / n;
      }
      prev.current = dec && s ? { at: now, dec, s } : null;

      const out: Row[] = [];
      const m = p.meta;
      let rendered = "";
      if (canvas && canvas.width > 0 && canvas.height > 0) {
        const box = canvas.getBoundingClientRect();
        // The picture is fitted into the canvas box (object-fit: contain).
        const fit = Math.min(box.width / canvas.width, box.height / canvas.height);
        const dpr = window.devicePixelRatio || 1;
        rendered = `${Math.round(canvas.width * fit * dpr)}×${Math.round(canvas.height * fit * dpr)}`;
      }
      out.push([
        "Stream",
        `${m ? `${m.width}×${m.height}` : "?"}${rendered ? ` → ${rendered} px` : ""} (${
          p.virtual ? "virtual" : "physical"
        } display)`,
      ]);
      if (p.lite) out.push(["Lite mode", "reduced size, bitrate and fps"]);
      out.push(["FPS", `${fps.toFixed(1)} / ${p.requestedFps} max`]);
      out.push([
        "Bitrate",
        `${mbit.toFixed(2)} Mbit/s / ${(p.requestedBitrate / 1e6).toFixed(0)} Mbit/s req.`,
      ]);
      const desc = s ? describeAvc(s.codec) : "";
      out.push(["Codec", s?.codec ? `${s.codec}${desc ? ` (${desc})` : ""}` : "?"]);
      out.push(["Decoder", s?.path ?? "?"]);
      out.push(["Encoder", p.encoder ?? "unknown"]);
      if (s) {
        out.push(["Frames", `${s.decoded} decoded, ${s.dropped} dropped, queue ${s.queue}`]);
        out.push(["Keyframes", `${s.keyframes} (${s.packets} packets)`]);
        out.push(["Restarts", String(s.restarts)]);
      }
      out.push(["Latency", Number.isNaN(latency) ? "n/a" : `${latency.toFixed(1)} ms decode+draw`]);
      out.push([
        "Transport",
        `${p.transport ? p.transport.toUpperCase() : "?"}, up ${uptime(now - p.startedAt())}`,
      ]);
      setRows(out);
    };
    tick();
    const timer = window.setInterval(tick, 1000);
    return () => window.clearInterval(timer);
  }, []);

  return (
    <div class="nerd-stats" aria-hidden="true">
      {rows.map(([label, value]) => (
        <div key={label} class="nerd-row">
          <span class="nerd-label">{label}</span>
          <span class="nerd-value">{value}</span>
        </div>
      ))}
    </div>
  );
}
