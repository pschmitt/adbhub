import { appIconUrl } from "../appsLive";
import { createPortal } from "preact/compat";
import { useEffect, useRef, useState } from "preact/hooks";
import { toastRoomRef } from "../toast";
import "./AppAdmin.css";
import {
  type AppJob,
  dismissJob,
  isDismissed,
  jobOk,
  jobProgress,
  submitJob,
  useJobs,
} from "../appJobs";
import { portalRoot } from "../portal";
import { BtnIcon } from "../icons";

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

/** Warning copy per destructive action: [one app, several apps]. */
const WARNINGS: Partial<Record<AdminAction, [string, string]>> = {
  clear_data: [
    "This permanently deletes all data of the app (accounts, settings, files).",
    "This permanently deletes all data of the apps (accounts, settings, files).",
  ],
  uninstall: ["The app is removed completely.", "The apps are removed completely."],
  uninstall_user: [
    "The app is removed for the current user only. This can be undone with cmd package install-existing.",
    "The apps are removed for the current user only. This can be undone with cmd package install-existing.",
  ],
  disable: [
    "A disabled app disappears from the launcher and cannot run until enabled again.",
    "Disabled apps disappear from the launcher and cannot run until enabled again.",
  ],
};

const isDestructive = (a: AdminAction) => a in WARNINGS;

/** "Uninstalling", "Uninstalled": the running and the done form of an action. */
const VERBS: Partial<Record<AdminAction, [string, string]>> = {
  force_stop: ["Stopping", "Stopped"],
  clear_cache: ["Clearing cache of", "Cache cleared"],
  clear_data: ["Clearing data of", "Data cleared"],
  uninstall: ["Uninstalling", "Uninstalled"],
  uninstall_user: ["Removing", "Removed for user"],
  disable: ["Disabling", "Disabled"],
  enable: ["Enabling", "Enabled"],
  launch: ["Starting", "Started"],
  app_info: ["Opening", "Opened"],
};

/** A plain uninstall skips system apps (the hub refuses them without root). */
const skipsSystem = (action: AdminAction, app?: AdminApp) =>
  action === "uninstall" && !!app && app.uninstallable === false;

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
  /** Actions already running on this app: their entries are off. */
  busy?: ReadonlySet<string>;
  /** Set to a function that opens the menu at a point (right-click, long press). */
  openAtRef?: { current: ((x: number, y: number, from: Element) => void) | null };
}

