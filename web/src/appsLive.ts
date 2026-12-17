/**
 * Live app lists: the hub tells over the events socket when apps were
 * installed, removed or updated on a device (`{"type":"apps", ...}`).
 */

export interface AppRef {
  package: string;
  label: string;
}

/** What the hub sends; `device: null` means "something was missed, reload". */
export interface AppsEvent {
  device: string | null;
  generation?: number;
  added?: AppRef[];
  removed?: AppRef[];
  updated?: AppRef[];
}

const TOASTS_KEY = "adbhub.appToasts";

/** Toasts for installed and removed apps are off unless the user asks. */
export function appToastsOn(): boolean {
  try {
    return localStorage.getItem(TOASTS_KEY) === "1";
  } catch {
    return false;
  }
}

export function setAppToasts(on: boolean) {
  try {
    localStorage.setItem(TOASTS_KEY, on ? "1" : "0");
  } catch {
    // storage is not available: the setting just does not stick
  }
}

/** Per device and package: how often its icon may have changed. */
const iconRevs = new Map<string, number>();

/** The browser keeps icons for a day: updated apps get a new address. */
export function bumpIcons(device: string, apps: AppRef[] | undefined) {
  for (const a of apps ?? []) {
    const key = `${device}/${a.package}`;
    iconRevs.set(key, (iconRevs.get(key) ?? 0) + 1);
  }
}

/** Per device: the list generation last heard, so every icon address changes
 *  when the hub read the list (a fallback icon served before is then asked for again). */
const gens = new Map<string, number>();
const genListeners = new Set<() => void>();

/** Remembers the generation of an `apps` event; true when it moved. */
export function noteGeneration(device: string | null, generation: number | undefined): boolean {
  if (device === null || generation === undefined) return false;
  if ((gens.get(device) ?? 0) >= generation) return false;
  gens.set(device, generation);
  for (const fn of [...genListeners]) fn();
  return true;
}

export function iconGeneration(device: string): number {
  return gens.get(device) ?? 0;
}

/** Calls `fn` when a device's icons may have changed; returns the unsubscribe. */
export function onIconGeneration(fn: () => void): () => void {
  genListeners.add(fn);
  return () => genListeners.delete(fn);
}

export function appIconUrl(device: string, pkg: string): string {
  const rev = iconRevs.get(`${device}/${pkg}`);
  const gen = gens.get(device);
  return (
    `/api/devices/${encodeURIComponent(device)}/apps/${encodeURIComponent(pkg)}/icon.png?v=3` +
    (rev ? `&r=${rev}` : "") +
    (gen ? `&g=${gen}` : "")
  );
}

function names(apps: AppRef[]): string {
  const labels = apps.map((a) => a.label || a.package);
  if (labels.length <= 3) return labels.join(", ");
  return `${labels.slice(0, 3).join(", ")} and ${labels.length - 3} more`;
}

/** The toasts for an event: "Installed X on <device>", "Removed X on <device>". */
export function toastsFor(ev: AppsEvent, deviceLabel: string): string[] {
  const out: string[] = [];
  if (ev.added?.length) out.push(`Installed ${names(ev.added)} on ${deviceLabel}`);
  if (ev.removed?.length) out.push(`Removed ${names(ev.removed)} on ${deviceLabel}`);
  return out;
}

/** Whether the viewer showing `selected` has to load its list again. */
export function affects(ev: AppsEvent, selected: string | null): boolean {
  return selected !== null && (ev.device === null || ev.device === selected);
}
