import { Fragment, type ComponentChildren, type TargetedTouchEvent } from "preact";
import { createPortal } from "preact/compat";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { toast, withToast } from "../toast";
import "./FileExplorer.css";
import { portalRoot } from "../portal";
import { BtnIcon } from "../icons";

/** The slice of a device the explorer needs (see `DeviceView` in App.tsx). */
export interface ExplorerDevice {
  id: string;
  label: string;
  online: boolean;
  form_factor?: string;
  image_url?: string | null;
  model: string | null;
}

interface Entry {
  name: string;
  type: "file" | "dir" | "link" | "other";
  size: number;
  mtime: number;
  mode: string;
  link?: boolean;
}

interface Root {
  id: string;
  label: string;
  path: string;
}

interface Listing {
  path: string;
  entries: Entry[];
}

type SortKey = "name" | "size" | "mtime";

export const DEFAULT_PATH = "/sdcard";

const ICONS = {
  folder: <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />,
  file: (
    <>
      <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" />
      <path d="M14 3v5h5" />
    </>
  ),
  image: (
    <>
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <circle cx="9" cy="10" r="1.6" />
      <path d="m21 16-5-5-9 9" />
    </>
  ),
  video: (
    <>
      <rect x="3" y="5" width="18" height="14" rx="2" />
      <path d="m10 9 5 3-5 3z" />
    </>
  ),
  audio: (
    <>
      <path d="M9 18V5l11-2v13" />
      <circle cx="6" cy="18" r="3" />
      <circle cx="17" cy="16" r="3" />
    </>
  ),
  archive: (
    <>
      <rect x="3" y="3" width="18" height="5" rx="1" />
      <path d="M5 8v11a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8M10 12h4" />
    </>
  ),
  apk: (
    <>
      <path d="M21 8 12 3 3 8v8l9 5 9-5z" />
      <path d="m3 8 9 5 9-5M12 13v8" />
    </>
  ),
  link: <path d="M10 13a5 5 0 0 0 7 0l3-3a5 5 0 0 0-7-7l-1 1M14 11a5 5 0 0 0-7 0l-3 3a5 5 0 0 0 7 7l1-1" />,
  up: <path d="M12 19V5M5 12l7-7 7 7" />,
  refresh: <path d="M3 12a9 9 0 0 1 15-6.7L21 8M21 3v5h-5M21 12a9 9 0 0 1-15 6.7L3 16M3 21v-5h5" />,
  upload: <path d="M12 16V4M6 10l6-6 6 6M4 20h16" />,
  download: <path d="M12 4v12M6 10l6 6 6-6M4 20h16" />,
  folderPlus: (
    <>
      <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
      <path d="M12 10v6M9 13h6" />
    </>
  ),
  edit: <path d="M12 20h9M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z" />,
  trash: <path d="M3 6h18M8 6V4h8v2M19 6l-1 14H6L5 6M10 11v6M14 11v6" />,
  copy: (
    <>
      <rect x="9" y="9" width="11" height="11" rx="2" />
      <path d="M5 15V5a2 2 0 0 1 2-2h8" />
    </>
  ),
  open: <path d="M14 3h7v7M21 3l-9 9M19 14v5a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h5" />,
  drive: (
    <>
      <rect x="3" y="13" width="18" height="7" rx="2" />
      <path d="M5 13l2-8h10l2 8M7 16.5h.01" />
    </>
  ),
  phone: (
    <>
      <rect x="6" y="2" width="12" height="20" rx="2.5" />
      <path d="M12 18h.01" />
    </>
  ),
  tablet: (
    <>
      <rect x="3" y="4" width="18" height="16" rx="2.5" />
      <path d="M18 12h.01" />
    </>
  ),
  tv: (
    <>
      <rect x="2" y="3" width="20" height="11" rx="2" />
      <path d="M12 14v2.5" />
      <rect x="7" y="17" width="10" height="4" rx="1.6" />
      <path d="M15 19h.01" />
    </>
  ),
  sd: <path d="M7 3h8l4 4v12a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM9 7v3M12 7v3M15 7v3" />,
  root: <path d="M5 9h14M5 15h14M10 3 8 21M16 3l-2 18" />,
  chev: <path d="m9 6 6 6-6 6" />,
  check: <path d="M20 6 9 17l-5-5" />,
  move: <path d="M5 12h14M13 6l6 6-6 6M5 6v12" />,
  sidebar: (
    <>
      <rect x="3" y="3" width="18" height="18" rx="2" />
      <path d="M9 3v18" />
    </>
  ),
  search: (
    <>
      <circle cx="11" cy="11" r="7" />
      <path d="m20 20-3.5-3.5" />
    </>
  ),
  play: <path d="m7 4 13 8-13 8z" />,
} as const;

type IconName = keyof typeof ICONS;

export function FxIcon({ name, size = 16 }: { name: IconName; size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="2"
      stroke-linecap="round"
      stroke-linejoin="round"
      aria-hidden="true"
    >
      {ICONS[name]}
    </svg>
  );
}

const EXT = {
  image: ["jpg", "jpeg", "png", "gif", "webp", "bmp", "heic", "avif"],
  video: ["mp4", "mkv", "webm", "mov", "avi", "3gp", "m4v"],
  audio: ["mp3", "flac", "ogg", "opus", "wav", "m4a", "aac"],
  archive: ["zip", "tar", "gz", "tgz", "xz", "7z", "rar", "bz2", "zst"],
  apk: ["apk", "apks", "xapk"],
};

/** Kinds the browser can show in a preview. */
const PREVIEWABLE = ["image", "video", "audio"] as const;

type PreviewKind = "image" | "video" | "audio" | "pdf" | "text" | "file";

/** Shown as text in the viewer (first MB). */
const TEXT_EXT = [
  "txt", "log", "md", "json", "xml", "csv", "tsv", "yaml", "yml", "toml", "ini", "conf", "cfg",
  "properties", "prop", "sh", "py", "js", "ts", "kt", "java", "c", "h", "cpp", "rs", "go", "lua",
  "sql", "html", "htm", "css", "nfo", "srt", "vtt", "env", "gradle", "rc",
];

const TEXT_LIMIT = 1024 * 1024;

function previewKind(e: Entry): PreviewKind {
  const k = fileKind(e);
  if ((PREVIEWABLE as readonly string[]).includes(k)) return k as PreviewKind;
  const x = ext(e.name);
  if (x === "pdf") return "pdf";
  if (TEXT_EXT.includes(x) || (!x && e.size < TEXT_LIMIT)) return "text";
  return "file";
}

/** The first MB of a file, decoded as UTF-8. */
function TextView({ src }: { src: string }) {
  const [text, setText] = useState<string | null>(null);
  const [cut, setCut] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    const ctl = new AbortController();
    void (async () => {
      try {
        const res = await fetch(src, { signal: ctl.signal });
        if (!res.ok || !res.body) throw new Error(`HTTP ${res.status}`);
        const reader = res.body.getReader();
        const chunks: Uint8Array[] = [];
        let got = 0;
        for (;;) {
          const { done, value } = await reader.read();
          if (done) break;
          chunks.push(value);
          got += value.length;
          if (got >= TEXT_LIMIT) {
            setCut(true);
            void reader.cancel();
            break;
          }
        }
        const all = new Uint8Array(Math.min(got, TEXT_LIMIT));
        let at = 0;
        for (const c of chunks) {
          const take = Math.min(c.length, all.length - at);
          all.set(c.subarray(0, take), at);
          at += take;
          if (at >= all.length) break;
        }
        setText(new TextDecoder().decode(all));
      } catch (e) {
        if (!ctl.signal.aborted) setErr(e instanceof Error ? e.message : String(e));
      }
    })();
    return () => ctl.abort();
  }, [src]);
  if (err) return <div class="fx-text-msg">Could not load the file: {err}</div>;
  if (text === null) return <div class="fx-text-msg">Loading…</div>;
  return (
    <div class="fx-text">
      <pre>{text}</pre>
      {cut && <div class="fx-text-msg">Only the first MB is shown: download the file for the rest.</div>}
    </div>
  );
}

