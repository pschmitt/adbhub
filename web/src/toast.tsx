import { useEffect, useState } from "preact/hooks";

/**
 * App-wide toasts: short feedback for actions that otherwise happen out of
 * sight (reconnect, resize, copy). A "busy" toast stays (with a spinner)
 * until `done` replaces it with the outcome.
 */
export type ToastKind = "busy" | "ok" | "err" | "info";

/**
 * Where a toast belongs. "screen" toasts are about the stream (resize,
 * rotate, reconnect): an open screen view shows them over the picture
 * (`useToastSink`), otherwise they are ordinary toasts.
 */
export type ToastScope = "screen";

interface Toast {
  id: number;
  kind: ToastKind;
  text: string;
  scope?: ToastScope;
  leaving?: boolean;
}

/** Mounted views showing a scope's toasts themselves ("*": all toasts,
 * e.g. a fullscreen stream that would hide the normal toaster). */
const sinks = new Map<ToastScope | "*", number>();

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
export function toast(text: string, kind: ToastKind = "info", scope?: ToastScope): number {
  const id = nextId++;
  toasts = [...toasts.slice(-3), { id, kind, text, scope }];
  emit();
  schedule(id, kind);
  return id;
}

/** Turn a busy toast into its outcome. */
export function done(id: number, ok: boolean, text: string) {
  const old = toasts.find((t) => t.id === id);
  if (!old) {
    toast(text, ok ? "ok" : "err");
    return;
  }
  const kind: ToastKind = ok ? "ok" : "err";
  toasts = toasts.map((t) => (t.id === id ? { id, kind, text, scope: old.scope } : t));
  emit();
  schedule(id, kind);
}

/** Run a promise behind a busy toast. */
export async function withToast<T>(
  busy: string,
  run: () => Promise<T>,
  outcome: (v: T) => { ok: boolean; text: string },
  scope?: ToastScope,
): Promise<T | undefined> {
  const id = toast(busy, "busy", scope);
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

/**
 * Take over a scope's toasts while mounted (all toasts while `all`, e.g.
 * in fullscreen, where the normal toaster is not visible); returns them.
 */
export function useToastSink(scope: ToastScope, all = false): Toast[] {
  const [list, setList] = useState<Toast[]>(toasts);
  const key: ToastScope | "*" = all ? "*" : scope;
  useEffect(() => {
    sinks.set(key, (sinks.get(key) ?? 0) + 1);
    listeners.add(setList);
    emit();
    return () => {
      listeners.delete(setList);
      sinks.set(key, (sinks.get(key) ?? 1) - 1);
      emit();
    };
  }, [key]);
  return all ? list : list.filter((t) => t.scope === scope);
}

export function ToastIcon({ kind }: { kind: ToastKind }) {
  return kind === "busy" ? (
    <span class="toast-spinner" />
  ) : (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round">
      <path d={ICONS[kind]} />
    </svg>
  );
}

export function Toaster() {
  const [list, setList] = useState<Toast[]>(toasts);
  useEffect(() => {
    listeners.add(setList);
    return () => {
      listeners.delete(setList);
    };
  }, []);
  const shown = sinks.get("*") ? [] : list.filter((t) => !t.scope || !sinks.get(t.scope));
  return (
    <div class="toaster" aria-live="polite" ref={toastRoomRef("toasts")}>
      {shown.map((t) => (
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

/**
 * A ref for a fixed toast stack: keeps `--toast-room-NAME` on the root at the
 * stack's height, so the scrolling page can leave that much room below its
 * end and nothing (the Log header, a last row) stays hidden under a toast.
 */
const roomRefs = new Map<string, (el: HTMLElement | null) => void>();
export function toastRoomRef(name: string): (el: HTMLElement | null) => void {
  let ref = roomRefs.get(name);
  if (ref) return ref;
  let observer: ResizeObserver | null = null;
  const prop = `--toast-room-${name}`;
  ref = (el) => {
    observer?.disconnect();
    observer = null;
    const root = document.documentElement.style;
    if (!el) {
      root.removeProperty(prop);
      return;
    }
    const set = () => root.setProperty(prop, `${Math.ceil(el.getBoundingClientRect().height)}px`);
    set();
    observer = new ResizeObserver(set);
    observer.observe(el);
  };
  roomRefs.set(name, ref);
  return ref;
}
