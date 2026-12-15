import { useEffect, useRef, useState } from "preact/hooks";
import "./AppAdmin.css";

export type AdminAction =
  | "force_stop"
  | "clear_cache"
  | "clear_data"
  | "uninstall"
  | "disable"
  | "enable"
  | "app_info";

export interface AdminApp {
  package: string;
  label: string;
}

export interface AdminRequest {
  action: AdminAction;
  packages: string[];
}

interface AdminResult {
  package: string;
  ok: boolean;
  output: string;
}

const TITLES: Record<AdminAction, string> = {
  force_stop: "Force stop",
  clear_cache: "Clear cache",
  clear_data: "Clear data",
  uninstall: "Uninstall",
  disable: "Disable",
  enable: "Enable",
  app_info: "App info",
};

const WARNINGS: Partial<Record<AdminAction, string>> = {
  clear_data: "This permanently deletes all data of the apps (accounts, settings, files).",
  uninstall:
    "User apps are removed completely. System apps are removed for the current user only.",
  disable: "Disabled apps disappear from the launcher and cannot run until enabled again.",
};

const isDestructive = (a: AdminAction) => a in WARNINGS;

/** Actions that work on several apps at once, in the bulk bar. */
export const BULK_ACTIONS: AdminAction[] = [
  "force_stop",
  "clear_cache",
  "clear_data",
  "uninstall",
  "disable",
];

export const bulkTitle = (a: AdminAction) => TITLES[a];

interface MenuProps {
  app: AdminApp;
  onAction: (req: AdminRequest) => void;
  onOpen: () => void;
  pwaHref: string;
}

/** The three-dot menu of an app tile. */
export function AppTileMenu({ app, onAction, onOpen, pwaHref }: MenuProps) {
  const [pos, setPos] = useState<{ top: number; left: number } | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const scrollerRef = useRef<Element | null>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);

  // Close on a tap elsewhere or when the app list scrolls. Not on window
  // scroll or resize: mobile browsers fire those when their address bar
  // moves after the tap, which closed the menu as soon as it opened.
  useEffect(() => {
    if (!pos) return;
    const onDown = (e: Event) => {
      // The menu itself, and its own button (which toggles on click).
      if (menuRef.current?.contains(e.target as Node)) return;
      if (buttonRef.current?.contains(e.target as Node)) return;
      setPos(null);
    };
    const onScroll = () => setPos(null);
    const scroller = scrollerRef.current;
    document.addEventListener("pointerdown", onDown);
    scroller?.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      document.removeEventListener("pointerdown", onDown);
      scroller?.removeEventListener("scroll", onScroll);
    };
  }, [pos]);

  const toggle = (e: MouseEvent) => {
    e.stopPropagation();
    if (pos) return setPos(null);
    const button = e.currentTarget as HTMLElement;
    scrollerRef.current = button.closest(".stage-scroll");
    const r = button.getBoundingClientRect();
    const width = 200;
    const left = Math.max(8, Math.min(r.right - width, window.innerWidth - width - 8));
    const top = Math.min(r.bottom + 4, Math.max(8, window.innerHeight - 340));
    setPos({ top, left });
  };

  const act = (action: AdminAction) => {
    setPos(null);
    onAction({ action, packages: [app.package] });
  };

  return (
    <>
      <button
        ref={buttonRef}
        class="app-kebab"
        title={`Actions for ${app.label}`}
        aria-label={`Actions for ${app.label}`}
        onClick={toggle}
      >
        <svg width="16" height="16" viewBox="0 0 24 24" fill="currentColor"><circle cx="12" cy="5" r="2" /><circle cx="12" cy="12" r="2" /><circle cx="12" cy="19" r="2" /></svg>
      </button>
      {pos && (
        <div
          ref={menuRef}
          class="menu-dropdown app-menu"
          style={{ top: `${pos.top}px`, left: `${pos.left}px` }}
          onClick={(e) => e.stopPropagation()}
        >
          <button class="menu-item" onClick={() => { setPos(null); onOpen(); }}>Open</button>
          <button class="menu-item" onClick={() => act("app_info")}>App info (on device)</button>
          <a class="menu-item" href={pwaHref} target="_blank" rel="noreferrer" onClick={() => setPos(null)}>
            Install as app / PWA
          </a>
          <div class="menu-sep" />
          <button class="menu-item" onClick={() => act("force_stop")}>Force stop</button>
          <button class="menu-item" onClick={() => act("clear_cache")}>Clear cache</button>
          <button class="menu-item danger" onClick={() => act("clear_data")}>Clear data…</button>
          <div class="menu-sep" />
          <button class="menu-item" onClick={() => act("enable")}>Enable</button>
          <button class="menu-item danger" onClick={() => act("disable")}>Disable…</button>
          <button class="menu-item danger" onClick={() => act("uninstall")}>Uninstall…</button>
        </div>
      )}
    </>
  );
}

