import { createPortal } from "preact/compat";
import { useEffect, useRef, useState } from "preact/hooks";
import "./ApkDrop.css";
import {
  APPS_CHANGED,
  CONFIRM_CHANGED,
  classify,
  confirmMode,
  fmtSize,
  setConfirmMode,
  type ConfirmMode,
} from "../apkDrop";
import { usePortalRoot } from "../portal";
import { toast } from "../toast";

type Status = "wait" | "up" | "install" | "ok" | "err" | "skip";

interface Item {
  id: number;
  file: File;
  status: Status;
  pct: number;
  message?: string;
  code?: string;
  /** The hub's hint at a flag that would fix a failure. */
  retry?: string;
  downgrade?: boolean;
}

interface Batch {
  device: string;
  label: string;
  phase: "confirm" | "run" | "done";
  items: Item[];
}

interface Hover {
  rect: DOMRect;
  text: string;
  ok: boolean;
}

let nextId = 1;

const hasFiles = (e: DragEvent) => Array.from(e.dataTransfer?.types ?? []).includes("Files");
const targetOf = (e: Event) => (e.target as Element | null)?.closest?.("[data-drop-device]") as HTMLElement | null;

/** Streams `file` to the hub; resolves with the HTTP status and JSON body. */
function upload(
  url: string,
  file: File,
  on: { progress: (pct: number) => void; sent: () => void },
  xhrRef: { current: XMLHttpRequest | null },
): Promise<{ status: number; body: Record<string, unknown> }> {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhrRef.current = xhr;
    xhr.open("POST", url);
    xhr.setRequestHeader("content-type", "application/vnd.android.package-archive");
    xhr.upload.onprogress = (e) => e.lengthComputable && on.progress(Math.round((e.loaded / e.total) * 100));
    xhr.upload.onload = on.sent;
    xhr.onerror = () => reject(new Error("network error"));
    xhr.onabort = () => reject(new Error("cancelled"));
    xhr.onload = () => {
      let body: Record<string, unknown> = {};
      try {
        body = JSON.parse(xhr.responseText);
      } catch {
        body = { error: `HTTP ${xhr.status}` };
      }
      resolve({ status: xhr.status, body });
    };
    xhr.send(file);
  });
}

/**
 * Drop APKs on anything marked with `dropTarget()` (device cards, sidebar
 * rows, the Apps tab, the screen): highlights the target while files are
 * dragged over it, asks for confirmation (unless switched off) and installs
 * the files one after the other with a progress list.
 */