function ext(name: string): string {
  const i = name.lastIndexOf(".");
  return i > 0 ? name.slice(i + 1).toLowerCase() : "";
}

function fileKind(e: Entry): IconName {
  if (e.type === "dir") return "folder";
  if (e.type === "link") return "link";
  const x = ext(e.name);
  for (const k of ["image", "video", "audio", "archive", "apk"] as const) {
    if (EXT[k].includes(x)) return k;
  }
  return "file";
}

function fmtSize(b: number): string {
  if (b < 1024) return `${b} B`;
  const u = ["KB", "MB", "GB", "TB"];
  let v = b / 1024;
  let i = 0;
  while (v >= 1024 && i < u.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v >= 100 ? v.toFixed(0) : v.toFixed(1)} ${u[i]}`;
}

function fmtDate(sec: number): string {
  if (!sec) return "";
  return new Date(sec * 1000).toLocaleString(undefined, {
    year: "numeric",
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function joinPath(dir: string, name: string): string {
  return dir === "/" ? `/${name}` : `${dir}/${name}`;
}

function parentOf(path: string): string {
  const i = path.lastIndexOf("/");
  return i <= 0 ? "/" : path.slice(0, i);
}

/** Resolve `.`/`..` and duplicate slashes; a relative path hangs off `base`. */
function normalize(raw: string, base: string): string {
  const full = raw.startsWith("/") ? raw : `${base}/${raw}`;
  const out: string[] = [];
  for (const p of full.split("/")) {
    if (!p || p === ".") continue;
    if (p === "..") out.pop();
    else out.push(p);
  }
  return `/${out.join("/")}`;
}

const dev = (id: string) => `/api/devices/${encodeURIComponent(id)}`;
const q = (path: string) => `path=${encodeURIComponent(path)}`;
const downloadUrl = (id: string, path: string, inline = false) =>
  `${dev(id)}/files/download?${q(path)}${inline ? "&inline=1" : ""}`;

const thumbUrl = (id: string, path: string, e: Entry) =>
  `${dev(id)}/files/thumb?${q(path)}&v=${e.size}-${e.mtime}`;

/** A picture's thumbnail, loaded when scrolled into view; the icon until then or if it fails. */
function Thumb({ src, fallback }: { src: string; fallback: ComponentChildren }) {
  const [state, setState] = useState<"loading" | "ok" | "failed">("loading");
  useEffect(() => setState("loading"), [src]);
  if (state === "failed") return <>{fallback}</>;
  return (
    <>
      {state === "loading" && fallback}
      <img
        class={state === "ok" ? "fx-thumb" : "fx-thumb loading"}
        src={src}
        alt=""
        loading="lazy"
        decoding="async"
        onLoad={() => setState("ok")}
        onError={() => setState("failed")}
      />
    </>
  );
}

type ColWidths = { size: number; date: number };
const COLS_KEY = "adbhub.fx.cols";
const COLS_DEFAULT: ColWidths = { size: 92, date: 200 };
const COL_MIN = 56;
const COL_MAX = 420;

function loadCols(): ColWidths {
  try {
    const v = JSON.parse(localStorage.getItem(COLS_KEY) ?? "null") as Partial<ColWidths> | null;
    if (v && typeof v.size === "number" && typeof v.date === "number") return v as ColWidths;
  } catch {
    // ignore a broken value
  }
  return COLS_DEFAULT;
}

/**
 * Drag handle on the left edge of a right-hand column: dragging left
 * widens it (Name takes what is left). Double-click resets.
 */
function ColHandle({
  col,
  cols,
  setCols,
}: {
  col: keyof ColWidths;
  cols: ColWidths;
  setCols: (c: ColWidths) => void;
}) {
  return (
    <span
      class="fx-col-handle"
      role="separator"
      aria-orientation="vertical"
      title="Drag to resize, double-click to reset"
      onClick={(e) => e.stopPropagation()}
      onDblClick={(e) => {
        e.stopPropagation();
        const next = { ...cols, [col]: COLS_DEFAULT[col] };
        setCols(next);
        localStorage.setItem(COLS_KEY, JSON.stringify(next));
      }}
      onPointerDown={(e) => {
        e.preventDefault();
        e.stopPropagation();
        const el = e.currentTarget as HTMLElement;
        el.setPointerCapture(e.pointerId);
        el.classList.add("active");
        const startX = e.clientX;
        const start = cols[col];
        let next = cols;
        const move = (ev: PointerEvent) => {
          const w = Math.round(Math.min(COL_MAX, Math.max(COL_MIN, start + (startX - ev.clientX))));
          next = { ...cols, [col]: w };
          setCols(next);
        };
        const up = () => {
          el.classList.remove("active");
          el.removeEventListener("pointermove", move);
          el.removeEventListener("pointerup", up);
          el.removeEventListener("pointercancel", up);
          localStorage.setItem(COLS_KEY, JSON.stringify(next));
        };
        el.addEventListener("pointermove", move);
        el.addEventListener("pointerup", up);
        el.addEventListener("pointercancel", up);
      }}
    />
  );
}

/** The bits of the File and Directory Entries API a folder drop needs. */
interface FsEntry {
  isFile: boolean;
  isDirectory: boolean;
  name: string;
  file?: (ok: (f: File) => void, err: (e: unknown) => void) => void;
  createReader?: () => { readEntries: (ok: (e: FsEntry[]) => void, err: (e: unknown) => void) => void };
}

/** Walk a dropped entry; files land in `files` with their folder (relative) in `rel`. */
async function collect(e: FsEntry, dir: string, files: File[], rel: string[]): Promise<void> {
  if (e.isFile && e.file) {
    files.push(await new Promise<File>((ok, err) => e.file!(ok, err)));
    rel.push(dir);
    return;
  }
  if (!e.isDirectory || !e.createReader) return;
  const sub = dir ? `${dir}/${e.name}` : e.name;
  const reader = e.createReader();
  // readEntries returns batches until an empty one.
  for (;;) {
    const batch = await new Promise<FsEntry[]>((ok, err) => reader.readEntries(ok, err));
    if (batch.length === 0) break;
    for (const c of batch) await collect(c, sub, files, rel);
  }
}

async function api<T>(url: string, init?: RequestInit): Promise<T> {
  const res = await fetch(url, init);
  const body = await res.json().catch(() => ({}));
  if (!res.ok) {
    const err = new Error((body as { error?: string }).error || `HTTP ${res.status}`);
    (err as Error & { status?: number }).status = res.status;
    throw err;
  }
  return body as T;
}

const postJson = (url: string, body: unknown): Promise<unknown> =>
  api(url, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });

// ---------------------------------------------------------------------------
// Dialogs
// ---------------------------------------------------------------------------

function Modal({
  title,
  onClose,
  closeX = false,
  children,
}: {
  title: string;
  onClose: () => void;
  /** An "x" in the header instead of a Close button in the footer. */
  closeX?: boolean;
  children: ComponentChildren;
}) {
  useEffect(() => {
    const on = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", on);
    return () => window.removeEventListener("keydown", on);
  }, [onClose]);
  return createPortal(
    <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && onClose()}>
      <div class="modal-card fx-modal" role="dialog" aria-label={title}>
        <div class="modal-header">
          <h2>{title}</h2>
          {closeX && (
            <button class="btn icon-only" title="Close (Esc)" aria-label="Close" onClick={onClose}>
              <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M18 6 6 18M6 6l12 12" /></svg>
            </button>
          )}
        </div>
        {children}
      </div>
    </div>,
    portalRoot(),
  );
}

interface Ask {
  kind: "confirm" | "prompt";
  title: string;
  body?: ComponentChildren;
  danger?: boolean;
  confirm: string;
  value?: string;
  resolve: (v: string | boolean | null) => void;
}

function AskDialog({ ask, onDone }: { ask: Ask; onDone: () => void }) {
  const [value, setValue] = useState(ask.value ?? "");
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    const el = input.current;
    if (!el) return;
    el.focus();
    // Select the name without its extension.
    const dot = el.value.lastIndexOf(".");
    el.setSelectionRange(0, dot > 0 ? dot : el.value.length);
  }, []);
  const finish = (v: string | boolean | null) => {
    ask.resolve(v);
    onDone();
  };
  const submit = () => {
    if (ask.kind === "prompt") {
      const v = value.trim();
      if (v) finish(v);
    } else finish(true);
  };
  return (
    <Modal title={ask.title} onClose={() => finish(ask.kind === "prompt" ? null : false)}>
      {ask.body}
      {ask.kind === "prompt" && (
        <input
          ref={input}
          class="search-input fx-input"
          value={value}
          onInput={(e) => setValue((e.target as HTMLInputElement).value)}
          onKeyDown={(e) => e.key === "Enter" && submit()}
          spellcheck={false}
          autocapitalize="off"
        />
      )}
      <div class="modal-actions">
        <button class="btn" onClick={() => finish(ask.kind === "prompt" ? null : false)}>
          <BtnIcon name="x" />
          Cancel
        </button>
        <button
          class={ask.danger ? "btn danger" : "btn primary"}
          disabled={ask.kind === "prompt" && !value.trim()}
          onClick={submit}
        >
          <BtnIcon name={ask.danger ? "trash" : "check"} />
          {ask.confirm}
        </button>
      </div>
    </Modal>
  );
}

/**
 * A picture that zooms and pans: wheel or pinch to zoom (around the
 * pointer), drag to pan once zoomed, double-click / double-tap to toggle
 * 2.5x. Swipes at 1x step to the previous / next file.
 */
function ZoomImage({ src, alt, onSwipe }: { src: string; alt: string; onSwipe?: (dir: -1 | 1) => void }) {
  const boxRef = useRef<HTMLDivElement>(null);
  const [view, setView] = useState({ s: 1, x: 0, y: 0 });
  const viewRef = useRef(view);
  viewRef.current = view;
  const pointers = useRef(new Map<number, { x: number; y: number }>());
  const gesture = useRef<{ dist: number; s: number; cx: number; cy: number; x: number; y: number; startX: number; startY: number; moved: boolean } | null>(null);
  const lastTap = useRef(0);

  useEffect(() => setView({ s: 1, x: 0, y: 0 }), [src]);

  /** Zoom to scale `s` keeping the point (px, py) (relative to the box centre) still. */
  const zoomAt = (s: number, px: number, py: number) => {
    const v = viewRef.current;
    const ns = Math.min(8, Math.max(1, s));
    if (ns === 1) return setView({ s: 1, x: 0, y: 0 });
    const k = ns / v.s;
    setView({ s: ns, x: px - (px - v.x) * k, y: py - (py - v.y) * k });
  };
  const rel = (cx: number, cy: number) => {
    const r = boxRef.current!.getBoundingClientRect();
    return { px: cx - r.left - r.width / 2, py: cy - r.top - r.height / 2 };
  };

  return (
    <div
      ref={boxRef}
      class={view.s > 1 ? "fx-zoom zoomed" : "fx-zoom"}
      onWheel={(e) => {
        e.preventDefault();
        const { px, py } = rel(e.clientX, e.clientY);
        zoomAt(viewRef.current.s * Math.exp(-e.deltaY * 0.0022), px, py);
      }}
      onDblClick={(e) => {
        const { px, py } = rel(e.clientX, e.clientY);
        zoomAt(viewRef.current.s > 1 ? 1 : 2.5, px, py);
      }}
      onPointerDown={(e) => {
        (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
        pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
        const pts = [...pointers.current.values()];
        const v = viewRef.current;
        if (pts.length === 2) {
          const cx = (pts[0].x + pts[1].x) / 2;
          const cy = (pts[0].y + pts[1].y) / 2;
          gesture.current = {
            dist: Math.hypot(pts[0].x - pts[1].x, pts[0].y - pts[1].y),
            s: v.s, cx, cy, x: v.x, y: v.y, startX: cx, startY: cy, moved: true,
          };
        } else if (pts.length === 1) {
          gesture.current = { dist: 0, s: v.s, cx: e.clientX, cy: e.clientY, x: v.x, y: v.y, startX: e.clientX, startY: e.clientY, moved: false };
        }
      }}
      onPointerMove={(e) => {
        if (!pointers.current.has(e.pointerId)) return;
        pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
        const g = gesture.current;
        if (!g) return;
        const pts = [...pointers.current.values()];
        if (pts.length >= 2 && g.dist > 0) {
          const dist = Math.hypot(pts[0].x - pts[1].x, pts[0].y - pts[1].y);
          const cx = (pts[0].x + pts[1].x) / 2;
          const cy = (pts[0].y + pts[1].y) / 2;
          const ns = Math.min(8, Math.max(1, (g.s * dist) / g.dist));
          const { px, py } = rel(g.cx, g.cy);
          const k = ns / g.s;
          setView(
            ns === 1
              ? { s: 1, x: 0, y: 0 }
              : { s: ns, x: px - (px - g.x) * k + (cx - g.cx), y: py - (py - g.y) * k + (cy - g.cy) },
          );
        } else if (pts.length === 1) {
          const dx = e.clientX - g.startX;
          const dy = e.clientY - g.startY;
          if (Math.abs(dx) + Math.abs(dy) > 6) g.moved = true;
          if (viewRef.current.s > 1) setView({ s: viewRef.current.s, x: g.x + dx, y: g.y + dy });
        }
      }}
      onPointerUp={(e) => {
        const g = gesture.current;
        const wasSingle = pointers.current.size === 1;
        pointers.current.delete(e.pointerId);
        if (pointers.current.size > 0) {
          // Pinch ended with one finger left: continue as a pan from here.
          const [p] = [...pointers.current.values()];
          const v = viewRef.current;
          gesture.current = { dist: 0, s: v.s, cx: p.x, cy: p.y, x: v.x, y: v.y, startX: p.x, startY: p.y, moved: true };
          return;
        }
        gesture.current = null;
        if (!g || !wasSingle) return;
        const dx = e.clientX - g.startX;
        const dy = e.clientY - g.startY;
        if (viewRef.current.s === 1 && onSwipe && Math.abs(dx) > 60 && Math.abs(dx) > Math.abs(dy) * 1.5) {
          onSwipe(dx < 0 ? 1 : -1);
          return;
        }
        // Double tap (touch): dblclick does not always fire there.
        if (!g.moved && e.pointerType === "touch") {
          const now = Date.now();
          if (now - lastTap.current < 300) {
            const { px, py } = rel(e.clientX, e.clientY);
            zoomAt(viewRef.current.s > 1 ? 1 : 2.5, px, py);
            lastTap.current = 0;
          } else lastTap.current = now;
        }
      }}
      onPointerCancel={(e) => {
        pointers.current.delete(e.pointerId);
        gesture.current = null;
      }}
    >
      <img
        src={src}
        alt={alt}
        draggable={false}
        style={{ transform: `translate(${view.x}px, ${view.y}px) scale(${view.s})` }}
      />
      {view.s > 1 && (
        <button class="btn fx-zoom-reset" onClick={() => setView({ s: 1, x: 0, y: 0 })} onPointerDown={(e) => e.stopPropagation()}>
          <BtnIcon name="rotate" />
          {Math.round(view.s * 100)}% · Reset
        </button>
      )}
    </div>
  );
}

function Preview({
  device,
  path,
  kind,
  position,
  onStep,
  onClose,
}: {
  device: string;
  path: string;
  kind: PreviewKind;
  /** Place among the previewable files of the folder, for prev / next. */
  position?: { index: number; count: number };
  onStep?: (dir: -1 | 1) => void;
  onClose: () => void;
}) {
  const src = downloadUrl(device, path, true);
  const name = path.split("/").pop() ?? path;
  const canPrev = !!onStep && !!position && position.index > 0;
  const canNext = !!onStep && !!position && position.index < position.count - 1;

  useEffect(() => {
    if (!onStep) return;
    const on = (e: KeyboardEvent) => {
      if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
      // Arrow keys seek in a focused video / audio element.
      const t = e.target as HTMLElement | null;
      if (t && (t.tagName === "VIDEO" || t.tagName === "AUDIO" || t.tagName === "INPUT")) return;
      e.preventDefault();
      if (e.key === "ArrowLeft" && canPrev) onStep(-1);
      if (e.key === "ArrowRight" && canNext) onStep(1);
    };
    window.addEventListener("keydown", on);
    return () => window.removeEventListener("keydown", on);
  }, [onStep, canPrev, canNext]);

  const title = position && position.count > 1 ? `${name}  ·  ${position.index + 1} / ${position.count}` : name;
  return (
    <Modal title={title} onClose={onClose} closeX>
      <div class="fx-preview">
        {kind === "image" && (
          <ZoomImage key={src} src={src} alt={name} onSwipe={(d) => (d < 0 ? canPrev : canNext) && onStep?.(d)} />
        )}
        {kind === "video" && <video key={src} src={src} controls autoplay />}
        {kind === "audio" && <audio key={src} src={src} controls autoplay />}
        {kind === "pdf" && <iframe key={src} class="fx-pdf" src={src} title={name} />}
        {kind === "text" && <TextView key={src} src={downloadUrl(device, path)} />}
        {kind === "file" && (
          <div class="fx-text-msg">
            No preview for this kind of file. Download it, or open it in a new tab.
          </div>
        )}
        {canPrev && (
          <button class="fx-nav prev" title="Previous (←)" aria-label="Previous file" onClick={() => onStep?.(-1)}>
            <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="m15 18-6-6 6-6" /></svg>
          </button>
        )}
        {canNext && (
          <button class="fx-nav next" title="Next (→)" aria-label="Next file" onClick={() => onStep?.(1)}>
            <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="m9 18 6-6-6-6" /></svg>
          </button>
        )}
      </div>
      <div class="modal-actions">
        {kind !== "file" && kind !== "text" ? null : (
          <a class="btn" href={src} target="_blank" rel="noopener">
            <FxIcon name="link" />
            Open in new tab
          </a>
        )}
        <a class="btn" href={downloadUrl(device, path)} download>
          <FxIcon name="download" />
          Download
        </a>
      </div>
    </Modal>
  );
}

function CopyDialog({
  from,
  entries,
  dir,
  devices,
  onClose,
  onRun,
}: {
  from: string;
  entries: Entry[];
  dir: string;
  devices: ExplorerDevice[];
  onClose: () => void;
  onRun: (to: string, toDir: string, move: boolean) => void;
}) {
  const targets = devices.filter((d) => d.online);
  const others = targets.filter((d) => d.id !== from);
  const [to, setTo] = useState(others[0]?.id ?? from);
  const [toDir, setToDir] = useState(others.length ? "/sdcard/Download" : dir);
  const [move, setMove] = useState(false);
  const folders = entries.filter((e) => e.type === "dir").length;
  const what =
    entries.length === 1
      ? entries[0].name
      : `${entries.length} items${folders ? ` (${folders} folder${folders === 1 ? "" : "s"})` : ""}`;
  return (
    <Modal title={move ? "Move" : "Copy"} onClose={onClose}>
      <div class="fx-field">
        <span class="fx-field-label">Action</span>
        <div class="fx-chips">
          <button class={move ? "fx-chip" : "fx-chip active"} onClick={() => setMove(false)}>
            <FxIcon name="copy" />
            Copy
          </button>
          <button class={move ? "fx-chip active" : "fx-chip"} onClick={() => setMove(true)}>
            <FxIcon name="move" />
            Move
          </button>
        </div>
      </div>
      <div class="fx-field">
        <span class="fx-field-label">Device</span>
        <div class="fx-chips">
          {targets.map((d) => (
            <button key={d.id} class={to === d.id ? "fx-chip active" : "fx-chip"} onClick={() => setTo(d.id)}>
              <FxIcon name={d.form_factor === "tv" ? "tv" : d.form_factor === "tablet" ? "tablet" : "phone"} />
              {d.label}
              {d.id === from && " (this one)"}
            </button>
          ))}
        </div>
      </div>
      <div class="fx-field">
        <span class="fx-field-label">Folder</span>
        <input
          class="search-input fx-input"
          value={toDir}
          spellcheck={false}
          onInput={(e) => setToDir((e.target as HTMLInputElement).value)}
        />
      </div>
      <div class="modal-msg">
        <strong>{what}</strong> from {dir}{" "}
        {to === from
          ? "are copied on the device itself."
          : "are streamed through adbhub to the other device (folders as an archive that is unpacked there)."}
        {move && " The originals are removed once the copy is in place."}
      </div>
      <div class="modal-actions">
        <button class="btn" onClick={onClose}>
          <BtnIcon name="x" />
          Cancel
        </button>
        <button
          class="btn primary"
          disabled={!to || entries.length === 0 || !toDir.trim()}
          onClick={() => onRun(to, normalize(toDir.trim(), "/sdcard"), move)}
        >
          <FxIcon name={move ? "move" : "copy"} />
          {move ? "Move" : "Copy"}
        </button>
      </div>
    </Modal>
  );
}

// ---------------------------------------------------------------------------
// Drives (the global root)
// ---------------------------------------------------------------------------

interface Storage {
  total: number;
  used: number;
  free: number;
}

function DriveCard({ device, onOpen }: { device: ExplorerDevice; onOpen: () => void }) {
  const [storage, setStorage] = useState<Storage | null>(null);
  useEffect(() => {
    setStorage(null);
    if (!device.online) return;
    let live = true;
    api<Storage>(`${dev(device.id)}/storage`)
      .then((s) => live && setStorage(s))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [device.id, device.online]);
  const pct = storage && storage.total ? Math.round((storage.used / storage.total) * 100) : 0;
  return (
    <button class="fx-drive" disabled={!device.online} onClick={onOpen} title={device.online ? `Browse ${device.label}` : `${device.label} is offline`}>
      <span class="fx-drive-img">
        {device.image_url ? (
          <img src={device.image_url} alt="" />
        ) : (
          <FxIcon name={device.form_factor === "tv" ? "tv" : device.form_factor === "tablet" ? "tablet" : "phone"} size={26} />
        )}
      </span>
      <span class="fx-drive-body">
        <span class="fx-drive-name">
          <span class={device.online ? "status-dot online" : "status-dot"} />
          {device.label}
        </span>
        <span class="fx-drive-sub">{device.model ?? (device.online ? "Online" : "Offline")}</span>
        {device.online && (
          <>
            <span class="fx-bar" aria-hidden="true">
              <span class={pct > 90 ? "fx-bar-fill warn" : "fx-bar-fill"} style={{ width: `${storage ? pct : 0}%` }} />
            </span>
            <span class="fx-drive-sub">
              {storage ? `${fmtSize(storage.free)} free of ${fmtSize(storage.total)}` : "Reading storage…"}
            </span>
          </>
        )}
      </span>
    </button>
  );
}

// ---------------------------------------------------------------------------
// Transfers
// ---------------------------------------------------------------------------

interface Transfer {
  id: number;
  name: string;
  sent: number;
  total: number;
  status: "wait" | "up" | "done" | "err";
  error?: string;
}

let transferId = 1;

function xhrUpload(
  url: string,
  file: File,
  onProgress: (sent: number) => void,
): Promise<{ status: number; error?: string }> {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open("POST", url);
    xhr.setRequestHeader("content-type", "application/octet-stream");
    xhr.upload.onprogress = (e) => onProgress(e.loaded);
    xhr.onerror = () => reject(new Error("network error"));
    xhr.onload = () => {
      let error: string | undefined;
      if (xhr.status >= 300) {
        try {
          error = JSON.parse(xhr.responseText).error;
        } catch {
          error = `HTTP ${xhr.status}`;
        }
      }
      resolve({ status: xhr.status, error });
    };
    xhr.send(file);
  });
}

function TransferPanel({ items, onClear }: { items: Transfer[]; onClear: () => void }) {
  const busy = items.some((t) => t.status === "wait" || t.status === "up");
  return (
    <div class="fx-transfers" role="status">
      <div class="fx-transfers-head">
        <FxIcon name="upload" />
        <span>{busy ? "Uploading…" : "Transfers"}</span>
        {!busy && (
          <button class="btn" onClick={onClear}>
            <BtnIcon name="eraser" />
            Clear
          </button>
        )}
      </div>
      <ul>
        {items.map((t) => (
          <li key={t.id} class={t.status}>
            <span class="fx-t-name">{t.name}</span>
            <span class="fx-t-state">
              {t.status === "err"
                ? (t.error ?? "failed")
                : t.status === "done"
                  ? "done"
                  : t.status === "wait"
                    ? "waiting"
                    : `${Math.round((t.sent / Math.max(t.total, 1)) * 100)}%`}
            </span>
            <span class="fx-bar" aria-hidden="true">
              <span
                class={t.status === "err" ? "fx-bar-fill warn" : "fx-bar-fill"}
                style={{ width: `${t.status === "done" ? 100 : Math.round((t.sent / Math.max(t.total, 1)) * 100)}%` }}
              />
            </span>
          </li>
        ))}
      </ul>
    </div>
  );
}

// ---------------------------------------------------------------------------
// The explorer
// ---------------------------------------------------------------------------

interface Props {
  devices: ExplorerDevice[];
  /** `null`: the global root listing the devices as drives. */
  deviceId: string | null;
  path: string;
  /** Global mode adds the "All devices" crumb. */
  global: boolean;
  onNavigate: (deviceId: string | null, path: string) => void;
}

interface MenuState {
  x: number;
  y: number;
  /** The entry the menu is for; null for the empty area. */
  entry: Entry | null;
}

export function FileExplorer({ devices, deviceId, path, global, onNavigate }: Props) {
  if (deviceId === null) {
    const sorted = [...devices].sort((a, b) => Number(b.online) - Number(a.online));
    return (
      <div class="fx fx-drives-view">
        <div class="fx-crumbs" aria-label="Location">
          <span class="fx-crumb current">
            <FxIcon name="drive" />
            All devices
          </span>
        </div>
        {devices.length === 0 ? (
          <div class="empty-state">
            <strong>No drives</strong>
            <span>Connect a device to browse its files.</span>
          </div>
        ) : (
          <div class="fx-drives">
            {sorted.map((d) => (
              <DriveCard key={d.id} device={d} onOpen={() => onNavigate(d.id, DEFAULT_PATH)} />
            ))}
          </div>
        )}
      </div>
    );
  }
  return (
    <DeviceFiles
      key={deviceId}
      devices={devices}
      deviceId={deviceId}
      path={path}
      global={global}
      onNavigate={onNavigate}
    />
  );
}

function DeviceFiles({ devices, deviceId, path, global, onNavigate }: Props & { deviceId: string }) {
  const device = devices.find((d) => d.id === deviceId);
  const [listing, setListing] = useState<Listing | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [roots, setRoots] = useState<Root[]>([]);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [sort, setSort] = useState<{ key: SortKey; desc: boolean }>({ key: "name", desc: false });
  const [editing, setEditing] = useState<string | null>(null);
  const [menu, setMenu] = useState<MenuState | null>(null);
  const [ask, setAsk] = useState<Ask | null>(null);
  const [preview, setPreview] = useState<{ path: string; kind: PreviewKind } | null>(null);
  const [copying, setCopying] = useState<Entry[] | null>(null);
  const [dragging, setDragging] = useState(false);
  const [transfers, setTransfers] = useState<Transfer[]>([]);
  const fileInput = useRef<HTMLInputElement>(null);
  const anchor = useRef<string | null>(null);
  const loadToken = useRef(0);
  const menuAt = useRef(0);
  const dragDepth = useRef(0);
  const queue = useRef<Promise<void>>(Promise.resolve());
  const pathRef = useRef(path);
  pathRef.current = path;

  const go = (p: string) => onNavigate(deviceId, normalize(p, path));

  const load = async (quiet = false) => {
    const token = ++loadToken.current;
    if (!quiet) setLoading(true);
    try {
      const l = await api<Listing>(`${dev(deviceId)}/files?${q(path)}`);
      if (token !== loadToken.current) return;
      setListing(l);
      setError(null);
    } catch (err) {
      if (token !== loadToken.current) return;
      setListing(null);
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      if (token === loadToken.current) setLoading(false);
    }
  };

  useEffect(() => {
    setSelected(new Set());
    setMenu(null);
    anchor.current = null;
    void load();
  }, [deviceId, path]);

  useEffect(() => {
    let live = true;
    api<{ roots: Root[] }>(`${dev(deviceId)}/files/roots`)
      .then((r) => live && setRoots(r.roots))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [deviceId]);

  useEffect(() => {
    if (!menu) return;
    // A touch long press is followed by a click that must not close it.
    const close = () => Date.now() - menuAt.current > 450 && setMenu(null);
    window.addEventListener("click", close);
    window.addEventListener("scroll", close, true);
    window.addEventListener("resize", close);
    return () => {
      window.removeEventListener("click", close);
      window.removeEventListener("scroll", close, true);
      window.removeEventListener("resize", close);
    };
  }, [menu]);

  const entries = useMemo(() => {
    const list = [...(listing?.entries ?? [])];
    const dir = sort.desc ? -1 : 1;
    list.sort((a, b) => {
      if ((a.type === "dir") !== (b.type === "dir")) return a.type === "dir" ? -1 : 1;
      if (sort.key === "size") return (a.size - b.size) * dir || a.name.localeCompare(b.name);
      if (sort.key === "mtime") return (a.mtime - b.mtime) * dir || a.name.localeCompare(b.name);
      return a.name.localeCompare(b.name, undefined, { sensitivity: "base", numeric: true }) * dir;
    });
    return list;
  }, [listing, sort]);

  const chosen = entries.filter((e) => selected.has(e.name));

  // --- asking -------------------------------------------------------------

  const askUser = (a: Omit<Ask, "resolve">) =>
    new Promise<string | boolean | null>((resolve) => setAsk({ ...a, resolve }));

  // --- actions ------------------------------------------------------------

  const open = (e: Entry) => {
    if (e.type === "dir") return go(joinPath(path, e.name));
    // Every file opens: a viewer where the browser can show it, else a
    // sheet with Download / Open in new tab.
    setPreview({ path: joinPath(path, e.name), kind: previewKind(e) });
  };

  // Prev / next in the preview: the folder's previewable files, in list order.
  const previewable = entries.filter((x) => x.type !== "dir" && previewKind(x) !== "file");
  const previewIdx = preview ? previewable.findIndex((x) => joinPath(path, x.name) === preview.path) : -1;
  const previewPos = previewIdx >= 0 ? { index: previewIdx, count: previewable.length } : null;
  const stepPreview = (dir: -1 | 1) => {
    const next = previewable[previewIdx + dir];
    if (!next) return;
    setPreview({ path: joinPath(path, next.name), kind: previewKind(next) });
    setSelected(new Set([next.name]));
  };

  const download = (list: Entry[]) => {
    if (list.length === 0) return;
    list.forEach((e, i) => {
      window.setTimeout(() => {
        const a = document.createElement("a");
        a.href = downloadUrl(deviceId, joinPath(path, e.name));
        a.download = e.type === "dir" ? `${e.name}.tar` : e.name;
        document.body.appendChild(a);
        a.click();
        a.remove();
      }, i * 350);
    });
    toast(
      list.length === 1
        ? `Downloading ${list[0].name}${list[0].type === "dir" ? " as .tar" : ""}`
        : `Downloading ${list.length} items`,
      "info",
    );
  };

  const newFolder = async () => {
    const name = (await askUser({ kind: "prompt", title: "New folder", confirm: "Create", value: "New folder" })) as
      | string
      | null;
    if (!name) return;
    await withToast(
      `Creating ${name}…`,
      () => postJson(`${dev(deviceId)}/files/mkdir`, { path: joinPath(path, name) }),
      () => ({ ok: true, text: `Created ${name}` }),
    );
    void load(true);
  };

  const rename = async (e: Entry) => {
    const name = (await askUser({ kind: "prompt", title: `Rename ${e.name}`, confirm: "Rename", value: e.name })) as
      | string
      | null;
    if (!name || name === e.name) return;
    await withToast(
      `Renaming ${e.name}…`,
      () => postJson(`${dev(deviceId)}/files/rename`, { from: joinPath(path, e.name), to: joinPath(path, name) }),
      () => ({ ok: true, text: `Renamed to ${name}` }),
    );
    void load(true);
  };

  const remove = async (list: Entry[]) => {
    if (list.length === 0) return;
    const dirs = list.filter((e) => e.type === "dir" && !e.link).length;
    const ok = await askUser({
      kind: "confirm",
      title: list.length === 1 ? `Delete ${list[0].name}?` : `Delete ${list.length} items?`,
      confirm: "Delete",
      danger: true,
      body: (
        <>
          <div class="modal-msg">
            Permanently deleted from <strong>{device?.label ?? deviceId}</strong>. This cannot be undone.
          </div>
          <ul class="admin-list">
            {list.slice(0, 8).map((e) => (
              <li key={e.name}>{e.name}{e.type === "dir" ? "/" : ""}</li>
            ))}
            {list.length > 8 && <li class="out">and {list.length - 8} more</li>}
          </ul>
          {dirs > 0 && (
            <div class="modal-msg err">
              {dirs === 1 ? "The folder" : "The folders"} and everything inside will be deleted.
            </div>
          )}
        </>
      ),
    });
    if (ok !== true) return;
    type Res = { results: { path: string; ok: boolean; error?: string }[] };
    await withToast(
      `Deleting ${list.length === 1 ? list[0].name : `${list.length} items`}…`,
      () =>
        postJson(`${dev(deviceId)}/files/delete`, {
          paths: list.map((e) => joinPath(path, e.name)),
          recursive: dirs > 0,
        }) as Promise<Res>,
      (r) => {
        const bad = r.results.filter((x) => !x.ok);
        if (bad.length === 0) return { ok: true, text: `Deleted ${r.results.length === 1 ? list[0].name : `${r.results.length} items`}` };
        return { ok: false, text: `${bad[0].path.split("/").pop()}: ${bad[0].error || "failed"}${bad.length > 1 ? ` (+${bad.length - 1} more)` : ""}` };
      },
    );
    void load(true);
  };

  const copyToDevice = async (list: Entry[], to: string, toDir: string, move: boolean) => {
    setCopying(null);
    const target = to === deviceId ? toDir : (devices.find((d) => d.id === to)?.label ?? to);
    const verb = move ? "Mov" : "Copy";
    for (const e of list) {
      const body = (overwrite: boolean) => ({
        from_device: deviceId,
        from_path: joinPath(path, e.name),
        to_device: to,
        to_dir: toDir,
        overwrite,
        move,
      });
      await withToast(
        `${verb}ing ${e.name} to ${target}…`,
        async () => {
          let r: unknown;
          try {
            r = await postJson("/api/files/copy", body(false));
          } catch (err) {
            if ((err as Error & { status?: number }).status !== 409) throw err;
            const yes = await askUser({
              kind: "confirm",
              title: `Replace ${e.name}?`,
              confirm: "Replace",
              danger: true,
              body: (
                <div class="modal-msg">
                  {toDir} on {target} already has {e.type === "dir" ? "something" : "a file"} with this name. Replacing
                  it removes what is there now.
                </div>
              ),
            });
            if (yes !== true) throw new Error(`${e.name}: skipped`);
            r = await postJson("/api/files/copy", body(true));
          }
          const warning = (r as { warning?: string } | null)?.warning;
          if (warning) toast(`${e.name}: ${warning}`, "err");
          return r;
        },
        () => ({ ok: true, text: `${move ? "Moved" : "Copied"} ${e.name} to ${target}` }),
      );
    }
    if (move || to === deviceId) void load(true);
  };

  // --- uploads ------------------------------------------------------------

  const patch = (id: number, p: Partial<Transfer>) =>
    setTransfers((ts) => ts.map((t) => (t.id === id ? { ...t, ...p } : t)));

  /** Upload files; `rel` is a sub-folder (from a dropped folder) per file. */
  const upload = (files: File[], rel: string[] = []) => {
    if (files.length === 0) return;
    const base = path;
    const items = files.map((f, i) => ({
      id: transferId++,
      file: f,
      dir: rel[i] ? joinPath(base, rel[i]) : base,
      label: rel[i] ? `${rel[i]}/${f.name}` : f.name,
    }));
    setTransfers((ts) => [
      ...ts.filter((t) => t.status === "wait" || t.status === "up"),
      ...items.map<Transfer>((i) => ({ id: i.id, name: i.label, sent: 0, total: i.file.size, status: "wait" })),
    ]);
    queue.current = queue.current.then(async () => {
      let okCount = 0;
      let failed = "";
      for (const { id, file, dir } of items) {
        patch(id, { status: "up" });
        const url = (overwrite: boolean) =>
          `${dev(deviceId)}/files/upload?${q(dir)}&name=${encodeURIComponent(file.name)}${overwrite ? "&overwrite=1" : ""}`;
        try {
          let r = await xhrUpload(url(false), file, (sent) => patch(id, { sent }));
          if (r.status === 409) {
            const yes = await askUser({
              kind: "confirm",
              title: `Replace ${file.name}?`,
              confirm: "Replace",
              danger: true,
              body: <div class="modal-msg">{dir} already has a file with this name.</div>,
            });
            if (yes !== true) {
              patch(id, { status: "err", error: "skipped" });
              continue;
            }
            patch(id, { sent: 0 });
            r = await xhrUpload(url(true), file, (sent) => patch(id, { sent }));
          }
          if (r.status >= 300) throw new Error(r.error || `HTTP ${r.status}`);
          patch(id, { status: "done", sent: file.size });
          okCount++;
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          patch(id, { status: "err", error: msg });
          failed = `${file.name}: ${msg}`;
        }
      }
      if (failed) toast(failed, "err");
      else toast(okCount === 1 ? `Uploaded ${items[0].file.name}` : `Uploaded ${okCount} files`, "ok");
      if (pathRef.current === base) void load(true);
    });
  };

  const onDrop = (ev: DragEvent) => {
    ev.preventDefault();
    dragDepth.current = 0;
    setDragging(false);
    const dt = ev.dataTransfer;
    if (!dt) return;
    // Entries must be taken synchronously, before the event ends.
    const dirs: FsEntry[] = [];
    const plain: File[] = [];
    for (let i = 0; i < dt.items.length; i++) {
      const it = dt.items[i];
      if (it.kind !== "file") continue;
      const entry = (it as DataTransferItem & { webkitGetAsEntry?: () => FsEntry | null }).webkitGetAsEntry?.();
      if (entry?.isDirectory) {
        dirs.push(entry);
        continue;
      }
      const f = it.getAsFile();
      if (f) plain.push(f);
    }
    if (dirs.length === 0) {
      upload(plain);
      return;
    }
    void (async () => {
      const files: File[] = [...plain];
      const rel: string[] = plain.map(() => "");
      try {
        for (const e of dirs) await collect(e, "", files, rel);
      } catch (err) {
        toast(`Could not read the dropped folder: ${err instanceof Error ? err.message : String(err)}`, "err");
        return;
      }
      if (files.length === 0) {
        toast("The dropped folders are empty", "info");
        return;
      }
      upload(files, rel);
    })();
  };

  // --- selection ----------------------------------------------------------

  const select = (e: Entry, ev: { ctrlKey?: boolean; metaKey?: boolean; shiftKey?: boolean }, toggle = false) => {
    setSelected((cur) => {
      const next = new Set(cur);
      if (ev.shiftKey && anchor.current) {
        const a = entries.findIndex((x) => x.name === anchor.current);
        const b = entries.findIndex((x) => x.name === e.name);
        if (a >= 0 && b >= 0) {
          next.clear();
          for (let i = Math.min(a, b); i <= Math.max(a, b); i++) next.add(entries[i].name);
          return next;
        }
      }
      if (toggle || ev.ctrlKey || ev.metaKey) {
        if (next.has(e.name)) next.delete(e.name);
        else next.add(e.name);
      } else {
        next.clear();
        next.add(e.name);
      }
      return next;
    });
    anchor.current = e.name;
  };

  const coarse = () => window.matchMedia("(pointer: coarse)").matches;

  const openMenu = (x: number, y: number, entry: Entry | null) => {
    if (entry && !selected.has(entry.name)) setSelected(new Set([entry.name]));
    const w = 230;
    menuAt.current = Date.now();
    setMenu({
      x: Math.max(8, Math.min(x, window.innerWidth - w - 8)),
      y: Math.max(8, Math.min(y, window.innerHeight - 300)),
      entry,
    });
  };

  // Long press opens the context menu on touch screens.
  const press = useRef<{ timer: number; x: number; y: number } | null>(null);
  const pressStart = (ev: TargetedTouchEvent<HTMLElement>, entry: Entry | null) => {
    const t = ev.touches[0];
    window.clearTimeout(press.current?.timer);
    press.current = {
      x: t.clientX,
      y: t.clientY,
      timer: window.setTimeout(() => {
        press.current = null;
        openMenu(t.clientX, t.clientY, entry);
      }, 520),
    };
  };
  const pressMove = (ev: TargetedTouchEvent<HTMLElement>) => {
    const p = press.current;
    const t = ev.touches[0];
    if (p && Math.hypot(t.clientX - p.x, t.clientY - p.y) > 10) {
      window.clearTimeout(p.timer);
      press.current = null;
    }
  };
  const pressEnd = () => {
    window.clearTimeout(press.current?.timer);
    press.current = null;
  };

  const onKey = (ev: KeyboardEvent) => {
    if (ask || preview || copying || (ev.target as HTMLElement).tagName === "INPUT") return;
    const idx = entries.findIndex((e) => selected.has(e.name));
    if (ev.key === "Enter" && chosen.length === 1) {
      ev.preventDefault();
      open(chosen[0]);
    } else if (ev.key === "Backspace" && path !== "/") {
      ev.preventDefault();
      go(parentOf(path));
    } else if (ev.key === "Delete" && chosen.length) {
      ev.preventDefault();
      void remove(chosen);
    } else if (ev.key === "F2" && chosen.length === 1) {
      ev.preventDefault();
      void rename(chosen[0]);
    } else if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "a") {
      ev.preventDefault();
      setSelected(new Set(entries.map((e) => e.name)));
    } else if (ev.key === "ArrowDown" || ev.key === "ArrowUp") {
      ev.preventDefault();
      const n = Math.max(0, Math.min(entries.length - 1, idx < 0 ? 0 : idx + (ev.key === "ArrowDown" ? 1 : -1)));
      if (entries[n]) {
        select(entries[n], ev);
        document.getElementById(`fx-row-${n}`)?.scrollIntoView({ block: "nearest" });
      }
    } else if (ev.key === "Escape") {
      setSelected(new Set());
    }
  };

  // --- rendering ----------------------------------------------------------

  const segs = path.split("/").filter(Boolean);
  const crumbPath = (i: number) => `/${segs.slice(0, i + 1).join("/")}`;
  const [cols, setCols] = useState<ColWidths>(loadCols);

  const sortBtn = (key: SortKey, label: string) => (
    <button
      class={sort.key === key ? "fx-sort active" : "fx-sort"}
      onClick={() => setSort((s) => ({ key, desc: s.key === key ? !s.desc : false }))}
      aria-label={`Sort by ${label}`}
    >
      {label}
      {sort.key === key && <span class="fx-sort-arrow">{sort.desc ? "▾" : "▴"}</span>}
    </button>
  );
  const rootOf = (r: Root) => (r.path === "/" ? path === "/" : path === r.path || path.startsWith(`${r.path}/`));
  const rootIcon = (r: Root): IconName => (r.id === "internal" ? "phone" : r.id === "root" ? "root" : "sd");

  const single = chosen.length === 1 ? chosen[0] : null;
  const menuTargets = menu?.entry ? chosen : [];

  return (
    <div class="fx">
      <div class="fx-bar-top">
        <div class="fx-crumbs" aria-label="Location">
          {global && (
            <>
              <button class="fx-crumb" onClick={() => onNavigate(null, "/")}>
                <FxIcon name="drive" />
                All devices
              </button>
              <FxIcon name="chev" size={12} />
              <button class="fx-crumb" onClick={() => onNavigate(deviceId, DEFAULT_PATH)}>
                {device?.label ?? deviceId}
              </button>
              <FxIcon name="chev" size={12} />
            </>
          )}
          {editing !== null ? (
            <input
              class="search-input fx-path-input"
              value={editing}
              spellcheck={false}
              autoFocus
              onInput={(e) => setEditing((e.target as HTMLInputElement).value)}
              onBlur={() => setEditing(null)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  const v = editing.trim();
                  setEditing(null);
                  if (v) go(v);
                } else if (e.key === "Escape") setEditing(null);
              }}
            />
          ) : (
            <>
              <button class={path === "/" ? "fx-crumb current" : "fx-crumb"} onClick={() => go("/")} title="Filesystem root">
                /
              </button>
              {segs.map((s, i) => (
                <Fragment key={crumbPath(i)}>
                  {i > 0 && <FxIcon name="chev" size={12} />}
                  <button
                    class={i === segs.length - 1 ? "fx-crumb current" : "fx-crumb"}
                    onClick={() => go(crumbPath(i))}
                  >
                    {s}
                  </button>
                </Fragment>
              ))}
              <button class="fx-crumb fx-crumb-edit" title="Type a path" aria-label="Edit path" onClick={() => setEditing(path)}>
                <FxIcon name="edit" size={13} />
              </button>
            </>
          )}
        </div>
        <div class="fx-roots">
          {roots.map((r) => (
            <button key={r.id} class={rootOf(r) && (r.path !== "/" || path === "/") ? "fx-chip active" : "fx-chip"} onClick={() => go(r.path)}>
              <FxIcon name={rootIcon(r)} />
              {r.label}
            </button>
          ))}
        </div>
        <div class="fx-actions">
          <button class="btn" disabled={path === "/"} onClick={() => go(parentOf(path))} title="Up (Backspace)">
            <FxIcon name="up" />
            <span class="fx-lbl">Up</span>
          </button>
          <button class="btn" onClick={() => fileInput.current?.click()} title="Upload files (or drop them on the list)">
            <FxIcon name="upload" />
            <span class="fx-lbl">Upload</span>
          </button>
          <button class="btn" onClick={() => void newFolder()}>
            <FxIcon name="folderPlus" />
            <span class="fx-lbl">New folder</span>
          </button>
          <button class="btn" onClick={() => void load()} title="Refresh">
            <FxIcon name="refresh" />
            <span class="fx-lbl">Refresh</span>
          </button>
          {chosen.length > 0 && (
            <>
              <span class="fx-sep" />
              <span class="fx-count">{chosen.length} selected</span>
              <button class="btn" onClick={() => download(chosen)}>
                <FxIcon name="download" />
                <span class="fx-lbl">Download</span>
              </button>
              <button class="btn" disabled={!single} onClick={() => single && void rename(single)} title="Rename (F2)">
                <FxIcon name="edit" />
                <span class="fx-lbl">Rename</span>
              </button>
              <button class="btn" onClick={() => setCopying(chosen)}>
                <FxIcon name="copy" />
                <span class="fx-lbl">Copy / move…</span>
              </button>
              <button class="btn danger" onClick={() => void remove(chosen)} title="Delete (Del)">
                <FxIcon name="trash" />
                <span class="fx-lbl">Delete</span>
              </button>
            </>
          )}
        </div>
        <input
          ref={fileInput}
          type="file"
          multiple
          hidden
          onChange={(e) => {
            const input = e.target as HTMLInputElement;
            upload([...(input.files ?? [])]);
            input.value = "";
          }}
        />
      </div>

      <div
        class={dragging ? "fx-list dragging" : "fx-list"}
        style={{ "--fx-size-w": `${cols.size}px`, "--fx-date-w": `${cols.date}px` }}
        tabIndex={0}
        onKeyDown={onKey}
        onDragEnter={(e) => {
          e.preventDefault();
          dragDepth.current++;
          setDragging(true);
        }}
        onDragOver={(e) => e.preventDefault()}
        onDragLeave={() => {
          dragDepth.current = Math.max(0, dragDepth.current - 1);
          if (dragDepth.current === 0) setDragging(false);
        }}
        onDrop={onDrop}
        onContextMenu={(e) => {
          e.preventDefault();
          openMenu(e.clientX, e.clientY, null);
        }}
        onTouchStart={(e) => pressStart(e, null)}
        onTouchMove={pressMove}
        onTouchEnd={pressEnd}
        onClick={(e) => e.target === e.currentTarget && setSelected(new Set())}
      >
        <div class="fx-head">
          <span class="fx-c-icon" />
          <span class="fx-c-name">{sortBtn("name", "Name")}</span>
          <span class="fx-c-size">
            <ColHandle col="size" cols={cols} setCols={setCols} />
            {sortBtn("size", "Size")}
          </span>
          <span class="fx-c-date">
            <ColHandle col="date" cols={cols} setCols={setCols} />
            {sortBtn("mtime", "Modified")}
          </span>
        </div>
        {loading && !listing && <div class="fx-note">Loading…</div>}
        {error && (
          <div class="empty-state fx-error">
            <strong>Cannot open {path}</strong>
            <span>{error}</span>
            <div class="fx-actions">
              <button class="btn" onClick={() => void load()}>
                <FxIcon name="refresh" />
                Retry
              </button>
              {path !== DEFAULT_PATH && (
                <button class="btn" onClick={() => go(DEFAULT_PATH)}>
                  <FxIcon name="phone" />
                  Internal storage
                </button>
              )}
            </div>
          </div>
        )}
        {listing && entries.length === 0 && !error && (
          <div class="fx-note">This folder is empty. Drop files here to upload them.</div>
        )}
        {entries.map((e, i) => (
          <div
            key={e.name}
            id={`fx-row-${i}`}
            class={selected.has(e.name) ? "fx-row selected" : "fx-row"}
            onClick={(ev) => {
              if (Date.now() - menuAt.current < 450) return;
              select(e, ev);
              if (coarse() && !ev.ctrlKey && !ev.shiftKey) open(e);
            }}
            onDblClick={() => open(e)}
            onContextMenu={(ev) => {
              ev.preventDefault();
              ev.stopPropagation();
              openMenu(ev.clientX, ev.clientY, e);
            }}
            onTouchStart={(ev) => {
              ev.stopPropagation();
              pressStart(ev, e);
            }}
            onTouchMove={pressMove}
            onTouchEnd={pressEnd}
          >
            <button
              class={`fx-c-icon fx-ico ${fileKind(e)}`}
              aria-label={selected.has(e.name) ? `Deselect ${e.name}` : `Select ${e.name}`}
              aria-pressed={selected.has(e.name)}
              onClick={(ev) => {
                ev.stopPropagation();
                select(e, ev, true);
              }}
            >
              {selected.has(e.name) ? (
                <FxIcon name="check" size={20} />
              ) : fileKind(e) === "image" && ext(e.name) !== "svg" ? (
                <Thumb
                  src={thumbUrl(deviceId, joinPath(path, e.name), e)}
                  fallback={<FxIcon name="image" size={20} />}
                />
              ) : (
                <FxIcon name={fileKind(e)} size={20} />
              )}
            </button>
            <span class="fx-c-name" title={e.name}>
              <span class="fx-name">{e.name}</span>
              {e.link && <span class="fx-badge">link</span>}
            </span>
            <span class="fx-c-size">{e.type === "dir" ? "" : fmtSize(e.size)}</span>
            <span class="fx-c-date">{fmtDate(e.mtime)}</span>
          </div>
        ))}
        {dragging && (
          <div class="fx-drop">
            <FxIcon name="upload" size={28} />
            <strong>Drop to upload</strong>
            <span>
              to {path} on {device?.label ?? deviceId}
            </span>
          </div>
        )}
      </div>

      {transfers.length > 0 && <TransferPanel items={transfers} onClear={() => setTransfers([])} />}

      {menu &&
        createPortal(
          <div
            class="menu-dropdown app-menu fx-menu"
            style={{ top: `${menu.y}px`, left: `${menu.x}px` }}
            onClick={(e) => {
              e.stopPropagation();
              setMenu(null);
            }}
            onContextMenu={(e) => e.preventDefault()}
          >
            {menu.entry ? (
              <>
                <div class="menu-label app-menu-title">
                  {menuTargets.length > 1 ? `${menuTargets.length} items` : menu.entry.name}
                </div>
                {menuTargets.length === 1 && (
                  <button class="menu-item" onClick={() => open(menu.entry as Entry)}>
                    <span class="menu-item-icon">
                      <FxIcon name={menu.entry.type === "dir" ? "folder" : "open"} />
                      Open
                    </span>
                  </button>
                )}
                <button class="menu-item" onClick={() => download(menuTargets)}>
                  <span class="menu-item-icon">
                    <FxIcon name="download" />
                    Download
                  </span>
                </button>
                {menuTargets.length === 1 && (
                  <button class="menu-item" onClick={() => void rename(menu.entry as Entry)}>
                    <span class="menu-item-icon">
                      <FxIcon name="edit" />
                      Rename
                    </span>
                  </button>
                )}
                <button class="menu-item" onClick={() => setCopying(menuTargets)}>
                  <span class="menu-item-icon">
                    <FxIcon name="copy" />
                    Copy / move…
                  </span>
                </button>
                <div class="menu-sep" />
                <button class="menu-item danger" onClick={() => void remove(menuTargets)}>
                  <span class="menu-item-icon">
                    <FxIcon name="trash" />
                    Delete…
                  </span>
                </button>
              </>
            ) : (
              <>
                <button class="menu-item" onClick={() => fileInput.current?.click()}>
                  <span class="menu-item-icon">
                    <FxIcon name="upload" />
                    Upload files…
                  </span>
                </button>
                <button class="menu-item" onClick={() => void newFolder()}>
                  <span class="menu-item-icon">
                    <FxIcon name="folderPlus" />
                    New folder…
                  </span>
                </button>
                <button class="menu-item" disabled={path === "/"} onClick={() => go(parentOf(path))}>
                  <span class="menu-item-icon">
                    <FxIcon name="up" />
                    Up one level
                  </span>
                </button>
                <button class="menu-item" onClick={() => void load()}>
                  <span class="menu-item-icon">
                    <FxIcon name="refresh" />
                    Refresh
                  </span>
                </button>
              </>
            )}
          </div>,
          portalRoot(),
        )}

      {ask && <AskDialog ask={ask} onDone={() => setAsk(null)} />}
      {preview && (
        <Preview
          device={deviceId}
          path={preview.path}
          kind={preview.kind}
          position={previewPos ?? undefined}
          onStep={stepPreview}
          onClose={() => setPreview(null)}
        />
      )}
      {copying && (
        <CopyDialog
          from={deviceId}
          entries={copying}
          dir={path}
          devices={devices}
          onClose={() => setCopying(null)}
          onRun={(to, toDir, move) => void copyToDevice(copying, to, toDir, move)}
        />
      )}
    </div>
  );
}

/** The global Files page: a topbar like the dashboard's around the explorer. */
export function FilesPage({
  devices,
  deviceId,
  path,
  sidebarOpen,
  onToggleSidebar,
  onSearch,
  onNavigate,
}: {
  devices: ExplorerDevice[];
  deviceId: string | null;
  path: string;
  sidebarOpen: boolean;
  onToggleSidebar: () => void;
  onSearch: () => void;
  onNavigate: (deviceId: string | null, path: string) => void;
}) {
  return (
    <>
      <header class="topbar">
        <div class="topbar-left">
          <button
            class="btn icon-only sidebar-toggle"
            title={sidebarOpen ? "Hide sidebar" : "Show sidebar"}
            onClick={onToggleSidebar}
          >
            <FxIcon name="sidebar" />
          </button>
          <h1 class="dash-heading">Files</h1>
        </div>
        <div class="topbar-right">
          <button class="btn icon-only" title="Search actions, apps and devices (Ctrl+K)" onClick={onSearch}>
            <FxIcon name="search" />
          </button>
        </div>
      </header>
      <section class="stage">
        <FileExplorer devices={devices} deviceId={deviceId} path={path} global onNavigate={onNavigate} />
      </section>
    </>
  );
}
