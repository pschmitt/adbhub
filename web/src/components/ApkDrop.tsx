import { createPortal } from "preact/compat";
import { useEffect, useRef, useState } from "preact/hooks";
import "./ApkDrop.css";
import {
  APPS_CHANGED,
  CONFIRM_CHANGED,
  classify,
  confirmMode,
  contentsText,
  fmtSize,
  installQuery,
  isBlocked,
  issuesOf,
  relationText,
  setConfirmMode,
  titleOf,
  tokensFor,
  versionText,
  type ConfirmMode,
  type InstallResult,
  type PackageInfo,
  type UploadInfo,
} from "../apkDrop";
import { usePortalRoot } from "../portal";
import { toast } from "../toast";
import { BtnIcon } from "../icons";

/** One dropped file on its way to the hub. */
interface Upload {
  id: number;
  file: File;
  status: "wait" | "up" | "read" | "staged" | "err" | "skip";
  pct: number;
  message?: string;
  token?: string;
  packages?: PackageInfo[];
}

/** An app the uploads make (loose splits of one package are one app). */
interface App {
  info: PackageInfo;
  status: "ready" | "install" | "ok" | "err";
  message?: string;
  code?: string;
  warnings?: string[];
}

interface Batch {
  device: string;
  label: string;
  /** stage: reading the files; confirm: waiting for a yes; run: installing; done. */
  phase: "stage" | "confirm" | "run" | "done";
  uploads: Upload[];
  apps: App[];
  downgrade: boolean;
  grant: boolean;
}

interface Hover {
  rect: DOMRect;
  text: string;
  ok: boolean;
}

let nextId = 1;

const hasFiles = (e: DragEvent) => Array.from(e.dataTransfer?.types ?? []).includes("Files");
const targetOf = (e: Event) => (e.target as Element | null)?.closest?.("[data-drop-device]") as HTMLElement | null;

interface Reply<T> {
  status: number;
  body: T & { error?: string };
}

/**
 * One request with upload progress. `body` is sent as is (a File is streamed,
 * the browser reads it once); the answer is JSON.
 */
function request<T>(
  method: string,
  url: string,
  body: File | null,
  on: { progress?: (pct: number) => void; sent?: () => void },
  xhrRef: { current: XMLHttpRequest | null },
): Promise<Reply<T>> {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhrRef.current = xhr;
    xhr.open(method, url);
    if (body) xhr.setRequestHeader("content-type", "application/octet-stream");
    if (on.progress) xhr.upload.onprogress = (e) => e.lengthComputable && on.progress?.(Math.round((e.loaded / e.total) * 100));
    if (on.sent) xhr.upload.onload = on.sent;
    xhr.onerror = () => reject(new Error("network error"));
    xhr.onabort = () => reject(new Error("cancelled"));
    xhr.onload = () => {
      let parsed = {} as T & { error?: string };
      try {
        parsed = JSON.parse(xhr.responseText);
      } catch {
        if (xhr.status >= 400) parsed = { error: `HTTP ${xhr.status}` } as T & { error?: string };
      }
      resolve({ status: xhr.status, body: parsed });
    };
    xhr.send(body);
  });
}

const dataUrlOk = (u: string | null) => (u && u.startsWith("data:image/png;base64,") ? u : null);

function AppIcon({ icon }: { icon: string | null }) {
  const src = dataUrlOk(icon);
  return src ? (
    <img class="apkdrop-icon" src={src} alt="" width="44" height="44" />
  ) : (
    <span class="apkdrop-icon blank" aria-hidden="true">
      <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
        <path d="M21 8l-9-5-9 5v8l9 5 9-5z" />
        <path d="M3 8l9 5 9-5M12 13v8" />
      </svg>
    </span>
  );
}

