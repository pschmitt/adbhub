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

/** What to do with a drop: the APKs to install and a message for the rest. */
export function classify<T extends Dropped>(files: T[]): { apks: T[]; skipped?: string; allSkipped: boolean } {
  const apks = files.filter((f) => !f.dir && kindOf(f.name) === "apk");
  const rest = files.filter((f) => !apks.includes(f));
  let skipped: string | undefined;
  if (rest.length === 1) {
    const f = rest[0];
    skipped = f.dir
      ? `${f.name} is a folder, not an APK`
      : kindOf(f.name) === "bundle"
        ? `${f.name} is a split bundle: unpack it and drop the .apk files (bundles are not supported)`
        : `${f.name} is not an APK`;
  } else if (rest.length > 1) {
    skipped = `${rest.length} dropped items are not APKs (${rest.slice(0, 3).map((f) => f.name).join(", ")}${rest.length > 3 ? ", ..." : ""})`;
  }
  return { apks, skipped, allSkipped: apks.length === 0 };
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
