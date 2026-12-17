// Drag-and-drop APK install: the parts without UI (which elements are drop
// targets, what a dropped file is, the "ask before installing" preference).
// The dialog and the document listeners are in components/ApkDrop.tsx.

/** Fired on `window` (detail: device id) after an APK was installed. */
export const APPS_CHANGED = "adbhub:apps-changed";

/** Attributes that make an element a drop target for installing on `device`. */
export function dropTarget(device: { id: string; label: string; online: boolean }) {
  return {
    "data-drop-device": device.id,
    "data-drop-label": device.label,
    "data-drop-online": device.online ? "1" : "0",
  };
}

export type DropKind = "apk" | "bundle" | "other";

const BUNDLE = /\.(apks|xapk|apkm)$/i;

export function kindOf(name: string): DropKind {
  if (/\.apk$/i.test(name)) return "apk";
  return BUNDLE.test(name) ? "bundle" : "other";
}

export interface Dropped {
  name: string;
  size: number;
  /** A folder: never installable. */
  dir?: boolean;
}

/** What to do with a drop: the APKs and split bundles to read, and a message for the rest. */
export function classify<T extends Dropped>(files: T[]): { apks: T[]; skipped?: string; allSkipped: boolean } {
  const apks = files.filter((f) => !f.dir && kindOf(f.name) !== "other");
  const rest = files.filter((f) => !apks.includes(f));
  let skipped: string | undefined;
  if (rest.length === 1) {
    const f = rest[0];
    skipped = f.dir ? `${f.name} is a folder: drop its files` : `${f.name} is not an APK or a split bundle (.apk, .apks, .xapk, .apkm)`;
  } else if (rest.length > 1) {
    skipped = `${rest.length} dropped items are not APKs or split bundles (${rest.slice(0, 3).map((f) => f.name).join(", ")}${rest.length > 3 ? ", ..." : ""})`;
  }
  return { apks, skipped, allSkipped: apks.length === 0 };
}

// What the hub says about an upload (src/apk/api.rs).

export type Relation = "new" | "update" | "same" | "downgrade";

export interface Installed {
  version_code: number | null;
  version_name: string | null;
}

export interface PartInfo {
  name: string;
  size: number;
  split: string | null;
}

export interface DeviceInfo {
  id: string;
  sdk: number | null;
  abis: string[];
  installed: Installed | null;
  relation: Relation;
  warnings: string[];
  problems: string[];
  plan: { parts: string[]; skipped: { name: string; reason: string }[]; bytes: number };
}

export interface PackageInfo {
  package: string;
  label: string | null;
  version_name: string | null;
  version_code: number | null;
  min_sdk: number | null;
  target_sdk: number | null;
  abis: string[];
  permissions: string[];
  kind: "apk" | "splits" | "apks" | "xapk" | "apkm" | "bundle";
  /** A `data:image/png;base64,` URL. */
  icon: string | null;
  parts: PartInfo[];
  obbs: { name: string | null; size: number }[];
  notes: string[];
  device?: DeviceInfo;
}

export interface UploadInfo {
  token: string;
  name: string;
  size: number;
  packages: PackageInfo[];
}

export interface InstallResult {
  package: string;
  label?: string | null;
  ok: boolean;
  message?: string;
  output?: string;
  code?: string | null;
  retry?: string | null;
  warnings?: string[];
  parts?: number;
}

function versionOf(name: string | null, code: number | null): string {
  if (name && code !== null) return `${name} (${code})`;
  if (name) return name;
  return code !== null ? `(${code})` : "unknown version";
}

export const versionText = (p: PackageInfo) => versionOf(p.version_name, p.version_code);

export const titleOf = (p: PackageInfo) => p.label || p.package;

/** "New install", "Update 1.1 (40) → 1.2 (42)", "Downgrade ...", "Same version"; empty without a device. */
export function relationText(p: PackageInfo): string {
  const d = p.device;
  if (!d) return "";
  const have = d.installed ? versionOf(d.installed.version_name, d.installed.version_code) : "";
  const now = versionText(p);
  switch (d.relation) {
    case "new":
      return `New install of ${now}`;
    case "update":
      return `Update ${have} → ${now}`;
    case "same":
      return `Same version as installed (${now})`;
    case "downgrade":
      return `Downgrade ${have} → ${now}`;
  }
}

/** "3 APKs (12.3 MB)", "2 APKs of 5, 1 expansion file". */
export function contentsText(p: PackageInfo): string {
  const chosen = p.device?.plan.parts.length ?? p.parts.length;
  let s = chosen === 1 ? "1 APK" : `${chosen} APKs`;
  if (p.parts.length > chosen) s += ` of ${p.parts.length}`;
  if (p.obbs.length) s += `, ${p.obbs.length} expansion file${p.obbs.length === 1 ? "" : "s"}`;
  const bytes = (p.device?.plan.bytes ?? p.parts.reduce((n, x) => n + x.size, 0)) + p.obbs.reduce((n, x) => n + x.size, 0);
  return `${s} (${fmtSize(bytes)})`;
}

export interface Issue {
  level: "problem" | "warning";
  text: string;
}

/** Problems (the install cannot work) then warnings. */
export function issuesOf(p: PackageInfo): Issue[] {
  const d = p.device;
  if (!d) return [];
  return [
    ...d.problems.map((text) => ({ level: "problem" as const, text })),
    ...d.warnings.map((text) => ({ level: "warning" as const, text })),
  ];
}

export const isBlocked = (p: PackageInfo) => !!p.device?.problems.length;

/**
 * The tokens to keep for a retry: those of the uploads that hold one of
 * `failed` packages; the others (installed already) can go.
 */
export function tokensFor(uploads: { token?: string; packages?: PackageInfo[] }[], failed: Set<string>) {
  const keep: string[] = [];
  const drop: string[] = [];
  for (const u of uploads) {
    if (!u.token) continue;
    (u.packages?.some((p) => failed.has(p.package)) ? keep : drop).push(u.token);
  }
  return { keep, drop };
}

/** The install request for staged uploads. */
export function installQuery(tokens: string[], opts: { downgrade: boolean; grant: boolean }): string {
  const q = new URLSearchParams();
  for (const t of tokens) q.append("stage", t);
  if (opts.downgrade) q.set("downgrade", "1");
  if (opts.grant) q.set("grant", "1");
  return q.toString();
}

export function fmtSize(n: number): string {
  if (n >= 1024 * 1024 * 1024) return `${(n / 1024 / 1024 / 1024).toFixed(1)} GB`;
  if (n >= 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  if (n >= 1024) return `${Math.round(n / 1024)} KB`;
  return `${n} B`;
}

/** "ask": confirm each drop. "session"/"always": install at once. */
export type ConfirmMode = "ask" | "session" | "always";

const KEY = "adbhub.installConfirm";
export const CONFIRM_CHANGED = "adbhub:install-confirm";

export function confirmMode(): ConfirmMode {
  try {
    if (localStorage.getItem(KEY) === "skip") return "always";
    if (sessionStorage.getItem(KEY) === "skip") return "session";
  } catch {
    // storage blocked: always ask
  }
  return "ask";
}

export function setConfirmMode(mode: ConfirmMode) {
  try {
    localStorage.removeItem(KEY);
    sessionStorage.removeItem(KEY);
    if (mode === "always") localStorage.setItem(KEY, "skip");
    if (mode === "session") sessionStorage.setItem(KEY, "skip");
  } catch {
    // storage blocked
  }
  window.dispatchEvent(new Event(CONFIRM_CHANGED));
}
