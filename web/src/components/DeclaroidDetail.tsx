import type { ComponentChildren, JSX } from "preact";
import { createPortal } from "preact/compat";
import { useEffect, useRef, useState } from "preact/hooks";
import { type AppJob, dismissJob, jobOk, submitJob, useJobs } from "../appJobs";
import {
  type ActionId,
  type AppDetailDoc,
  DECLAROID_ACTIONS,
  DESTRUCTIVE,
  actionsFor,
  baseName,
  confirmText,
  fdroidRepoUrl,
  fmtBytes,
  grantNote,
  moduleNote,
  safeUrl,
  statusChip,
  storeLinks,
} from "../declaroidDetail";
import { isProtectedPkg } from "../declaroidPlan";
import { portalRoot } from "../portal";
import { Icon } from "./AppAdmin";
import { type Details, INSTALLERS } from "./AppInfo";
import { CopyButton } from "./DeviceInfo";
import { AppIcon, Badge, type AppRow, SOURCE_INFO, SourceChip } from "./declaroidShared";
import "./DeclaroidDetail.css";
import { BtnIcon } from "../icons";

const FOCUSABLE = 'button:not(:disabled), a[href], input:not(:disabled), [tabindex]:not([tabindex="-1"])';

/** The frame of every detail dialog: backdrop, card, Escape, a focus trap, focus back to the opener. */
export function DialogShell(props: {
  labelId: string;
  onClose: () => void;
  /** Escape first closes what is open inside (a menu, a confirmation); true when it did. */
  onEscape?: () => boolean;
  /** The row's key: focus goes back to `[data-dp-open="key"]` when the opener is gone. */
  returnKey: string;
  opener: HTMLElement | null;
  /** Extra class of the card, and what takes the focus first (default: the close button). */
  cardClass?: string;
  focusSelector?: string;
  children: ComponentChildren;
}): JSX.Element {
  const card = useRef<HTMLDivElement>(null);
  const escRef = useRef(props.onEscape);
  escRef.current = props.onEscape;

  useEffect(() => {
    const first = card.current?.querySelector<HTMLElement>(props.focusSelector ?? ".dd-close");
    first?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        if (!escRef.current?.()) props.onClose();
      } else if (e.key === "Tab" && card.current) {
        const list = [...card.current.querySelectorAll<HTMLElement>(FOCUSABLE)];
        if (list.length === 0) return;
        const at = list.indexOf(document.activeElement as HTMLElement);
        const next = e.shiftKey ? (at <= 0 ? list.length - 1 : at - 1) : at === list.length - 1 ? 0 : at + 1;
        if (!card.current.contains(document.activeElement)) {
          e.preventDefault();
          list[0].focus();
        } else if (next !== at + (e.shiftKey ? -1 : 1)) {
          e.preventDefault();
          list[next].focus();
        }
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      const op = props.opener;
      const target = op?.isConnected ? op : document.querySelector<HTMLElement>(`[data-dp-open="${CSS.escape(props.returnKey)}"]`);
      target?.focus();
    };
  }, []);

  return createPortal(
    <div class="modal-backdrop dd-backdrop" onClick={(e) => e.target === e.currentTarget && props.onClose()}>
      <div ref={card} class={`modal-card ${props.cardClass ?? "dd-card"}`} role="dialog" aria-modal="true" aria-labelledby={props.labelId}>
        {props.children}
      </div>
    </div>,
    portalRoot(),
  );
}

function Header(props: {
  id: string;
  icon: JSX.Element;
  title: string;
  pkg: string;
  chips: ComponentChildren;
  onClose: () => void;
}): JSX.Element {
  return (
    <div class="dd-head">
      <div class="dd-icon">{props.icon}</div>
      <div class="dd-titles">
        <h2 id={props.id} class="dd-title" title={props.title}>
          {props.title}
        </h2>
        <div class="dd-pkgline">
          <span class="dd-pkg" title={props.pkg}>
            {props.pkg}
          </span>
          <CopyButton value={props.pkg} />
        </div>
        <div class="dd-chips">{props.chips}</div>
      </div>
      <button type="button" class="btn icon-only dd-close" aria-label="Close" title="Close (Esc)" onClick={props.onClose}>
        <Icon name="close" />
      </button>
    </div>
  );
}

