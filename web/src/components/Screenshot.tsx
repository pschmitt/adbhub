import { useEffect, useRef, useState } from "preact/hooks";
import { done, toast, withToast } from "../toast";

export type ShotMode = "auto" | "screencap" | "scrcpy";

interface Shot {
  blob: Blob;
  url: string;
  method: string;
  reason: string;
  width: number;
  height: number;
}

interface Props {
  deviceId: string;
  deviceLabel: string;
  /** How the first capture is taken (the dialog can retake via scrcpy). */
  mode?: ShotMode;
  onClose: () => void;
}

const SVG = {
  width: 16,
  height: 16,
  viewBox: "0 0 24 24",
  fill: "none",
  stroke: "currentColor",
  "stroke-width": 2,
  "stroke-linecap": "round" as const,
  "stroke-linejoin": "round" as const,
};

/** `<device>-<yyyymmdd-hhmmss>.png`, local time. */
export function shotFileName(deviceId: string, at = new Date()): string {
  const p = (n: number) => String(n).padStart(2, "0");
  const stamp = `${at.getFullYear()}${p(at.getMonth() + 1)}${p(at.getDate())}-${p(at.getHours())}${p(at.getMinutes())}${p(at.getSeconds())}`;
  return `${deviceId.replace(/[^A-Za-z0-9._-]/g, "_")}-${stamp}.png`;
}

/** The note under the picture: how it was taken and why. */
export function shotNote(method: string, reason: string): string {
  return reason ? `via ${method} (${reason})` : `via ${method}`;
}

async function fetchShot(deviceId: string, mode: ShotMode): Promise<Shot> {
  const res = await fetch(`/api/devices/${encodeURIComponent(deviceId)}/screenshot?mode=${mode}&full=1`);
  if (!res.ok) {
    const data = (await res.json().catch(() => ({}))) as { error?: string };
    throw new Error(data.error || `Screenshot failed (HTTP ${res.status})`);
  }
  const blob = await res.blob();
  const url = URL.createObjectURL(blob);
  const size = await new Promise<{ w: number; h: number }>((resolve) => {
    const img = new Image();
    img.onload = () => resolve({ w: img.naturalWidth, h: img.naturalHeight });
    img.onerror = () => resolve({ w: 0, h: 0 });
    img.src = url;
  });
  return {
    blob,
    url,
    method: res.headers.get("X-Screenshot-Method") ?? "screencap",
    reason: res.headers.get("X-Screenshot-Reason") ?? "",
    width: size.w,
    height: size.h,
  };
}

/** Preview of a device screenshot, with download, copy and a scrcpy retake. */
export function ScreenshotDialog({ deviceId, deviceLabel, mode = "auto", onClose }: Props) {
  const [shot, setShot] = useState<Shot | null>(null);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const urlRef = useRef<string | null>(null);

  const capture = async (m: ShotMode) => {
    setBusy(true);
    setFailure(null);
    const got = await withToast(
      m === "scrcpy" ? `Screenshot of ${deviceLabel} via scrcpy…` : `Taking a screenshot of ${deviceLabel}…`,
      () => fetchShot(deviceId, m),
      (s) => ({
        ok: true,
        text: s.method === "scrcpy" ? `Screenshot via scrcpy (${s.reason})` : "Screenshot taken",
      }),
    );
    setBusy(false);
    if (!got) {
      setFailure("The screenshot failed.");
      return;
    }
    if (urlRef.current) URL.revokeObjectURL(urlRef.current);
    urlRef.current = got.url;
    setShot(got);
  };

  useEffect(() => {
    void capture(mode);
    return () => {
      if (urlRef.current) URL.revokeObjectURL(urlRef.current);
    };
  }, [deviceId]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const download = () => {
    if (!shot) return;
    const name = shotFileName(deviceId);
    const a = document.createElement("a");
    a.href = shot.url;
    a.download = name;
    document.body.appendChild(a);
    a.click();
    a.remove();
    toast(`Saved ${name}`, "ok");
  };

  const copy = async () => {
    if (!shot) return;
    const id = toast("Copying to the clipboard…", "busy");
    try {
      if (!navigator.clipboard || typeof ClipboardItem === "undefined") {
        throw new Error("Copying images needs a secure page (HTTPS) and a browser with image clipboard support");
      }
      await navigator.clipboard.write([new ClipboardItem({ "image/png": shot.blob })]);
      done(id, true, "Screenshot copied to the clipboard");
    } catch (err) {
      done(id, false, err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && onClose()}>
      <div class="modal-card shot-card" role="dialog" aria-label={`Screenshot of ${deviceLabel}`}>
        <div class="modal-header">
          <h2>Screenshot · {deviceLabel}</h2>
          <button class="btn icon-only" title="Close" aria-label="Close" onClick={onClose}>
            <svg {...SVG}><path d="M18 6 6 18M6 6l12 12" /></svg>
          </button>
        </div>
        <div class="shot-stage">
          {shot && <img class={busy ? "shot-img busy" : "shot-img"} src={shot.url} alt={`Screenshot of ${deviceLabel}`} />}
          {busy && <div class="shot-busy"><span class="toast-spinner" /></div>}
          {!shot && !busy && <div class="modal-msg">{failure ?? "No screenshot."}</div>}
        </div>
        {shot && (
          <div class="shot-note">
            {shotNote(shot.method, shot.reason)}
            {shot.width > 0 && ` · ${shot.width}×${shot.height}`}
          </div>
        )}
        <div class="shot-actions">
          <button class="btn" disabled={!shot || busy} onClick={download}>
            <svg {...SVG}><path d="M12 3v12 M7 10l5 5 5-5 M5 21h14" /></svg>
            Download PNG
          </button>
          <button class="btn" disabled={!shot || busy} onClick={() => void copy()}>
            <svg {...SVG}><rect x="9" y="9" width="12" height="12" rx="2" /><path d="M5 15V5a2 2 0 0 1 2-2h10" /></svg>
            Copy
          </button>
          <button class="btn" disabled={busy} onClick={() => void capture("scrcpy")}>
            <svg {...SVG}><path d="M3 12a9 9 0 0 1 15-6.7L21 8M21 3v5h-5M21 12a9 9 0 0 1-15 6.7L3 16M3 21v-5h5" /></svg>
            Retake via scrcpy
          </button>
        </div>
      </div>
    </div>
  );
}
