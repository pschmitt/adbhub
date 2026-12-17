/** Icon settings of an installable app (a device's, or one remote app's). */

export type IconFit = "contain" | "cover";

/** What `GET /api/devices/{id}/pwa-icon` answers; `version` is the icon URL's `v=`. */
export interface IconSettings {
  badge: boolean;
  fit: IconFit;
  custom: boolean;
  version: string;
}

/** The hub takes uploads up to this size. */
export const MAX_ICON_BYTES = 2 * 1024 * 1024;

/** Types the hub decodes; SVG is not among them. */
const ACCEPTED = /^image\/(png|jpeg|webp|gif)$/;

const enc = encodeURIComponent;

/** The settings endpoint of a device's app, or of one remote app of it. */
export function settingsUrl(device: string, pkg?: string, tail = ""): string {
  return pkg
    ? `/api/devices/${enc(device)}/apps/${enc(pkg)}/pwa-icon${tail}`
    : `/api/devices/${enc(device)}/pwa-icon${tail}`;
}

/** The icon the app shows now; the version changes with every setting. */
export function iconUrl(device: string, pkg: string | undefined, version: string): string {
  return pkg
    ? `/app/${enc(device)}/${enc(pkg)}/icon.png?v=${enc(version)}`
    : `/dev/${enc(device)}/icon.png?v=${enc(version)}`;
}

/** The version the icon URL has before the settings are known. */
export function baseVersion(pkg?: string): string {
  return pkg ? "3" : "2";
}

/** Why a file cannot be the icon, or null when it can. */
export function rejectIcon(file: { type: string; size: number }): string | null {
  if (file.type === "image/svg+xml") return "SVG icons are not supported: use a PNG, JPEG, WebP or GIF image.";
  if (!ACCEPTED.test(file.type)) return "That is not an image the hub can use (PNG, JPEG, WebP or GIF).";
  if (file.size > MAX_ICON_BYTES) return "The image is larger than 2 MB.";
  return null;
}