function Section({ title, children }: { title: string; children: ComponentChildren }): JSX.Element | null {
  return (
    <section class="dd-section">
      <h3>{title}</h3>
      <div class="dd-rows">{children}</div>
    </section>
  );
}

function Row(props: {
  label: string;
  value?: string | null;
  mono?: boolean;
  copy?: boolean;
  href?: string | null;
  note?: string;
}): JSX.Element | null {
  const v = props.value;
  if (!v && !props.note) return null;
  return (
    <div class="dd-row">
      <span class="dd-label">{props.label}</span>
      <span class="dd-valwrap">
        {v ? (
          props.href ? (
            <a class={`dd-val${props.mono ? " mono" : ""}`} href={props.href} target="_blank" rel="noopener noreferrer" title={v}>
              {v}
            </a>
          ) : (
            <span class={`dd-val${props.mono ? " mono" : ""}`} title={v}>
              {v}
            </span>
          )
        ) : (
          <span class="dd-val dd-na">{props.note}</span>
        )}
        {v && props.copy && <CopyButton value={v} />}
      </span>
    </div>
  );
}

const ICON_OF: Record<ActionId, string> = {
  install: "install",
  update: "update",
  remove_cfg: "uninstall",
  enforce: "uninstall",
  launch: "launch",
  force_stop: "stop",
  clear_cache: "cache",
  enable: "enable",
  disable: "disable",
  clear_data: "data",
  uninstall: "uninstall",
};

const TITLE_OF: Record<ActionId, string> = {
  install: "Install",
  update: "Update",
  remove_cfg: "Uninstall",
  enforce: "Uninstall",
  launch: "Open app",
  force_stop: "Force stop",
  clear_cache: "Clear cache",
  enable: "Enable",
  disable: "Disable",
  clear_data: "Clear data",
  uninstall: "Uninstall",
};

const DONE_OF: Partial<Record<ActionId, string>> = {
  launch: "Started on the device",
  force_stop: "Stopped",
  clear_cache: "Cache cleared",
  clear_data: "Data cleared",
  uninstall: "Uninstalled",
  disable: "Disabled",
  enable: "Enabled",
};

const RUNNING_OF: Partial<Record<ActionId, string>> = {
  launch: "Starting",
  force_stop: "Stopping",
  clear_cache: "Clearing the cache",
  clear_data: "Clearing the data",
  uninstall: "Uninstalling",
  disable: "Disabling",
  enable: "Enabling",
};

function lockText(lock: Record<string, unknown> | null | undefined, key: string): string | null {
  const v = lock?.[key];
  return typeof v === "string" && v !== "" ? v : typeof v === "number" ? String(v) : null;
}

const cfgText = (cfg: Record<string, unknown> | null | undefined, key: string): string | null => {
  const v = cfg?.[key];
  return typeof v === "string" && v !== "" ? v : null;
};

export interface AppDetailProps {
  deviceId: string;
  deviceLabel: string;
  online: boolean;
  /** The live plan row; undefined once the plan no longer has it. */
  row: AppRow | undefined;
  title: string;
  iconSrc: string | null;
  /** The plan is known and nothing runs: a missing row then means it is gone. */
  settled: boolean;
  /** Why the declaroid run failed for this app. */
  stepError?: string;
  /** A declaroid run or plan is going on this device. */
  panelBusy: boolean;
  opener: HTMLElement | null;
  onClose: () => void;
  onDeclaroid: (a: "install" | "update" | "remove_cfg" | "enforce") => void;
  /** The device changed (uninstall, enable, disable): plan again. */
  onChanged: (action: string) => void;
  onOpenApps: () => void;
}