export const ICONS: Record<string, string> = {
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
  install: "M12 3v12M7 10l5 5 5-5M5 21h14",
  update: "M12 19V5M5 12l7-7 7 7",
  copy: "M9 9h11v11H9zM5 15H4V4h11v1",
  link: "M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1",
  more: "M5 12h.01M12 12h.01M19 12h.01",
  apps: "M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z",
  close: "M18 6 6 18M6 6l12 12",
  play: "M7 4l13 8-13 8z",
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

export function Icon({ name }: { name: keyof typeof ICONS }) {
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

export function AppTileMenu({ app, onAction, onOpen, onInfo, pwaHref, busy, openAtRef }: MenuProps) {
  const off = (a: AdminAction) => !!busy?.has(a);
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
          <button class="menu-item" disabled={off("launch")} onClick={() => act("launch")}><span class="menu-item-icon"><Icon name="launch" />Start on device</span></button>
          <button class="menu-item" disabled={off("force_stop")} onClick={() => act("force_stop")}><span class="menu-item-icon"><Icon name="stop" />Force stop</span></button>
          <button class="menu-item" disabled={off("clear_cache")} onClick={() => act("clear_cache")}><span class="menu-item-icon"><Icon name="cache" />Clear cache</span></button>
          <button class="menu-item danger" disabled={off("clear_data")} onClick={() => act("clear_data")}><span class="menu-item-icon"><Icon name="data" />Clear data…</span></button>
          <div class="menu-sep" />
          <button class="menu-item" disabled={off("enable")} onClick={() => act("enable")}><span class="menu-item-icon"><Icon name="enable" />Enable</span></button>
          <button class="menu-item danger" disabled={off("disable")} onClick={() => act("disable")}><span class="menu-item-icon"><Icon name="disable" />Disable…</span></button>
          <button
            class="menu-item danger"
            disabled={app.uninstallable === false || off("uninstall")}
            title={app.uninstallable === false ? NOT_UNINSTALLABLE : undefined}
            onClick={() => act("uninstall")}
          ><span class="menu-item-icon"><Icon name="uninstall" />Uninstall…</span></button>
          {app.system && (
            <button
              class="menu-item danger"
              title="Removes the app for the current user only; reversible with cmd package install-existing"
              disabled={off("uninstall_user")}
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

const ICON_URL = appIconUrl;

/** App icon with a letter on a tinted square when the icon is missing. */
function RowIcon({ device, pkg, label }: { device: string; pkg: string; label: string }) {
  const [failed, setFailed] = useState(false);
  if (failed) {
    return <span class="admin-row-icon fallback" aria-hidden="true">{(label || pkg).charAt(0).toUpperCase()}</span>;
  }
  return <img class="admin-row-icon" src={ICON_URL(device, pkg)} alt="" loading="lazy" onError={() => setFailed(true)} />;
}

type RowState = "idle" | "pending" | "running" | "ok" | "err" | "skip";

function RowStatus({ state }: { state: RowState }) {
  if (state === "running") return <span class="admin-status spinner" aria-label="Working" />;
  if (state === "pending") return <span class="admin-status waiting" aria-label="Waiting" />;
  if (state === "ok")
    return (
      <svg class="admin-status ok" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round" aria-label="Done"><path d="M5 12.5l4.5 4.5L19 7.5" /></svg>
    );
  if (state === "err")
    return (
      <svg class="admin-status err" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" aria-label="Failed"><path d="M6 6l12 12M18 6L6 18" /></svg>
    );
  return null;
}

interface DialogProps {
  deviceId: string;
  deviceLabel: string;
  /** Image of the device, when it has one. */
  deviceImage?: string;
  apps: AdminApp[];
  request: AdminRequest | null;
  /** Show this running or finished job instead of asking first. */
  jobId?: string | null;
  /** The dialog started (or follows) this job. */
  onJob?: (jobId: string) => void;
  /** Called when the dialog is gone (after its exit animation). The job, if
   *  any, keeps running on the hub. */
  onClose: (jobId: string | null) => void;
}

const EXIT_MS = 140;
const SUCCESS_MS = 900;

/**
 * Confirmation (destructive actions only) and the progress of the job the
 * hub runs. Closing the dialog does not stop the job: a toast follows it.
 */
export function AppAdminDialog({ deviceId, deviceLabel, deviceImage, apps, request, jobId: jobIdProp, onJob, onClose }: DialogProps) {
  const jobs = useJobs();
  const [jobId, setJobId] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [closing, setClosing] = useState(false);
  const [versions, setVersions] = useState<Record<string, string>>({});
  const started = useRef<AdminRequest | null>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const confirmRef = useRef<HTMLButtonElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  // Kept while the dialog animates out, after the parent dropped the request.
  const lastRequest = useRef<AdminRequest | null>(null);
  if (request) lastRequest.current = request;
  const shown = request ?? (closing ? lastRequest.current : null);
  const job: AppJob | null = jobId ? (jobs.find((j) => j.id === jobId) ?? null) : null;

  const find = (pkg: string) => apps.find((a) => a.package === pkg);
  const label = (pkg: string) => find(pkg)?.label ?? pkg;

  /** Animate out, then tell the parent. The job is left alone. */
  const dismiss = () => {
    if (closing) return;
    setClosing(true);
    window.setTimeout(() => {
      setClosing(false);
      onClose(jobId);
    }, EXIT_MS);
  };

  const run = async (req: AdminRequest) => {
    setSubmitting(true);
    setError(null);
    try {
      const j = await submitJob(deviceId, req.action, req.packages);
      setJobId(j.id);
      onJob?.(j.id);
      // One quiet action: the toast reports it, no dialog.
      if (!isDestructive(req.action) && req.packages.length === 1) onClose(j.id);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmitting(false);
    }
  };

  useEffect(() => {
    setJobId(jobIdProp ?? null);
    setError(null);
    if (!jobIdProp && request && !isDestructive(request.action) && started.current !== request) {
      started.current = request;
      void run(request);
    }
  }, [request, jobIdProp]);

  // Versions are a nicety: fetched in the background, never awaited.
  useEffect(() => {
    if (!request || request.action === "app_info") return;
    let live = true;
    fetch(`/api/devices/${encodeURIComponent(deviceId)}/apps/inventory`)
      .then((r) => (r.ok ? r.json() : []))
      .then((facts: { package: string; version_name?: string | null }[]) => {
        if (!live) return;
        const map: Record<string, string> = {};
        for (const f of facts) if (f.version_name) map[f.package] = f.version_name;
        setVersions(map);
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [request, deviceId]);

  // All succeeded: a short success state, then the dialog closes by itself.
  const done = !!job?.done;
  const allOk = done && job.items.length > 0 && jobOk(job);
  useEffect(() => {
    if (!allOk) return;
    const t = window.setTimeout(dismiss, SUCCESS_MS);
    return () => window.clearTimeout(t);
  }, [allOk]);

  const quiet = !!shown && !isDestructive(shown.action) && shown.packages.length === 1;
  const confirming = !!shown && !job && !submitting && !quiet;
  const skipped = (pkg: string) => !job && !!shown && skipsSystem(shown.action, find(pkg));
  const runnable = shown ? shown.packages.filter((p) => !skipped(p)) : [];

  // Focus: Cancel for destructive actions, Close once there is a failure.
  useEffect(() => {
    if (!shown || closing) return;
    if (done) closeRef.current?.focus();
    else if (confirming) (isDestructive(shown.action) ? cancelRef : confirmRef).current?.focus();
  }, [shown?.action, done, confirming]);

  // Enter confirms (or closes a result), Escape cancels or hides.
  useEffect(() => {
    if (!shown || closing || quiet) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !submitting) {
        e.preventDefault();
        e.stopPropagation();
        dismiss();
      } else if (e.key === "Enter" && !e.isComposing && !submitting) {
        if (done) {
          e.preventDefault();
          dismiss();
        } else if (confirming && runnable.length > 0) {
          e.preventDefault();
          void run({ action: shown.action, packages: runnable });
        }
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  });

  // Non-destructive single actions run without a dialog.
  if (!shown || (quiet && !error)) return null;

  const action = shown.action;
  const title = TITLES[action];
  const icon = BULK_ICONS[action];
  const danger = isDestructive(action);
  const rows = job ? job.items.map((i) => i.package) : shown.packages;
  const total = job ? rows.length : runnable.length > 0 ? runnable.length : shown.packages.length;
  const itemOf = (pkg: string) => job?.items.find((i) => i.package === pkg);
  const stateOf = (pkg: string): RowState => {
    if (skipped(pkg)) return "skip";
    const it = itemOf(pkg);
    if (it) {
      if (it.state === "done") return it.ok ? "ok" : "err";
      return it.state === "running" ? "running" : "pending";
    }
    return submitting ? "running" : "idle";
  };
  const okCount = job?.items.filter((i) => i.ok).length ?? 0;
  const [running, doneVerb] = VERBS[action] ?? [title, title];
  const first = label(rows.find((p) => !skipped(p)) ?? rows[0]);
  const what = total === 1 ? first : `${total} apps`;
  const heading = job
    ? done
      ? allOk
        ? `${doneVerb}: ${what}`
        : `${title}: ${okCount} of ${job.items.length} succeeded`
      : `${running} ${what}... ${jobProgress(job)}/${job.items.length}`
    : submitting
      ? `${running} ${what}...`
      : `${title} ${what}?`;
  const warning = WARNINGS[action]?.[total === 1 ? 0 : 1];
  const hasSkipped = rows.some(skipped);

  return (
    <div
      class={closing ? "modal-backdrop closing" : "modal-backdrop"}
      onClick={(e) => e.target === e.currentTarget && !submitting && dismiss()}
    >
      <div class="modal-card admin-card" role="dialog" aria-modal="true" aria-label={heading}>
        <div class="modal-header">
          <h2 class={allOk ? "admin-title ok" : "admin-title"}>
            {icon && <span class={danger ? "admin-title-icon danger" : "admin-title-icon"}><Icon name={icon} /></span>}
            {heading}
          </h2>
        </div>
        <div class="admin-device" title={deviceLabel}>
          {deviceImage ? (
            <img src={deviceImage} alt="" />
          ) : (
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="2" width="12" height="20" rx="2.5" /><path d="M12 18h.01" /></svg>
          )}
          <span>{deviceLabel}</span>
        </div>
        <ul class={rows.length > 3 ? "admin-apps scroll" : "admin-apps"}>
          {rows.map((pkg, i) => {
            const st = stateOf(pkg);
            const it = itemOf(pkg);
            return (
              <li key={pkg} class={`admin-row ${st}`} style={{ "--i": i }}>
                <RowIcon device={deviceId} pkg={pkg} label={label(pkg)} />
                <div class="admin-row-text">
                  <span class="admin-row-name">{label(pkg)}</span>
                  <span class="admin-row-pkg">
                    {pkg}
                    {versions[pkg] && <span class="admin-row-ver"> · {versions[pkg]}</span>}
                  </span>
                  {st === "skip" && <span class="admin-row-note">skipped: system app</span>}
                  {st === "ok" && it?.already && <span class="admin-row-note">{it.output}</span>}
                  {st === "err" && it && <span class="admin-row-note err">{shortReason(it.output)}</span>}
                </div>
                <RowStatus state={st} />
              </li>
            );
          })}
        </ul>
        {!job && warning && (
          <div class={danger ? "admin-callout warn" : "admin-callout"}>
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3 2 20h20L12 3zM12 10v4M12 17h.01" /></svg>
            <span>
              {warning}
              {hasSkipped && " System apps are skipped: they cannot be uninstalled without root."}
            </span>
          </div>
        )}
        {job && !done && (
          <div class="admin-hint">Runs on the hub: you can hide this, a toast follows it.</div>
        )}
        {error && <div class="modal-msg err">{error}</div>}
        {!job && (
          <div class="modal-actions">
            <button ref={cancelRef} class="btn" onClick={dismiss} disabled={submitting}><BtnIcon name="x" />Cancel</button>
            <button
              ref={confirmRef}
              class={danger ? "btn solid-danger" : "btn primary"}
              disabled={submitting || runnable.length === 0}
              onClick={() => void run({ action, packages: runnable })}
            >
              {submitting ? <span class="admin-status spinner small" /> : icon && <Icon name={icon} />}
              {submitting ? "Starting..." : title}
            </button>
          </div>
        )}
        {job && !done && (
          <div class="modal-actions">
            <button class="btn" onClick={dismiss}><BtnIcon name="chevronDown" />Hide</button>
          </div>
        )}
        {job && done && !allOk && (
          <div class="modal-actions">
            <button ref={closeRef} class="btn primary" onClick={dismiss}><BtnIcon name="x" />Close</button>
          </div>
        )}
      </div>
    </div>
  );
}

/** First line of a command's output, trimmed for a row. */
function shortReason(output: string): string {
  const line = output.split("\n").map((l) => l.trim()).find(Boolean) ?? "failed";
  return line.length > 90 ? `${line.slice(0, 89)}...` : line;
}

interface SnackProps {
  deviceLabel: (device: string) => string;
  appLabel: (pkg: string) => string;
  /** The job the open dialog shows: no toast for it. */
  shownJob: string | null;
  onOpen: (job: AppJob) => void;
}

/** Progress and outcome of the jobs whose dialog is closed. */
export function AppJobToasts({ deviceLabel, appLabel, shownJob, onOpen }: SnackProps) {
  const jobs = useJobs();
  const [open, setOpen] = useState<string | null>(null);
  const visible = jobs.filter((j) => j.id !== shownJob && (!j.done || !isDismissed(j.id)));

  // A fully successful job's toast goes by itself.
  const okIds = visible.filter((j) => j.done && jobOk(j)).map((j) => j.id).join(",");
  useEffect(() => {
    if (!okIds) return;
    const timers = okIds.split(",").map((id) => window.setTimeout(() => dismissJob(id), 3500));
    return () => timers.forEach((t) => window.clearTimeout(t));
  }, [okIds]);

  if (visible.length === 0) return null;
  return createPortal(
    <div class="job-toasts" role="status" aria-live="polite" ref={toastRoomRef("apps")}>
      {visible.map((j) => {
        const n = j.items.length;
        const [running, doneVerb] = VERBS[j.action as AdminAction] ?? [TITLES[j.action as AdminAction], TITLES[j.action as AdminAction]];
        const what = n === 1 ? appLabel(j.items[0].package) : `${n} apps`;
        const where = deviceLabel(j.device);
        const failed = j.items.filter((i) => i.state === "done" && !i.ok);
        const ok = j.done && failed.length === 0;
        return (
          <div key={j.id} class={`job-toast ${j.done ? (ok ? "ok" : "err") : "running"}`}>
            <div class="job-toast-row">
              {!j.done && <span class="admin-status spinner small" />}
              {ok && (
                <svg class="admin-status ok" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12.5l4.5 4.5L19 7.5" /></svg>
              )}
              {j.done && !ok && (
                <svg class="admin-status err" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><path d="M6 6l12 12M18 6L6 18" /></svg>
              )}
              <span class="job-toast-text">
                {!j.done
                  ? `${running} ${what} on ${where}... ${jobProgress(j)}/${n}`
                  : ok
                    ? `${doneVerb}: ${what} on ${where}`
                    : `${TITLES[j.action as AdminAction]}: ${n - failed.length} of ${n} succeeded on ${where}`}
              </span>
              {failed.length > 0 && (
                <button class="job-toast-btn" onClick={() => setOpen(open === j.id ? null : j.id)}>
                  <BtnIcon name={open === j.id ? "chevronUp" : "info"} />
                  {open === j.id ? "Hide" : "Failures"}
                </button>
              )}
              <button class="job-toast-btn" onClick={() => onOpen(j)}><BtnIcon name="info" />Details</button>
              {j.done && (
                <button class="job-toast-btn" aria-label="Dismiss" onClick={() => dismissJob(j.id)}>
                  <Icon name="deselect" />
                </button>
              )}
            </div>
            {open === j.id && failed.length > 0 && (
              <ul class="job-toast-fails">
                {failed.map((i) => (
                  <li key={i.package}>
                    <strong>{appLabel(i.package)}</strong>: {shortReason(i.output)}
                  </li>
                ))}
              </ul>
            )}
          </div>
        );
      })}
    </div>,
    portalRoot(),
  );
}
