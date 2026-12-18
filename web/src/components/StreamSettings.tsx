import type { ComponentChildren, JSX } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import { pushBack } from "../backGesture";
import "./streamSettings.css";
import { BtnIcon } from "../icons";

/** A Material-style on/off switch for menu and dialog rows (the row is the button). */
export function Switch({ on }: { on: boolean }) {
  return (
    <span class={on ? "mswitch on" : "mswitch"} aria-hidden="true">
      <span class="mswitch-thumb" />
    </span>
  );
}

export type SettingGroup = "picture" | "sound" | "device" | "connection" | "notifications" | "layout";

/** The groups, in the order the dialog shows them. */
export const SETTING_GROUPS: { id: SettingGroup; title: string }[] = [
  { id: "picture", title: "Picture" },
  { id: "sound", title: "Sound & haptics" },
  { id: "device", title: "Device" },
  { id: "connection", title: "Connection" },
  { id: "notifications", title: "Notifications" },
  { id: "layout", title: "Layout" },
];

export type Control =
  | { kind: "switch"; value: boolean; set: (v: boolean) => void }
  | { kind: "choice"; value: string; options: { id: string; label: string; title?: string }[]; set: (v: string) => void }
  /** A choice among many (a native list): devices and the like. */
  | { kind: "select"; value: string; options: { id: string; label: string }[]; set: (v: string) => void }
  | { kind: "slider"; value: number; min: number; max: number; set: (v: number) => void; format?: (v: number) => string }
  /** A single tappable row (no widget): tapping runs it; `chevron` marks one that opens something. */
  | { kind: "action"; run: () => void; chevron?: boolean }
  | { kind: "actions"; actions: { id: string; label: string; title?: string; icon?: JSX.Element; run: () => void }[] };

/**
 * One row of the dialog. The dialog is nothing but a list of these: a new
 * toggle is one more entry in the list App builds (`streamSettings()`), with
 * its group, icon, title and control.
 */
export interface Setting {
  id: string;
  group: SettingGroup;
  icon: JSX.Element;
  title: string;
  /** A second line under the title (the effective state, a reason, ...). */
  hint?: ComponentChildren;
  /**
   * Changing it restarts the stream. Such changes are staged in the dialog
   * and applied together, with one restart, by "Apply".
   */
  restarts?: boolean;
  /** Shown but not changeable (the hint says why). */
  disabled?: boolean;
  control: Control;
}

interface Props {
  settings: Setting[];
  onClose: () => void;
  /** Called after "Apply" ran the staged changes. */
  onApplied: (restarted: number) => void;
}

type Draft = Record<string, boolean | string | number>;

function sameValue(c: Control, v: unknown): boolean {
  return (c.kind === "switch" || c.kind === "choice" || c.kind === "select" || c.kind === "slider") && c.value === v;
}

/**
 * "Stream settings": every setting of the Screen view in one place. Settings
 * that restart the stream are staged (shown as pending) and applied together
 * with one restart; the others apply at once.
 */
