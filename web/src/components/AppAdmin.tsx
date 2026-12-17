import { createPortal } from "preact/compat";
import { useEffect, useRef, useState } from "preact/hooks";
import "./AppAdmin.css";
import { portalRoot } from "../portal";

export type AdminAction =
  | "launch"
  | "force_stop"
  | "clear_cache"
  | "clear_data"
  | "uninstall"
  | "uninstall_user"
  | "disable"
  | "enable"
  | "app_info";

export interface AdminApp {
  package: string;
  label: string;
  /** Preinstalled app. */
  system?: boolean;
  /** False when a plain uninstall cannot work (system app, device not rooted). */
  uninstallable?: boolean;
}

const NOT_UNINSTALLABLE =
  "System app: cannot be uninstalled without root. Use Remove for user (reversible) or Disable.";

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
  launch: "Start on device",
  force_stop: "Force stop",
  clear_cache: "Clear cache",
  clear_data: "Clear data",
  uninstall: "Uninstall",
  uninstall_user: "Remove for user",
  disable: "Disable",
  enable: "Enable",
  app_info: "App info",
};

const WARNINGS: Partial<Record<AdminAction, string>> = {
  clear_data: "This permanently deletes all data of the apps (accounts, settings, files).",
  uninstall: "The apps are removed completely. System apps cannot be uninstalled without root and are skipped.",
  uninstall_user:
    "The apps are removed for the current user only. This can be undone with `cmd package install-existing <package>`.",
  disable: "Disabled apps disappear from the launcher and cannot run until enabled again.",
};

const isDestructive = (a: AdminAction) => a in WARNINGS;

/** Actions that work on several apps at once, in the bulk bar. */
export const BULK_ACTIONS: AdminAction[] = [
  "force_stop",
  "clear_cache",
  "clear_data",
  "uninstall",
  "uninstall_user",
  "disable",
];

export const bulkTitle = (a: AdminAction) => TITLES[a];

interface MenuProps {
  app: AdminApp;
  onAction: (req: AdminRequest) => void;
  onOpen: () => void;
  /** Show the app info in the web UI. */
  onInfo: () => void;
  pwaHref: string;
  /** Set to a function that opens the menu at a point (right-click, long press). */
  openAtRef?: { current: ((x: number, y: number, from: Element) => void) | null };
}

const ICONS: Record<string, string> = {
  open: "M5 3l14 9-14 9V3z",
  info: "M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20zM12 16v-4M12 8h.01",
  pwa: "M12 3v12M7 10l5 5 5-5M5 21h14",
  launch: "M7 2h10a1 1 0 0 1 1 1v18a1 1 0 0 1-1 1H7a1 1 0 0 1-1-1V3a1 1 0 0 1 1-1zM11 18h2",
  stop: "M6 6h12v12H6z",
  cache: "M3 6h18M8 6V4h8v2M6 6l1 14h10l1-14",
  data: "M4 7c0-1.7 3.6-3 8-3s8 1.3 8 3-3.6 3-8 3-8-1.3-8-3zM4 7v10c0 1.7 3.6 3 8 3s8-1.3 8-3V7M9 13l6 4M15 13l-6 4",
  enable: "M20 6 9 17l-5-5",
  disable: "M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20zM5 5l14 14",
  uninstall: "M3 6h18M19 6l-1 14H6L5 6M10 11v6M14 11v6M9 6V4h6v2",
  userRemove: "M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM17 11h6",
  deselect: "M18 6 6 18M6 6l12 12",
};

/** The icon of each bulk action, the same as in the per-app menu. */
const BULK_ICONS: Partial<Record<AdminAction, keyof typeof ICONS>> = {
  force_stop: "stop",
  clear_cache: "cache",
  clear_data: "data",
  uninstall: "uninstall",
  uninstall_user: "userRemove",
  disable: "disable",
  enable: "enable",
  launch: "launch",
};

function Icon({ name }: { name: keyof typeof ICONS }) {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
      <path d={ICONS[name]} />
    </svg>
  );
}

/** The three-dot (and right-click / long-press) menu of an app tile. */
/**
 * Installs the remote app's page as an app. Chrome's Web Install API
 * (`navigator.install`) does it from here; elsewhere the app's page opens on
 * its install screen, since browsers only offer to install the page shown.
 */