/** What one app of the plan is: where it comes from, what is on the device, and what can be done with it. */
export function AppDetailDialog(p: AppDetailProps): JSX.Element {
  const snap = useRef<AppRow | undefined>(p.row);
  if (p.row) snap.current = p.row;
  const row = p.row ?? snap.current;
  const gone = !p.row && p.settled;
  const pkg = row?.package ?? "";
  const protectedPkg = isProtectedPkg(pkg);

  const [doc, setDoc] = useState<AppDetailDoc | null>(null);
  const [docErr, setDocErr] = useState<string | null>(null);
  const [dev, setDev] = useState<Details | null>(null);
  const [devErr, setDevErr] = useState<string | null>(null);
  const [devLoading, setDevLoading] = useState(false);
  const [confirm, setConfirm] = useState<ActionId | null>(null);
  const [menu, setMenu] = useState(false);
  const [submitting, setSubmitting] = useState<ActionId | null>(null);
  const [jobId, setJobId] = useState<string | null>(null);
  const [jobAction, setJobAction] = useState<ActionId | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const jobs = useJobs();
  const job: AppJob | undefined = jobId ? jobs.find((j) => j.id === jobId) : undefined;
  const handled = useRef<string | null>(null);
  const moreBtn = useRef<HTMLButtonElement>(null);
  const installed = !!row?.installed && !gone;

  useEffect(() => {
    let live = true;
    setDoc(null);
    setDocErr(null);
    fetch(`/api/devices/${encodeURIComponent(p.deviceId)}/declaroid/app/${encodeURIComponent(pkg)}`)
      .then(async (r) => {
        const body = await r.json().catch(() => ({}));
        if (!r.ok) throw new Error(body.error || `HTTP ${r.status}`);
        if (live) setDoc(body as AppDetailDoc);
      })
      .catch((e) => live && setDocErr(e instanceof Error ? e.message : String(e)));
    return () => {
      live = false;
    };
  }, [p.deviceId, pkg]);

  const loadDevice = () => {
    if (!row?.installed || !p.online) return;
    setDevLoading(true);
    setDevErr(null);
    fetch(`/api/devices/${encodeURIComponent(p.deviceId)}/apps/${encodeURIComponent(pkg)}/details`)
      .then(async (r) => {
        const body = await r.json().catch(() => ({}));
        if (!r.ok) throw new Error(body.error || `HTTP ${r.status}`);
        setDev(body as Details);
      })
      .catch((e) => setDevErr(e instanceof Error ? e.message : String(e)))
      .finally(() => setDevLoading(false));
  };
  useEffect(loadDevice, [p.deviceId, pkg, row?.installed, p.online]);

  // An admin job of this dialog ended: its toast is not needed, the device side is read again.
  useEffect(() => {
    if (!job?.done || handled.current === job.id) return;
    handled.current = job.id;
    if (jobOk(job)) {
      dismissJob(job.id);
      if (jobAction && ["uninstall", "disable", "enable"].includes(jobAction)) p.onChanged(jobAction);
      if (jobAction && ["clear_cache", "clear_data", "disable", "enable"].includes(jobAction)) loadDevice();
    }
  }, [job?.done, job?.id]);

  if (!row) return <></>;

  const disabled = row.status === "disabled" || dev?.enabled === "disabled" || dev?.enabled === "disabled_user";
  const acts = actionsFor({ action: row.action, installed, disabled, protectedPkg });
  const step = row.step;
  const running = step === "waiting" || step === "running";
  const adminRunning = !!submitting || (!!job && !job.done);
  const busy = running || adminRunning || p.panelBusy;
  const canAct = p.online && !busy && !gone;

  const detail = doc?.detail;
  const cfg = detail?.config ?? null;
  const lock = detail?.lock ?? null;
  const store = cfgText(cfg, "store") ?? lockText(lock, "store") ?? (row.source && row.source !== "?" ? row.source : "");
  const repoUrl = store ? fdroidRepoUrl(store, cfg, lock) : null;
  const links = store ? storeLinks(pkg, store, cfg, lock) : [];
  const chip = statusChip(row.action, row.status);
  const configured = row.action !== "extra" && row.action !== "kept";
  const label = p.title;
  const bundleFile = doc?.bundle?.files?.[0];
  const url = lockText(lock, "url") ?? cfgText(cfg, "url");
  const sha = lockText(lock, "sha256") ?? cfgText(cfg, "sha256");
  const nar = lockText(lock, "hash");
  const lockedVersion =
    lockText(lock, "version") ??
    (lockText(lock, "versionCode") ? `code ${lockText(lock, "versionCode")}` : null) ??
    (doc?.bundle?.version_name ?? null);
  const installedVersion = dev?.version_name
    ? `${dev.version_name}${dev.version_code ? ` (${dev.version_code})` : ""}`
    : row.current != null
      ? `code ${row.current}`
      : null;
  const origin = detail?.origin ?? null;

  const runAdmin = async (a: ActionId) => {
    setConfirm(null);
    setMenu(false);
    setErr(null);
    setSubmitting(a);
    try {
      const j = await submitJob(p.deviceId, a, [pkg]);
      setJobId(j.id);
      setJobAction(a);
      handled.current = null;
    } catch (e) {
      setErr(e instanceof Error ? e.message : String(e));
    } finally {
      setSubmitting(null);
    }
  };

  const start = (a: ActionId) => {
    setMenu(false);
    if (DESTRUCTIVE.has(a)) {
      setConfirm(a);
      return;
    }
    if (DECLAROID_ACTIONS.has(a)) p.onDeclaroid(a as "install" | "update");
    else void runAdmin(a);
  };

  const doConfirmed = (a: ActionId) => {
    setConfirm(null);
    if (DECLAROID_ACTIONS.has(a)) p.onDeclaroid(a as "remove_cfg" | "enforce");
    else void runAdmin(a);
  };

  // Status line: a declaroid step, or the admin job of this dialog.
  let status: { kind: "busy" | "ok" | "err"; text: string } | null = null;
  if (step === "waiting") status = { kind: "busy", text: "Waiting for its turn in the declaroid run" };
  else if (step === "running") status = { kind: "busy", text: "declaroid is working on it" };
  else if (step === "error") status = { kind: "err", text: p.stepError || "The declaroid run failed for this app, see the log" };
  else if (step === "ok") status = { kind: "ok", text: "Done" };
  else if (submitting) status = { kind: "busy", text: `${RUNNING_OF[submitting] ?? TITLE_OF[submitting]}...` };
  else if (job && jobAction) {
    const item = job.items[0];
    if (!job.done) status = { kind: "busy", text: `${RUNNING_OF[jobAction] ?? TITLE_OF[jobAction]}...` };
    else if (jobOk(job)) status = { kind: "ok", text: `${DONE_OF[jobAction] ?? "Done"}${item?.already ? " (already was)" : ""}` };
    else status = { kind: "err", text: `${TITLE_OF[jobAction]} failed: ${(item?.output ?? "").split("\n").find((l) => l.trim()) ?? "see the hub log"}` };
  }
  if (err) status = { kind: "err", text: err };
  if (gone && !status) status = { kind: "ok", text: "No longer in the plan: the device now matches the config for this app" };

  const btn = (a: ActionId, cls: string): JSX.Element => (
    <button
      key={a}
      type="button"
      class={`btn dd-act ${cls}`}
      disabled={!canAct}
      onClick={() => start(a)}
    >
      <Icon name={ICON_OF[a] as never} />
      {TITLE_OF[a]}
    </button>
  );

  const ct = confirm ? confirmText(confirm, { label, configured, device: p.deviceLabel }) : null;
  const hasMore = acts.more.length > 0;

  return (
    <DialogShell
      labelId="dd-title"
      onClose={p.onClose}
      onEscape={() => {
        if (menu) {
          setMenu(false);
          moreBtn.current?.focus();
          return true;
        }
        if (confirm) {
          setConfirm(null);
          return true;
        }
        return false;
      }}
      returnKey={pkg}
      opener={p.opener}
    >
      <Header
        id="dd-title"
        icon={<AppIcon src={p.iconSrc} label={label} />}
        title={label}
        pkg={pkg}
        onClose={p.onClose}
        chips={
          <>
            <Badge kind={chip.kind}>{chip.text}</Badge>
            {store && <SourceChip source={store} />}
            {detail?.keep && <span class="dd-pill" title="keep: in the config protects it; declaroid never touches it">keep:</span>}
            {dev?.system && <span class="dd-pill">system app</span>}
            {installed && disabled && <span class="dd-pill warn">disabled</span>}
            {protectedPkg && <span class="dd-pill">adbhub helper</span>}
          </>
        }
      />

      <div class="dd-body">
        {status && (
          <div class={`dd-status ${status.kind}`} role="status">
            {status.kind === "busy" && <span class="dp-spin" />}
            {status.kind === "ok" && <Icon name="enable" />}
            {status.kind === "err" && <Icon name="close" />}
            <span>{status.text}</span>
          </div>
        )}

        <Section title="Provenance">
          {!doc && !docErr && <div class="dd-skel" aria-busy="true">Reading the config...</div>}
          {docErr && <div class="dd-na">Could not read the config: {docErr}</div>}
          {doc && !doc.supported && <div class="dd-na">The hub's declaroid is too old to tell where this app comes from. Update declaroid.</div>}
          {doc?.no_config && <div class="dd-na">No declaroid config targets this device.</div>}
          {doc?.supported && !doc.no_config && (
            <>
              <Row
                label="Source"
                value={store ? (SOURCE_INFO[store.toLowerCase()]?.name ?? store) : null}
                note={configured ? "unknown" : "not in the config"}
              />
              {store === "github" && <Row label="Repository" value={cfgText(cfg, "repo") ?? null} mono />}
              {store === "github" && <Row label="Asset" value={cfgText(cfg, "asset")} mono />}
              {(store === "fdroid" || store === "izzyondroid") && (
                <Row label="Repository" value={repoUrl} mono copy href={safeUrl(repoUrl)} />
              )}
              {store === "gplay" && <Row label="Play coordinates" value={`${pkg}${lockText(lock, "versionCode") ? ` · code ${lockText(lock, "versionCode")}` : ""}${lockText(lock, "arch") ? ` · ${lockText(lock, "arch")}` : ""}`} mono copy />}
              {store === "local" && <Row label="Local file" value={cfgText(cfg, "path") ?? lockText(lock, "path")} mono copy />}
              <Row label="Download URL" value={url} mono copy href={safeUrl(url)} />
              <Row label="Installed" value={installedVersion} note={installed ? "unknown" : "not installed"} />
              <Row label="Locked" value={lockedVersion} note={configured ? (lock ? "no version in the lock" : "not in the lock file") : undefined} />
              <Row label="APK sha256" value={sha} mono copy />
              <Row label="Play NAR hash" value={nar} mono copy />
              {bundleFile && <Row label="Nix store path" value={bundleFile.path} mono copy />}
              {doc.bundle && doc.bundle.files.length > 1 && <Row label="Split APKs" value={`${doc.bundle.files.length} files`} />}
              <Row label="Defined in" value={origin ? baseName(origin) : null} />
              {origin && <Row label="Config path" value={origin} mono copy />}
              {detail?.lock_file && <Row label="Lock file" value={detail.lock_file} mono copy />}
              {detail?.keep && <Row label="keep:" value="Protected, never removed or changed by Apply" />}
              {bundleFile?.bytes ? <Row label="APK size" value={fmtBytes(bundleFile.bytes)} /> : null}
            </>
          )}
        </Section>

        {links.length > 0 && (
          <Section title="Links">
            <div class="dd-links">
              {links.map((l) => (
                <a key={l.href} class="btn dd-link" href={l.href} target="_blank" rel="noopener noreferrer">
                  <Icon name="link" />
                  {l.label}
                </a>
              ))}
            </div>
          </Section>
        )}

        {installed && (
          <Section title="On the device">
            {devLoading && !dev && <div class="dd-skel" aria-busy="true">Reading the device...</div>}
            {devErr && <div class="dd-na">Could not read the device: {devErr}</div>}
            {dev && (
              <>
                <Row label="Version" value={dev.version_name ? `${dev.version_name}${dev.version_code ? ` (${dev.version_code})` : ""}` : null} />
                <Row label="Installed" value={dev.first_install} />
                <Row label="Last update" value={dev.last_update} />
                <Row label="Installer" value={dev.installer ? (INSTALLERS[dev.installer] ?? dev.installer) : null} note="unknown" />
                <Row label="State" value={[dev.system ? "System app" : "User app", disabled ? "disabled" : "enabled"].join(" · ")} />
                <Row label="Size" value={fmtBytes(dev.apk_bytes)} />
              </>
            )}
          </Section>
        )}
        {doc?.logs && doc.logs.length > 0 && !doc.ok && <div class="dd-na">{doc.logs.slice(-2).join(" ")}</div>}
      </div>

      {ct ? (
        <div class="dd-confirm" role="alertdialog" aria-labelledby="dd-confirm-t">
          <div class="admin-callout warn">
            <Icon name="uninstall" />
            <span>
              <b id="dd-confirm-t">{ct.title}</b> {ct.body}
            </span>
          </div>
          <div class="dd-footer">
            <button type="button" class="btn" autoFocus onClick={() => setConfirm(null)}>
              <BtnIcon name="x" />
              Cancel
            </button>
            <button type="button" class="btn solid-danger" disabled={!canAct} onClick={() => doConfirmed(confirm!)}>
              <Icon name={ICON_OF[confirm!] as never} />
              {ct.button}
            </button>
          </div>
        </div>
      ) : (
        <div class="dd-footer">
          <div class="dd-group">
            {acts.primary.map((a) => btn(a, a === "install" || a === "update" ? "primary" : ""))}
            {hasMore && (
              <div class="dd-more">
                <button
                  ref={moreBtn}
                  type="button"
                  class="btn dd-act"
                  aria-haspopup="menu"
                  aria-expanded={menu}
                  disabled={!canAct}
                  onClick={() => setMenu((m) => !m)}
                >
                  <Icon name="more" />
                  More
                </button>
                {menu && (
                  <div class="dd-menu" role="menu">
                    {acts.more.map((a) => (
                      <button key={a} type="button" role="menuitem" class="menu-item" onClick={() => start(a)}>
                        <span class="menu-item-icon">
                          <Icon name={ICON_OF[a] as never} />
                          {TITLE_OF[a]}
                          {a === "disable" ? "…" : ""}
                        </span>
                      </button>
                    ))}
                  </div>
                )}
              </div>
            )}
            {installed && !protectedPkg && (
              <button type="button" class="btn dd-act" title="Show it in the Apps tab" onClick={p.onOpenApps}>
                <Icon name="apps" />
                Apps tab
              </button>
            )}
          </div>
          {acts.danger.length > 0 && (
            <div class="dd-group dd-danger">{acts.danger.map((a) => btn(a, "danger"))}</div>
          )}
          {protectedPkg && <span class="dd-na">This is adbhub's own helper: declaroid and the hub never touch it.</span>}
        </div>
      )}
    </DialogShell>
  );
}

export function ModuleDetailDialog(p: {
  kind: "module" | "grant";
  id: string;
  title: string;
  version?: string;
  enabled?: boolean | null;
  state: string;
  uid?: number | null;
  deviceId: string;
  opener: HTMLElement | null;
  onClose: () => void;
  onOpenApps?: () => void;
}): JSX.Element {
  const note = p.kind === "module" ? moduleNote(p.state) : grantNote(p.state);
  const kind = p.state === "installed" || p.state === "granted" ? "keep" : p.state === "missing" ? "install" : "extra";
  return (
    <DialogShell labelId="dd-title" onClose={p.onClose} returnKey={`${p.kind}:${p.id}`} opener={p.opener}>
      <Header
        id="dd-title"
        icon={
          p.kind === "grant" ? (
            <AppIcon src={`/api/devices/${encodeURIComponent(p.deviceId)}/apps/${encodeURIComponent(p.id)}/icon.png`} label={p.id} />
          ) : (
            <div class="dp-icon dp-icon-ph" aria-hidden="true">
              M
            </div>
          )
        }
        title={p.title}
        pkg={p.id}
        onClose={p.onClose}
        chips={
          <>
            <Badge kind={kind}>{p.state}</Badge>
            <span class="dd-pill">{p.kind === "module" ? "Root module" : "Root grant"}</span>
          </>
        }
      />
      <div class="dd-body">
        <Section title="What it is">
          <Row label="Kind" value={p.kind === "module" ? "Root module (APatch/Magisk)" : "Root (su) grant"} />
          <Row label={p.kind === "module" ? "Module id" : "App"} value={p.id} mono copy />
          {p.kind === "module" && <Row label="Version" value={p.version || null} note="unknown" />}
          {p.kind === "module" && p.enabled != null && <Row label="Enabled" value={p.enabled ? "yes" : "no"} />}
          {p.kind === "grant" && p.uid != null && <Row label="uid" value={String(p.uid)} mono />}
          <Row label="Defined in" value={p.kind === "module" ? "modules: of the config" : "root.grants: of the config"} />
        </Section>
        {note && (
          <Section title="What Apply does">
            <p class="dd-note">{note}</p>
          </Section>
        )}
      </div>
      <div class="dd-footer">
        <div class="dd-group">
          {p.kind === "grant" && p.onOpenApps && p.state !== "uninstalled" && (
            <button type="button" class="btn dd-act" onClick={p.onOpenApps}>
              <Icon name="apps" />
              Apps tab
            </button>
          )}
        </div>
        <button type="button" class="btn dd-end" onClick={p.onClose}>
          <BtnIcon name="x" />
          Close
        </button>
      </div>
    </DialogShell>
  );
}