interface BarProps {
  count: number;
  onAction: (action: AdminAction) => void;
  onClear: () => void;
}

/** Sticky bar with the bulk actions for the selected apps. */
export function BulkBar({ count, onAction, onClear }: BarProps) {
  return (
    <div class="bulk-bar">
      <span class="bulk-count">{count} selected</span>
      {BULK_ACTIONS.map((a) => (
        <button
          key={a}
          class={isDestructive(a) ? "btn danger" : "btn"}
          disabled={count === 0}
          onClick={() => onAction(a)}
        >
          {TITLES[a]}
        </button>
      ))}
      <button class="btn" onClick={onClear} disabled={count === 0}>Clear</button>
    </div>
  );
}

interface DialogProps {
  deviceId: string;
  deviceLabel: string;
  apps: AdminApp[];
  request: AdminRequest | null;
  onClose: () => void;
  /** Called after an action ran, to refetch the list and drop the selection. */
  onDone: (req: AdminRequest, results: AdminResult[]) => void;
}

/**
 * Confirmation (destructive actions only), execution and per-app results.
 * A single successful non-destructive action only shows a toast.
 */
export function AppAdminDialog({ deviceId, deviceLabel, apps, request, onClose, onDone }: DialogProps) {
  const [results, setResults] = useState<AdminResult[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [toast, setToast] = useState<{ ok: boolean; text: string } | null>(null);
  const started = useRef<AdminRequest | null>(null);

  const label = (pkg: string) => apps.find((a) => a.package === pkg)?.label ?? pkg;

  const run = async (req: AdminRequest) => {
    setBusy(true);
    setError(null);
    try {
      const res = await fetch(`/api/devices/${encodeURIComponent(deviceId)}/apps/actions`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(req),
      });
      const body = await res.json();
      if (!res.ok) throw new Error(body?.error ?? `HTTP ${res.status}`);
      const list = body as AdminResult[];
      onDone(req, list);
      if (req.packages.length === 1 && !isDestructive(req.action)) {
        const r = list[0];
        setToast({
          ok: r.ok,
          text: r.ok ? `${TITLES[req.action]}: ${label(r.package)}` : `${label(r.package)}: ${r.output || "failed"}`,
        });
        onClose();
      } else {
        setResults(list);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  useEffect(() => {
    setResults(null);
    setError(null);
    if (request && !isDestructive(request.action) && started.current !== request) {
      started.current = request;
      void run(request);
    }
  }, [request]);

  useEffect(() => {
    if (!toast) return;
    const t = window.setTimeout(() => setToast(null), toast.ok ? 3000 : 8000);
    return () => window.clearTimeout(t);
  }, [toast]);

  const toastEl = toast && (
    <div class={toast.ok ? "modal-msg ok admin-toast" : "modal-msg err admin-toast"}>{toast.text}</div>
  );

  // Non-destructive single actions run without a dialog.
  if (!request || (!isDestructive(request.action) && !results && !error && request.packages.length === 1)) {
    return <>{toastEl}</>;
  }

  const title = TITLES[request.action];
  const names = request.packages.map(label);
  const okCount = results?.filter((r) => r.ok).length ?? 0;

  return (
    <>
      {toastEl}
      <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && !busy && onClose()}>
        <div class="modal-card">
          <div class="modal-header">
            <h2>{results ? `${title}: ${okCount}/${results.length} succeeded` : `${title} ${names.length === 1 ? names[0] : `${names.length} apps`}?`}</h2>
          </div>
          {!results && (
            <>
              <div class="modal-msg">
                {title} on <strong>{deviceLabel}</strong>:
              </div>
              <ul class="admin-list">
                {names.map((n, i) => (
                  <li key={request.packages[i]}>
                    {n} <span class="out">{request.packages[i]}</span>
                  </li>
                ))}
              </ul>
              {WARNINGS[request.action] && <div class="modal-msg err">{WARNINGS[request.action]}</div>}
              {error && <div class="modal-msg err">{error}</div>}
              <div class="modal-actions">
                <button class="btn" onClick={onClose} disabled={busy}>Cancel</button>
                <button class="btn danger" disabled={busy} onClick={() => void run(request)}>
                  {busy ? "Working..." : title}
                </button>
              </div>
            </>
          )}
          {results && (
            <>
              <ul class="admin-list">
                {results.map((r) => (
                  <li key={r.package} class={r.ok ? "ok" : "err"}>
                    {r.ok ? "OK" : "Failed"}: {label(r.package)}
                    {!r.ok && r.output && <span class="out">{r.output}</span>}
                  </li>
                ))}
              </ul>
              <div class="modal-actions">
                <button class="btn primary" onClick={onClose}>Close</button>
              </div>
            </>
          )}
        </div>
      </div>
    </>
  );
}
