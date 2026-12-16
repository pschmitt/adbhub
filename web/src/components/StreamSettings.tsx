import type { ComponentChildren, JSX } from "preact";
import { useEffect, useState } from "preact/hooks";
import "./streamSettings.css";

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
  | { kind: "slider"; value: number; min: number; max: number; set: (v: number) => void; format?: (v: number) => string }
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
  /** Shown under the Connection group (the reason, a link to the signals). */
  footer?: Partial<Record<SettingGroup, ComponentChildren>>;
  onClose: () => void;
  /** Called after "Apply" ran the staged changes. */
  onApplied: (restarted: number) => void;
}

type Draft = Record<string, boolean | string | number>;

function sameValue(c: Control, v: unknown): boolean {
  return (c.kind === "switch" || c.kind === "choice" || c.kind === "slider") && c.value === v;
}

/**
 * "Stream settings": every setting of the Screen view in one place. Settings
 * that restart the stream are staged (shown as pending) and applied together
 * with one restart; the others apply at once.
 */
export function StreamSettingsDialog({ settings, footer, onClose, onApplied }: Props) {
  const [draft, setDraft] = useState<Draft>({});
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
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
    else if (c.kind === "choice") c.set(v as string);
    else if (c.kind === "slider") c.set(v as number);
  };
  const dirty = settings.filter((s) => s.restarts && s.id in draft);
  const apply = () => {
    // All setters run in this one event, so the stream restarts once.
    for (const s of dirty) {
      const c = s.control;
      const v = draft[s.id];
      if (c.kind === "switch") c.set(v as boolean);
      else if (c.kind === "choice") c.set(v as string);
      else if (c.kind === "slider") c.set(v as number);
    }
    setDraft({});
    onApplied(dirty.length);
  };

  const row = (s: Setting) => {
    const c = s.control;
    const pending = s.id in draft;
    const shown = pending ? draft[s.id] : "value" in c ? c.value : undefined;
    const title = (
      <span class="menu-item-icon menu-row-title">
        {s.icon}
        {s.title}
        {s.restarts && (
          <span class="sset-restart" title="Changing this restarts the stream">
            restarts
          </span>
        )}
      </span>
    );
    const hint = s.hint ? <div class="sset-hint">{s.hint}</div> : null;
    if (c.kind === "switch") {
      return (
        <div key={s.id} class={pending ? "sset-row pending" : "sset-row"}>
          <button class="menu-item" role="switch" aria-checked={Boolean(shown)} disabled={s.disabled} onClick={() => change(s, !shown)}>
            {title}
            <Switch on={Boolean(shown)} />
          </button>
          {hint}
        </div>
      );
    }
    return (
      <div key={s.id} class={pending ? "sset-row pending" : "sset-row"}>
        <div class="menu-row">
          {title}
          {c.kind === "choice" && (
            <div class="segmented menu-seg" role="group" aria-label={s.title}>
              {c.options.map((o) => (
                <button
                  key={o.id}
                  class={shown === o.id ? "seg-btn active" : "seg-btn"}
                  title={o.title}
                  onClick={() => change(s, o.id)}
                >
                  {o.label}
                </button>
              ))}
            </div>
          )}
          {c.kind === "slider" && (
            <label class="sset-slider">
              <input
                type="range"
                class="audio-slider"
                min={c.min}
                max={c.max}
                step="1"
                aria-label={s.title}
                value={Number(shown)}
                onInput={(e) => change(s, Number((e.target as HTMLInputElement).value))}
              />
              <span class="audio-pop-val">{(c.format ?? String)(Number(shown))}</span>
            </label>
          )}
          {c.kind === "actions" && (
            <div class="menu-chips">
              {c.actions.map((a) => (
                <button key={a.id} class="menu-chip" title={a.title} onClick={a.run}>
                  {a.icon}
                  {a.label}
                </button>
              ))}
            </div>
          )}
        </div>
        {hint}
      </div>
    );
  };

  return (
    <div class="modal-backdrop sset-backdrop" onPointerDown={(e) => e.target === e.currentTarget && onClose()}>
      <div class="modal-card sset-card" role="dialog" aria-modal="true" aria-label="Stream settings">
        <div class="modal-header">
          <h2>Stream settings</h2>
          <button class="btn icon-only" title="Close (Esc)" aria-label="Close" onClick={onClose}>
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
              <path d="M6 6l12 12M18 6 6 18" />
            </svg>
          </button>
        </div>
        <div class="sset-body">
          {SETTING_GROUPS.map((g) => {
            const rows = settings.filter((s) => s.group === g.id);
            if (rows.length === 0 && !footer?.[g.id]) return null;
            return (
              <section key={g.id} class="sset-group" aria-label={g.title}>
                <h3>{g.title}</h3>
                {rows.map(row)}
                {footer?.[g.id]}
              </section>
            );
          })}
        </div>
        <div class="modal-actions sset-actions">
          {dirty.length > 0 ? (
            <>
              <span class="sset-pending">
                {dirty.length} change{dirty.length > 1 ? "s" : ""} pending: applying restarts the stream once
              </span>
              <button class="btn" onClick={() => setDraft({})}>
                Discard
              </button>
              <button class="btn primary" onClick={apply}>
                Apply and restart
              </button>
            </>
          ) : (
            <button class="btn primary" onClick={onClose}>
              Done
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