/**
 * Drop APKs and split bundles (.apks, .xapk, .apkm) on anything marked with
 * `dropTarget()` (device cards, sidebar rows, the Apps tab, the screen):
 * highlights the target while files are dragged over it. Each file goes up
 * once, to the hub, which reads it and answers what it is (icon, label,
 * package, version) and how it compares with the device; the dialog shows
 * that and asks (unless switched off) before the hub installs from what it
 * kept.
 */
export function ApkDropHost() {
  const [hover, setHover] = useState<Hover | null>(null);
  const [batch, setBatch] = useState<Batch | null>(null);
  const [dontAsk, setDontAsk] = useState(false);
  const [scope, setScope] = useState<Exclude<ConfirmMode, "ask">>("session");
  const root = usePortalRoot();
  const ref = useRef<Batch | null>(null);
  const staging = useRef(false);
  const cancelled = useRef(false);
  const xhr = useRef<XMLHttpRequest | null>(null);
  const current = useRef<HTMLElement | null>(null);

  const set = (b: Batch | null) => {
    ref.current = b;
    setBatch(b);
  };
  const patchUpload = (id: number, p: Partial<Upload>) => {
    const b = ref.current;
    if (b) set({ ...b, uploads: b.uploads.map((u) => (u.id === id ? { ...u, ...p } : u)) });
  };
  const patchApps = (f: (a: App) => App) => {
    const b = ref.current;
    if (b) set({ ...b, apps: b.apps.map(f) });
  };

  /** Drops the hub's copies (what was installed is gone already). */
  const discard = (tokens: string[]) => {
    for (const t of tokens) void fetch(`/api/apk/inspect/${encodeURIComponent(t)}`, { method: "DELETE" }).catch(() => undefined);
  };
  const close = () => {
    const b = ref.current;
    if (b) discard(b.uploads.flatMap((u) => (u.token ? [u.token] : [])));
    set(null);
  };

  /** The apps the staged uploads make: what the hub says when it merges them. */
  const plan = async (b: Batch): Promise<PackageInfo[]> => {
    const staged = b.uploads.filter((u) => u.status === "staged" && u.token);
    if (staged.length === 1) return staged[0].packages ?? [];
    const q = new URLSearchParams();
    for (const u of staged) q.append("stage", u.token!);
    q.set("device", b.device);
    const r = await request<{ packages: PackageInfo[] }>("GET", `/api/apk/plan?${q}`, null, {}, xhr);
    if (r.status !== 200) throw new Error(r.body.error ?? `HTTP ${r.status}`);
    return r.body.packages;
  };

  const stage = async () => {
    if (staging.current || !ref.current) return;
    staging.current = true;
    cancelled.current = false;
    for (;;) {
      const b = ref.current;
      const next = b?.uploads.find((u) => u.status === "wait");
      if (!b || !next || cancelled.current) break;
      patchUpload(next.id, { status: "up", pct: 0, message: undefined });
      try {
        const q = new URLSearchParams({ name: next.file.name, device: b.device });
        const r = await request<UploadInfo>(
          "POST",
          `/api/apk/inspect?${q}`,
          next.file,
          { progress: (pct) => patchUpload(next.id, { pct }), sent: () => patchUpload(next.id, { status: "read", pct: 100 }) },
          xhr,
        );
        if (r.status === 200) patchUpload(next.id, { status: "staged", token: r.body.token, packages: r.body.packages });
        else patchUpload(next.id, { status: "err", message: r.body.error ?? `HTTP ${r.status}` });
      } catch (err) {
        patchUpload(next.id, { status: "err", message: err instanceof Error ? err.message : String(err) });
      }
    }
    staging.current = false;
    const b = ref.current;
    if (!b) return;
    if (cancelled.current) {
      close();
      return;
    }
    const staged = b.uploads.filter((u) => u.status === "staged");
    if (!staged.length) {
      // Nothing readable: say why and leave.
      const why = b.uploads.map((u) => `${u.file.name}: ${u.message ?? "not readable"}`);
      toast(why.length === 1 ? why[0] : `Nothing to install (${why[0]}, ...)`, "err");
      set(null);
      return;
    }
    let infos: PackageInfo[];
    try {
      infos = await plan(b);
    } catch (err) {
      toast(`Could not read the files: ${err instanceof Error ? err.message : err}`, "err");
      close();
      return;
    }
    const cur = ref.current;
    if (!cur) return;
    set({ ...cur, phase: "confirm", apps: infos.map((info) => ({ info, status: "ready" })) });
    const open = cur.uploads.filter((u) => u.status === "wait");
    if (open.length) return void stage();
    if (confirmMode() !== "ask" && !infos.every(isBlocked)) void install();
  };

  const install = async () => {
    const b = ref.current;
    if (!b || b.phase === "run") return;
    const tokens = b.uploads.flatMap((u) => (u.status === "staged" && u.token ? [u.token] : []));
    if (!tokens.length) return;
    set({ ...b, phase: "run", apps: b.apps.map((a) => ({ ...a, status: "install", message: undefined, code: undefined })) });
    let results: InstallResult[] = [];
    try {
      const r = await request<{ results: InstallResult[] }>(
        "POST",
        `/api/devices/${encodeURIComponent(b.device)}/install?${installQuery(tokens, b)}`,
        null,
        {},
        xhr,
      );
      if (r.status !== 200 && !r.body.results) throw new Error(r.body.error ?? `HTTP ${r.status}`);
      results = r.body.results;
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      patchApps((a) => ({ ...a, status: "err", message: msg }));
      set({ ...ref.current!, phase: "done" });
      return;
    }
    const byPkg = new Map(results.map((r) => [r.package, r]));
    patchApps((a) => {
      const r = byPkg.get(a.info.package);
      if (!r) return { ...a, status: "err", message: "no answer from the hub" };
      return r.ok
        ? { ...a, status: "ok", message: r.message || "installed", warnings: r.warnings }
        : { ...a, status: "err", message: r.message || "failed", code: r.code ?? undefined, warnings: r.warnings };
    });
    const cur = ref.current;
    if (!cur) return;
    const failed = new Set(cur.apps.filter((a) => a.status === "err").map((a) => a.info.package));
    const ok = cur.apps.filter((a) => a.status === "ok");
    if (ok.length) window.dispatchEvent(new CustomEvent(APPS_CHANGED, { detail: cur.device }));
    if (!failed.size) {
      toast(
        ok.length === 1 ? `Installed ${titleOf(ok[0].info)} on ${cur.label}` : `Installed ${ok.length} apps on ${cur.label}`,
        "ok",
      );
      set(null); // the hub dropped what it installed
      return;
    }
    // What failed stays for a retry; what was installed can go.
    const { drop } = tokensFor(cur.uploads, failed);
    discard(drop);
    set({
      ...cur,
      phase: "done",
      uploads: cur.uploads.map((u) => (u.token && drop.includes(u.token) ? { ...u, token: undefined, status: "skip" } : u)),
    });
    toast(`${failed.size} of ${cur.apps.length} failed on ${cur.label}`, "err");
  };

  const dropped = (device: string, label: string, files: File[]) => {
    const uploads = files.map<Upload>((file) => ({ id: nextId++, file, status: "wait", pct: 0 }));
    const b = ref.current;
    if (b && b.device === device && (b.phase === "stage" || b.phase === "confirm")) {
      set({ ...b, phase: "stage", uploads: [...b.uploads, ...uploads] });
    } else if (b && b.phase === "run") {
      toast(`An install on ${b.label} is still running`, "info");
      return;
    } else {
      if (b) close();
      set({ device, label, phase: "stage", uploads, apps: [], downgrade: false, grant: false });
    }
    void stage();
  };

  useEffect(() => {
    const hide = () => {
      current.current = null;
      setHover(null);
    };
    const over = (e: DragEvent) => {
      if (!hasFiles(e)) return;
      // Cancelled for every file drag, or the browser would open the file
      // when it is dropped beside a target; areas with their own handling
      // (the file explorer) have cancelled it already.
      const own = e.defaultPrevented;
      if (!own) e.preventDefault();
      const t = targetOf(e);
      if (!t || own) {
        if (e.dataTransfer && !own) e.dataTransfer.dropEffect = "none";
        if (current.current) hide();
        return;
      }
      if (e.dataTransfer) e.dataTransfer.dropEffect = "copy";
      if (t === current.current) return;
      current.current = t;
      const label = t.dataset.dropLabel ?? t.dataset.dropDevice ?? "";
      const ok = t.dataset.dropOnline === "1";
      setHover({ rect: t.getBoundingClientRect(), ok, text: ok ? `Drop to install on ${label}` : `${label} is offline` });
    };
    const leave = (e: DragEvent) => {
      if (e.relatedTarget === null && (e.clientX <= 0 || e.clientY <= 0 || e.clientX >= innerWidth || e.clientY >= innerHeight)) hide();
    };
    const drop = (e: DragEvent) => {
      if (!hasFiles(e) || e.defaultPrevented) return;
      e.preventDefault();
      hide();
      const t = targetOf(e);
      const dt = e.dataTransfer;
      if (!t || !dt) return;
      const device = t.dataset.dropDevice!;
      const label = t.dataset.dropLabel ?? device;
      // Folders are told apart synchronously, before the event ends.
      const dirs = new Set<number>();
      for (let i = 0; i < dt.items.length; i++) {
        const entry = (dt.items[i] as DataTransferItem & { webkitGetAsEntry?: () => { isDirectory: boolean } | null }).webkitGetAsEntry?.();
        if (entry?.isDirectory) dirs.add(i);
      }
      const list = Array.from(dt.files).map((f, i) => ({ f, name: f.name, size: f.size, dir: dirs.has(i) }));
      if (t.dataset.dropOnline !== "1") {
        toast(`${label} is offline`, "err");
        return;
      }
      const { apks, skipped, allSkipped } = classify(list);
      if (skipped) toast(skipped, allSkipped ? "err" : "info");
      if (!allSkipped) dropped(device, label, apks.map((a) => a.f));
    };
    const end = () => hide();
    document.addEventListener("dragover", over);
    document.addEventListener("dragleave", leave);
    document.addEventListener("drop", drop);
    document.addEventListener("dragend", end);
    return () => {
      document.removeEventListener("dragover", over);
      document.removeEventListener("dragleave", leave);
      document.removeEventListener("drop", drop);
      document.removeEventListener("dragend", end);
    };
  }, []);

  useEffect(() => {
    if (!batch || batch.phase === "run") return;
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && cancel();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [batch?.phase]);

  const start = () => {
    if (dontAsk) setConfirmMode(scope);
    void install();
  };
  /** Stops the uploads and closes; what was staged goes. */
  const cancel = () => {
    cancelled.current = true;
    xhr.current?.abort();
    if (!staging.current) close();
  };
  const toggle = (key: "downgrade" | "grant", on: boolean) => {
    const b = ref.current;
    if (b) set({ ...b, [key]: on });
  };
  const retry = () => {
    const b = ref.current;
    if (!b) return;
    // Back to the dialog with the option the failure asked for.
    const needs = b.apps.some((a) => a.status === "err" && /downgrade/i.test(a.message ?? ""));
    set({
      ...b,
      phase: "confirm",
      downgrade: b.downgrade || needs,
      apps: b.apps.filter((a) => a.status === "err").map((a) => ({ ...a, status: "ready", message: undefined, code: undefined })),
    });
  };

  const hasDowngrade = batch?.apps.some((a) => a.info.device?.relation === "downgrade") ?? false;
  const everyBlocked = !!batch?.apps.length && batch.apps.every((a) => isBlocked(a.info));
  const pending = batch?.uploads.filter((u) => u.status !== "staged" && u.status !== "skip") ?? [];

  return (
    <>
      {hover &&
        createPortal(
          <div
            class={hover.ok ? "apkdrop-hl" : "apkdrop-hl bad"}
            style={{ top: `${hover.rect.top}px`, left: `${hover.rect.left}px`, width: `${hover.rect.width}px`, height: `${hover.rect.height}px` }}
          >
            <span class="apkdrop-hl-text">
              <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                <path d="M12 3v12m0 0l-4-4m4 4l4-4M5 21h14" />
              </svg>
              {hover.text}
            </span>
          </div>,
          root,
        )}
      {batch &&
        createPortal(
          <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && batch.phase !== "run" && cancel()}>
            <div class="modal-card apkdrop-card" role="dialog" aria-label="Install APK">
              <div class="modal-header">
                <h2>
                  {batch.phase === "stage"
                    ? `Reading files for ${batch.label}`
                    : batch.phase === "confirm"
                      ? `Install ${batch.apps.length === 1 ? "this app" : `${batch.apps.length} apps`} on ${batch.label}?`
                      : batch.phase === "run"
                        ? `Installing on ${batch.label}`
                        : `Install on ${batch.label}`}
                </h2>
              </div>
              <ul class="apkdrop-list">
                {pending.map((u) => (
                  <li key={u.id} class={`apkdrop-item ${u.status}`}>
                    <div class="apkdrop-row">
                      <span class="apkdrop-name" title={u.file.name}>{u.file.name}</span>
                      <span class="apkdrop-size">{fmtSize(u.file.size)}</span>
                    </div>
                    <div class="apkdrop-state">
                      {(u.status === "up" || u.status === "read") && <div class="apkdrop-bar"><div style={{ width: `${u.pct}%` }} /></div>}
                      <span>
                        {u.status === "wait" && "waiting"}
                        {u.status === "up" && `uploading ${u.pct}%`}
                        {u.status === "read" && "reading..."}
                        {u.status === "err" && u.message}
                      </span>
                    </div>
                  </li>
                ))}
                {batch.apps.map((a) => {
                  const rel = relationText(a.info);
                  return (
                    <li key={a.info.package} class={`apkdrop-item app ${a.status}`}>
                      <div class="apkdrop-app">
                        <AppIcon icon={a.info.icon} />
                        <div class="apkdrop-meta">
                          <div class="apkdrop-title" title={titleOf(a.info)}>{titleOf(a.info)}</div>
                          <div class="apkdrop-pkg" title={a.info.package}>{a.info.package}</div>
                          <div class="apkdrop-ver">
                            {rel && <span class={`apkdrop-rel ${a.info.device?.relation ?? ""}`}>{rel}</span>}
                            {!rel && <span>{versionText(a.info)}</span>}
                          </div>
                          <div class="apkdrop-sub">{contentsText(a.info)}</div>
                          {a.info.min_sdk !== null && (
                            <div class="apkdrop-sub">
                              Android {a.info.min_sdk}+ (API){a.info.abis.length ? `, ${a.info.abis.join(", ")}` : ""}
                            </div>
                          )}
                        </div>
                      </div>
                      {issuesOf(a.info).map((i) => (
                        <div key={i.text} class={`apkdrop-issue ${i.level}`}>{i.text}</div>
                      ))}
                      {a.info.notes.map((n) => (
                        <div key={n} class="apkdrop-sub">{n}</div>
                      ))}
                      {batch.phase !== "confirm" && batch.phase !== "stage" && (
                        <div class="apkdrop-state">
                          {a.status === "install" && <div class="apkdrop-bar busy"><div /></div>}
                          <span>
                            {a.status === "install" && "installing..."}
                            {a.status === "ok" && (a.message || "installed")}
                            {a.status === "err" && a.message}
                          </span>
                          {a.code && <small>{a.code}</small>}
                          {(a.warnings ?? []).map((w) => <small key={w}>{w}</small>)}
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>
              {batch.phase === "confirm" && (
                <div class="apkdrop-ask">
                  <label class="apkdrop-opt">
                    <span class="switch">
                      <input type="checkbox" checked={batch.grant} onChange={(e) => toggle("grant", e.currentTarget.checked)} />
                      <span class="switch-track" />
                    </span>
                    <span>Grant all permissions</span>
                  </label>
                  {(hasDowngrade || batch.downgrade) && (
                    <label class="apkdrop-opt">
                      <span class="switch">
                        <input type="checkbox" checked={batch.downgrade} onChange={(e) => toggle("downgrade", e.currentTarget.checked)} />
                        <span class="switch-track" />
                      </span>
                      <span>Allow downgrade</span>
                    </label>
                  )}
                  <label class="apkdrop-opt">
                    <span class="switch">
                      <input type="checkbox" checked={dontAsk} onChange={(e) => setDontAsk(e.currentTarget.checked)} />
                      <span class="switch-track" />
                    </span>
                    <span>Don't ask again</span>
                  </label>
                  {dontAsk && (
                    <div class="segmented" role="group" aria-label="Don't ask again">
                      <button class={scope === "session" ? "seg-btn active" : "seg-btn"} onClick={() => setScope("session")}>
                        <span>This session</span>
                      </button>
                      <button class={scope === "always" ? "seg-btn active" : "seg-btn"} onClick={() => setScope("always")}>
                        <span>Always</span>
                      </button>
                    </div>
                  )}
                  {dontAsk && scope === "always" && <small>Undo this in the device's Settings tab.</small>}
                </div>
              )}
              <div class="modal-actions">
                {batch.phase === "stage" && <button class="btn" onClick={cancel}><BtnIcon name="x" />Cancel</button>}
                {batch.phase === "confirm" && (
                  <>
                    <button class="btn" onClick={cancel}><BtnIcon name="x" />Cancel</button>
                    <button class="btn primary" disabled={everyBlocked || !batch.apps.length} onClick={start}><BtnIcon name="download" />Install</button>
                  </>
                )}
                {batch.phase === "done" && batch.apps.some((a) => a.status === "err" && a.info.device?.relation === "downgrade" && !batch.downgrade) && (
                  <button class="btn" onClick={retry}><BtnIcon name="rotateCw" />Allow downgrade</button>
                )}
                {batch.phase === "done" && <button class="btn primary" onClick={close}><BtnIcon name="x" />Close</button>}
              </div>
            </div>
          </div>,
          root,
        )}
    </>
  );
}

/** Settings tab: whether a dropped APK asks for confirmation. */
export function InstallPrefs() {
  const [mode, setMode] = useState<ConfirmMode>(confirmMode());
  useEffect(() => {
    const on = () => setMode(confirmMode());
    window.addEventListener(CONFIRM_CHANGED, on);
    return () => window.removeEventListener(CONFIRM_CHANGED, on);
  }, []);
  return (
    <div class="settings-group">
      <h3>Install by drag and drop</h3>
      <div class="settings-card">
        <div class="setting-row">
          <div class="setting-main">
            <div class="setting-text">
              <div class="setting-label">Ask before installing dropped APKs</div>
              <div class="setting-hint">
                {mode === "ask"
                  ? "Drop an APK on a device to install it."
                  : mode === "session"
                    ? "Not asking until this browser session ends."
                    : "Not asking (saved in this browser)."}
              </div>
            </div>
            <div class="setting-ctl">
              <label class="switch">
                <input type="checkbox" checked={mode === "ask"} onChange={(e) => setConfirmMode(e.currentTarget.checked ? "ask" : "always")} />
                <span class="switch-track" />
              </label>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
