import { createPortal } from "preact/compat";
import { useEffect } from "preact/hooks";
import { LITE_MODES, openLiteSettings, policy, setLiteMode, useConnection } from "../connection";
import { usePortalRoot } from "../portal";
import "../lite.css";
import { BtnIcon } from "../icons";

export function LeafIcon({ size = 16 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
      <path d="M11 20A7 7 0 0 1 9.8 6.1C15.5 5 17 4.48 19 2c1 2 2 4.18 2 8 0 5.5-4.78 10-10 10Z" />
      <path d="M2 21c0-3 1.85-5.36 5.08-6C9.5 14.52 12 13 13 12" />
    </svg>
  );
}

/** A leaf with the reason while lite mode is on; a click opens its settings. */
export function LiteBadge() {
  const { decision } = useConnection();
  if (!decision.active) return null;
  return (
    <button
      class="btn lite-badge"
      title={`Lite mode: ${decision.reason}. Click for settings.`}
      aria-label={`Lite mode: ${decision.reason}`}
      onClick={() => openLiteSettings()}
    >
      <LeafIcon size={15} />
      <span class="lite-badge-text">Lite</span>
    </button>
  );
}

function rows(s: ReturnType<typeof useConnection>["signals"]): [string, string][] {
  const out: [string, string][] = [];
  const yn = (b: boolean) => (b ? "yes" : "no");
  out.push(["Cellular", yn(s.cellular)], ["Data saver", yn(s.saveData || s.reducedData)]);
  if (s.effectiveType) out.push(["Network", s.effectiveType + (s.downlink !== null ? `, ${s.downlink} Mbit/s` : "")]);
  out.push(["Round trip", s.measuredRtt !== null ? `${Math.round(s.measuredRtt)} ms` : "measuring..."]);
  out.push(["Stream recoveries", String(s.stalls)]);
  return out;
}

/** The dialog behind the badge and the "Lite mode" menu entries; mounted once. */
export function LiteDialog() {
  const { dialog, mode, decision, signals } = useConnection();
  const root = usePortalRoot();
  useEffect(() => {
    if (!dialog) return;
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && openLiteSettings(false);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [dialog]);
  if (!dialog) return null;
  const p = policy(true);
  return createPortal(
    <div class="modal-backdrop lite-backdrop" onPointerDown={(e) => e.target === e.currentTarget && openLiteSettings(false)}>
      <div class="modal-card" role="dialog" aria-modal="true" aria-label="Lite mode">
        <div class="modal-header">
          <h2>Lite mode</h2>
        </div>
        <p class="modal-msg">
          {decision.active ? `On: ${decision.reason}.` : "Off."} Lite mode turns off animations and blur, asks the screen
          stream for {(p.stream.bitrate / 1e6).toFixed(0)} Mbit/s, {p.stream.fps} fps and up to {p.stream.maxSize}px, and
          refreshes the dashboard less often. The stream is not asked for audio (Stream settings can override that).
        </p>
        <div class="segmented lite-modes" role="group" aria-label="Lite mode">
          {LITE_MODES.map((m) => (
            <button key={m.id} class={mode === m.id ? "seg-btn active" : "seg-btn"} title={m.title} onClick={() => setLiteMode(m.id)}>
              {m.label}
            </button>
          ))}
        </div>
        <dl class="lite-signals">
          {rows(signals).flatMap(([k, v]) => [<dt key={`k${k}`}>{k}</dt>, <dd key={`v${k}`}>{v}</dd>])}
        </dl>
        <div class="modal-actions">
          <button class="btn primary" onClick={() => openLiteSettings(false)}>
            <BtnIcon name="check" />
            Done
          </button>
        </div>
      </div>
    </div>,
    root,
  );
}