export function StreamSettingsDialog({ settings, onClose, onApplied }: Props) {
  const [draft, setDraft] = useState<Draft>({});
  const cardRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const opener = document.activeElement as HTMLElement | null;
    const card = cardRef.current;
    card?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") return document.querySelector(".lite-backdrop") ? undefined : onClose();
      if (e.key !== "Tab" || !card) return;
      // Keep Tab inside the dialog.
      const items = [...card.querySelectorAll<HTMLElement>("button:not(:disabled), input, [href], [tabindex]:not([tabindex='-1'])")];
      if (items.length === 0) return;
      const first = items[0];
      const last = items[items.length - 1];
      const at = document.activeElement;
      if (e.shiftKey && (at === first || !card.contains(at))) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && (at === last || !card.contains(at))) {
        e.preventDefault();
        first.focus();
      }
    };
    window.addEventListener("keydown", onKey);
    // On a phone the dialog is a full page: Android Back closes it. It owns
    // one history entry, dropped again when the dialog closes another way.
    const page = window.matchMedia("(max-width: 600px)").matches;
    const dropBack = pushBack(onClose, page);
    return () => {
      window.removeEventListener("keydown", onKey);
      dropBack();
      if (opener?.isConnected) opener.focus();
    };
  }, [onClose]);

  const stage = (s: Setting, v: boolean | string | number) =>
    setDraft((d) => {
      const next = { ...d };
      if (sameValue(s.control, v)) delete next[s.id];
      else next[s.id] = v;
      return next;
    });
  const change = (s: Setting, v: boolean | string | number) => {
    if (s.restarts) return stage(s, v);
    const c = s.control;
    if (c.kind === "switch") c.set(v as boolean);
    else if (c.kind === "choice" || c.kind === "select") c.set(v as string);
    else if (c.kind === "slider") c.set(v as number);
  };
  const dirty = settings.filter((s) => s.restarts && s.id in draft);
  const apply = () => {
    // All setters run in this one event, so the stream restarts once.
    for (const s of dirty) {
      const c = s.control;
      const v = draft[s.id];
      if (c.kind === "switch") c.set(v as boolean);
      else if (c.kind === "choice" || c.kind === "select") c.set(v as string);
      else if (c.kind === "slider") c.set(v as number);
    }
    setDraft({});
    onApplied(dirty.length);
  };

  const row = (s: Setting) => {
    const c = s.control;
    const pending = s.id in draft;
    const shown = pending ? draft[s.id] : "value" in c ? c.value : undefined;
    const cls = pending ? "sset-row pending" : "sset-row";
    const text = (
      <span class="sset-text">
        <span class="sset-title">
          {s.title}
          {s.restarts && (
            <span class="sset-restart" title="Changing this restarts the stream">
              restarts
            </span>
          )}
        </span>
        {s.hint && <span class="sset-hint">{s.hint}</span>}
      </span>
    );
    if (c.kind === "switch") {
      return (
        <div key={s.id} class={cls}>
          <button class="sset-item sset-tap" role="switch" aria-checked={Boolean(shown)} disabled={s.disabled} onClick={() => change(s, !shown)}>
            <span class="sset-icon">{s.icon}</span>
            {text}
            <span class={shown ? "sset-switch on" : "sset-switch"} aria-hidden="true">
              <span class="sset-switch-thumb">
                <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="3" stroke-linecap="round" stroke-linejoin="round">
                  <path d="M5 12.5l4.5 4.5L19 7.5" />
                </svg>
              </span>
            </span>
          </button>
        </div>
      );
    }
    if (c.kind === "action") {
      return (
        <div key={s.id} class={cls}>
          <button class="sset-item sset-tap" disabled={s.disabled} onClick={c.run}>
            <span class="sset-icon">{s.icon}</span>
            {text}
            {c.chevron && (
              <svg class="sset-chev" viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                <path d="m9 6 6 6-6 6" />
              </svg>
            )}
          </button>
        </div>
      );
    }
    return (
      <div key={s.id} class={cls}>
        <div class="sset-item">
          <span class="sset-icon">{s.icon}</span>
          {text}
        </div>
        <div class="sset-control">
          {c.kind === "choice" && (
            <div class="sset-seg" role="group" aria-label={s.title}>
              {c.options.map((o) => (
                <button
                  key={o.id}
                  class={shown === o.id ? "sset-seg-btn active" : "sset-seg-btn"}
                  title={o.title}
                  aria-pressed={shown === o.id}
                  onClick={() => change(s, o.id)}
                >
                  {shown === o.id && (
                    <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                      <path d="M5 12.5l4.5 4.5L19 7.5" />
                    </svg>
                  )}
                  <span>{o.label}</span>
                </button>
              ))}
            </div>
          )}
          {c.kind === "select" && (
            <select
              class="sset-select"
              aria-label={s.title}
              value={String(shown)}
              disabled={s.disabled}
              onChange={(e) => change(s, (e.target as HTMLSelectElement).value)}
            >
              {c.options.map((o) => (
                <option key={o.id} value={o.id}>
                  {o.label}
                </option>
              ))}
            </select>
          )}
          {c.kind === "slider" && (
            <label class="sset-slider">
              <input
                type="range"
                min={c.min}
                max={c.max}
                step="1"
                aria-label={s.title}
                value={Number(shown)}
                style={{ "--p": `${((Number(shown) - c.min) / Math.max(1, c.max - c.min)) * 100}%` } as JSX.CSSProperties}
                onInput={(e) => change(s, Number((e.target as HTMLInputElement).value))}
              />
              <span class="sset-slider-val">{(c.format ?? String)(Number(shown))}</span>
            </label>
          )}
          {c.kind === "actions" && (
            <div class="sset-actions-row">
              {c.actions.map((a) => (
                <button key={a.id} class="sset-tonal" title={a.title} onClick={a.run}>
                  {a.icon}
                  {a.label}
                </button>
              ))}
            </div>
          )}
        </div>
      </div>
    );
  };

  return (
    <div class="modal-backdrop sset-backdrop" onPointerDown={(e) => e.target === e.currentTarget && onClose()}>
      <div ref={cardRef} class="modal-card sset-card" tabIndex={-1} role="dialog" aria-modal="true" aria-label="Stream settings">
        <div class="sset-top">
          <button class="sset-close" title="Close (Esc)" aria-label="Close" onClick={onClose}>
            <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
              <path d="M6 6l12 12M18 6 6 18" />
            </svg>
          </button>
          <h2>Stream settings</h2>
        </div>
        <div class="sset-body">
          {SETTING_GROUPS.map((g) => {
            const rows = settings.filter((s) => s.group === g.id);
            if (rows.length === 0) return null;
            return (
              <section key={g.id} class="sset-group" aria-label={g.title}>
                <h3>{g.title}</h3>
                {rows.map(row)}
              </section>
            );
          })}
        </div>
        <div class={dirty.length > 0 ? "sset-bar pending" : "sset-bar"}>
          {dirty.length > 0 ? (
            <>
              <span class="sset-pending" role="status">
                {dirty.length} change{dirty.length > 1 ? "s" : ""} pending: applying restarts the stream once
              </span>
              <span class="sset-bar-btns">
                <button class="sset-text-btn" onClick={() => setDraft({})}>
                  <BtnIcon name="undo" />
                  Discard
                </button>
                <button class="sset-filled" onClick={apply}>
                  <BtnIcon name="rotateCw" />
                  Apply and restart
                </button>
              </span>
            </>
          ) : (
            <button class="sset-filled sset-done" onClick={onClose}>
              <BtnIcon name="check" />
              Done
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