export function ApkDropHost() {
  const [hover, setHover] = useState<Hover | null>(null);
  const [batch, setBatch] = useState<Batch | null>(null);
  const [dontAsk, setDontAsk] = useState(false);
  const [scope, setScope] = useState<Exclude<ConfirmMode, "ask">>("session");
  const root = usePortalRoot();
  const ref = useRef<Batch | null>(null);
  const running = useRef(false);
  const cancelled = useRef(false);
  const xhr = useRef<XMLHttpRequest | null>(null);
  const current = useRef<HTMLElement | null>(null);

  const set = (b: Batch | null) => {
    ref.current = b;
    setBatch(b);
  };
  const patch = (id: number, p: Partial<Item>) => {
    const b = ref.current;
    if (b) set({ ...b, items: b.items.map((i) => (i.id === id ? { ...i, ...p } : i)) });
  };

  const run = async () => {
    if (running.current || !ref.current) return;
    running.current = true;
    cancelled.current = false;
    set({ ...ref.current, phase: "run" });
    const device = ref.current.device;
    for (;;) {
      const item = ref.current?.items.find((i) => i.status === "wait");
      if (!item || cancelled.current) break;
      patch(item.id, { status: "up", pct: 0, message: undefined, code: undefined, retry: undefined });
      const q = new URLSearchParams({ name: item.file.name });
      if (item.downgrade) q.set("downgrade", "1");
      try {
        const r = await upload(
          `/api/devices/${encodeURIComponent(device)}/install?${q}`,
          item.file,
          { progress: (pct) => patch(item.id, { pct }), sent: () => patch(item.id, { status: "install", pct: 100 }) },
          xhr,
        );
        if (r.status === 200 && r.body.ok) {
          patch(item.id, { status: "ok", message: "installed" });
          window.dispatchEvent(new CustomEvent(APPS_CHANGED, { detail: device }));
        } else {
          patch(item.id, {
            status: "err",
            message: String(r.body.message ?? r.body.error ?? `HTTP ${r.status}`),
            code: r.body.code ? String(r.body.code) : undefined,
            retry: r.body.retry ? String(r.body.retry) : undefined,
          });
        }
      } catch (err) {
        patch(item.id, { status: "err", message: err instanceof Error ? err.message : String(err) });
      }
    }
    for (const i of ref.current?.items ?? []) if (i.status === "wait") patch(i.id, { status: "skip", message: "cancelled" });
    running.current = false;
    const b = ref.current;
    if (!b) return;
    set({ ...b, phase: "done" });
    if (b.items.every((i) => i.status === "ok")) {
      toast(b.items.length === 1 ? `Installed ${b.items[0].file.name} on ${b.label}` : `Installed ${b.items.length} apps on ${b.label}`, "ok");
      set(null);
    }
  };

  const dropped = (device: string, label: string, files: File[]) => {
    const items = files.map<Item>((file) => ({ id: nextId++, file, status: "wait", pct: 0 }));
    const b = ref.current;
    if (b && b.device === device && b.phase !== "done") {
      set({ ...b, items: [...b.items, ...items] });
      if (b.phase === "run") return;
    } else if (b?.phase === "run") {
      toast(`An install on ${b.label} is still running`, "info");
      return;
    } else {
      set({ device, label, phase: "confirm", items });
    }
    if (confirmMode() !== "ask") void run();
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
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && set(null);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [batch?.phase]);

  const start = () => {
    if (dontAsk) setConfirmMode(scope);
    void run();
  };
  const cancel = () => {
    cancelled.current = true;
    xhr.current?.abort();
  };
  const retry = (item: Item) => {
    patch(item.id, { status: "wait", downgrade: item.retry === "downgrade" || item.downgrade });
    void run();
  };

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
          <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && batch.phase !== "run" && set(null)}>
            <div class="modal-card apkdrop-card" role="dialog" aria-label="Install APK">
              <div class="modal-header">
                <h2>
                  {batch.phase === "confirm"
                    ? `Install ${batch.items.length === 1 ? "this app" : `${batch.items.length} apps`} on ${batch.label}?`
                    : batch.phase === "run"
                      ? `Installing on ${batch.label}`
                      : `Install on ${batch.label}`}
                </h2>
              </div>
              <ul class="apkdrop-list">
                {batch.items.map((i) => (
                  <li key={i.id} class={`apkdrop-item ${i.status}`}>
                    <div class="apkdrop-row">
                      <span class="apkdrop-name" title={i.file.name}>{i.file.name}</span>
                      <span class="apkdrop-size">{fmtSize(i.file.size)}</span>
                    </div>
                    {batch.phase !== "confirm" && (
                      <div class="apkdrop-state">
                        {(i.status === "up" || i.status === "install") && (
                          <div class="apkdrop-bar"><div style={{ width: `${i.pct}%` }} /></div>
                        )}
                        <span>
                          {i.status === "wait" && "waiting"}
                          {i.status === "up" && `uploading ${i.pct}%`}
                          {i.status === "install" && "installing..."}
                          {i.status === "ok" && "installed"}
                          {(i.status === "err" || i.status === "skip") && i.message}
                        </span>
                        {i.status === "err" && i.code && <small>{i.code}</small>}
                        {i.status === "err" && i.retry === "downgrade" && batch.phase === "done" && (
                          <button class="btn" onClick={() => retry(i)}>Allow downgrade</button>
                        )}
                      </div>
                    )}
                  </li>
                ))}
              </ul>
              {batch.phase === "confirm" && (
                <div class="apkdrop-ask">
                  <label class="apkdrop-check">
                    <input type="checkbox" checked={dontAsk} onChange={(e) => setDontAsk(e.currentTarget.checked)} />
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
                {batch.phase === "confirm" && (
                  <>
                    <button class="btn" onClick={() => set(null)}>Cancel</button>
                    <button class="btn primary" onClick={start}>Install</button>
                  </>
                )}
                {batch.phase === "run" && <button class="btn" onClick={cancel}>Cancel</button>}
                {batch.phase === "done" && <button class="btn primary" onClick={() => set(null)}>Close</button>}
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