export async function installPwa(href: string) {
  const nav = navigator as Navigator & {
    install?: (url: string, manifestId: string) => Promise<unknown>;
  };
  if (nav.install) {
    try {
      const url = new URL(href, window.location.href).href;
      await nav.install(url, url);
      return;
    } catch (err) {
      // Declined by the user: done. Anything else: the install screen.
      if (err instanceof DOMException && err.name === "AbortError") return;
    }
  }
  window.open(`${href}?install=1`, "_blank", "noopener");
}

export function AppTileMenu({ app, onAction, onOpen, onInfo, pwaHref, openAtRef }: MenuProps) {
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

  const openAt = (x: number, y: number, from: Element) => {
    scrollerRef.current = from.closest(".stage-scroll");
    const width = 210;
    const left = Math.max(8, Math.min(x, window.innerWidth - width - 8));
    const top = Math.max(8, Math.min(y, window.innerHeight - 400));
    setPos({ top, left });
  };
  if (openAtRef) openAtRef.current = openAt;

  const toggle = (e: MouseEvent) => {
    e.stopPropagation();
    if (pos) return setPos(null);
    const button = e.currentTarget as HTMLElement;
    scrollerRef.current = button.closest(".stage-scroll");
    const r = button.getBoundingClientRect();
    const width = 200;
    const left = Math.max(8, Math.min(r.right - width, window.innerWidth - width - 8));
    const top = Math.min(r.bottom + 4, Math.max(8, window.innerHeight - 380));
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
      {/* In <body>: a fixed menu inside the grid was offset by an ancestor
          that acts as its containing block. */}
      {pos &&
        createPortal(
        <div
          ref={menuRef}
          class="menu-dropdown app-menu"
          style={{ top: `${pos.top}px`, left: `${pos.left}px` }}
          onClick={(e) => e.stopPropagation()}
        >
          <div class="menu-label app-menu-title">{app.label}</div>
          <button class="menu-item" onClick={() => { setPos(null); onOpen(); }}><span class="menu-item-icon"><Icon name="open" />Open</span></button>
          <button class="menu-item" onClick={() => { setPos(null); onInfo(); }}><span class="menu-item-icon"><Icon name="info" />App info</span></button>
          <button class="menu-item" onClick={() => { setPos(null); void installPwa(pwaHref); }}>
            <span class="menu-item-icon"><Icon name="pwa" />Install as app / PWA</span>
          </button>
          <div class="menu-sep" />
          <button class="menu-item" onClick={() => act("launch")}><span class="menu-item-icon"><Icon name="launch" />Start on device</span></button>
          <button class="menu-item" onClick={() => act("force_stop")}><span class="menu-item-icon"><Icon name="stop" />Force stop</span></button>
          <button class="menu-item" onClick={() => act("clear_cache")}><span class="menu-item-icon"><Icon name="cache" />Clear cache</span></button>
          <button class="menu-item danger" onClick={() => act("clear_data")}><span class="menu-item-icon"><Icon name="data" />Clear data…</span></button>
          <div class="menu-sep" />
          <button class="menu-item" onClick={() => act("enable")}><span class="menu-item-icon"><Icon name="enable" />Enable</span></button>
          <button class="menu-item danger" onClick={() => act("disable")}><span class="menu-item-icon"><Icon name="disable" />Disable…</span></button>
          <button
            class="menu-item danger"
            disabled={app.uninstallable === false}
            title={app.uninstallable === false ? NOT_UNINSTALLABLE : undefined}
            onClick={() => act("uninstall")}
          ><span class="menu-item-icon"><Icon name="uninstall" />Uninstall…</span></button>
          {app.system && (
            <button
              class="menu-item danger"
              title="Removes the app for the current user only; reversible with cmd package install-existing"
              onClick={() => act("uninstall_user")}
            ><span class="menu-item-icon"><Icon name="userRemove" />Remove for user (reversible)…</span></button>
          )}
        </div>
          ,
          portalRoot(),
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
          {BULK_ICONS[a] && <Icon name={BULK_ICONS[a]} />}
          {TITLES[a]}
        </button>
      ))}
      <button class="btn" onClick={onClear} disabled={count === 0} title="Clear the selection">
        <Icon name="deselect" />
        Clear
      </button>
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
