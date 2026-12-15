import { useEffect, useState } from "preact/hooks";

/**
 * App-wide toasts: short feedback for actions that otherwise happen out of
 * sight (reconnect, resize, copy). A "busy" toast stays (with a spinner)
 * until `done` replaces it with the outcome.
 */
export type ToastKind = "busy" | "ok" | "err" | "info";

interface Toast {
  id: number;
  kind: ToastKind;
  text: string;
  leaving?: boolean;
}

let toasts: Toast[] = [];
let nextId = 1;
const listeners = new Set<(t: Toast[]) => void>();
const timers = new Map<number, number>();

function emit() {
  for (const l of listeners) l(toasts);
}

function schedule(id: number, kind: ToastKind) {
  window.clearTimeout(timers.get(id));
  if (kind === "busy") return;
  const ms = kind === "err" ? 7000 : 2600;
  timers.set(
    id,
    window.setTimeout(() => dismiss(id), ms),
  );
}

export function dismiss(id: number) {
  window.clearTimeout(timers.get(id));
  timers.delete(id);
  toasts = toasts.map((t) => (t.id === id ? { ...t, leaving: true } : t));
  emit();
  window.setTimeout(() => {
    toasts = toasts.filter((t) => t.id !== id);
    emit();
  }, 180);
}

/** Show a toast; returns its id (for `done`). */
export function toast(text: string, kind: ToastKind = "info"): number {
  const id = nextId++;
  toasts = [...toasts.slice(-3), { id, kind, text }];
  emit();
  schedule(id, kind);
  return id;
}

/** Turn a busy toast into its outcome. */
export function done(id: number, ok: boolean, text: string) {
  if (!toasts.some((t) => t.id === id)) {
    toast(text, ok ? "ok" : "err");
    return;
  }
  const kind: ToastKind = ok ? "ok" : "err";
  toasts = toasts.map((t) => (t.id === id ? { id, kind, text } : t));
  emit();
  schedule(id, kind);
}

/** Run a promise behind a busy toast. */
export async function withToast<T>(
  busy: string,
  run: () => Promise<T>,
  outcome: (v: T) => { ok: boolean; text: string },
): Promise<T | undefined> {
  const id = toast(busy, "busy");
  try {
    const v = await run();
    const o = outcome(v);
    done(id, o.ok, o.text);
    return v;
  } catch (err) {
    done(id, false, err instanceof Error ? err.message : String(err));
    return undefined;
  }
}

const ICONS: Record<Exclude<ToastKind, "busy">, string> = {
  ok: "M20 6 9 17l-5-5",
  err: "M12 8v5 M12 16.5h.01 M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z",
  info: "M12 11v5 M12 7.5h.01 M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z",
};

export function Toaster() {
  const [list, setList] = useState<Toast[]>(toasts);
  useEffect(() => {
    listeners.add(setList);
    return () => {
      listeners.delete(setList);
    };
  }, []);
  return (
    <div class="toaster" aria-live="polite">
      {list.map((t) => (
        <div
          key={t.id}
          class={`toast toast-${t.kind}${t.leaving ? " leaving" : ""}`}
          role={t.kind === "err" ? "alert" : "status"}
          onClick={() => dismiss(t.id)}
        >
          {t.kind === "busy" ? (
            <span class="toast-spinner" />
          ) : (
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round">
              <path d={ICONS[t.kind]} />
            </svg>
          )}
          <span>{t.text}</span>
        </div>
      ))}
    </div>
  );
}
