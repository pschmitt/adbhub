import type { ComponentChildren, JSX } from "preact";
import { useEffect, useState } from "preact/hooks";
import { appIconUrl, iconGeneration, onIconGeneration } from "../appsLive";
import { FDROID_PATH, GITHUB_PATH, GOOGLE_PLAY_PATH, NIXOS_PATH } from "../sourceIcons";

/* ---- declaroid --json events (see declaroid docs/commands.md) ---- */

export interface AppRow {
  package: string;
  label: string;
  source: string;
  status: string; // installed | missing | disabled | unwanted | removed | extra
  action: string; // install | update | remove | keep | extra
  installed: boolean;
  current: number | string | null;
  wanted: number | string | null;
  step?: "waiting" | "running" | "ok" | "error";
}

export interface ModuleRow {
  id: string;
  name: string;
  version: string;
  enabled: boolean | null;
  state: string; // installed | missing | extra
}

export interface GrantRow {
  package: string;
  uid: number | null;
  state: string;
}


/** Re-renders when the hub read the device's app list, so icons are asked for again. */
export function useIconGeneration(deviceId: string): number {
  const [gen, setGen] = useState(iconGeneration(deviceId));
  useEffect(() => {
    setGen(iconGeneration(deviceId));
    return onIconGeneration(() => setGen(iconGeneration(deviceId)));
  }, [deviceId]);
  return gen;
}

export function AppIcon({ src, label }: { src: string | null; label: string }): JSX.Element {
  // The address that failed, not a flag: a new address (the hub read the list)
  // gets another try, and an error that fires before the first effect still counts.
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  if (!src || failedSrc === src) {
    return (
      <div class="dp-icon dp-icon-ph" aria-hidden="true">
        {(label.trim()[0] ?? "?").toUpperCase()}
      </div>
    );
  }
  return <img class="dp-icon" src={src} alt="" loading="lazy" onError={() => setFailedSrc(src)} />;
}

/* Monochrome in-house glyphs (24x24, currentColor) per declaroid store. */
const brand = (d: string): JSX.Element => <path fill="currentColor" d={d} />;
const outline = (children: JSX.Element): JSX.Element => (
  <g fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
    {children}
  </g>
);

/* Brand glyphs are simple-icons (CC0, see sourceIcons.ts); the rest are in-house. */
export const SOURCE_INFO: Record<string, { name: string; short: string; paths: JSX.Element }> = {
  gplay: { name: "Google Play", short: "Google Play", paths: brand(GOOGLE_PLAY_PATH) },
  fdroid: { name: "F-Droid", short: "F-Droid", paths: brand(FDROID_PATH) },
  fdroid_repo: { name: "F-Droid repository", short: "F-Droid repo", paths: brand(FDROID_PATH) },
  izzyondroid: {
    name: "IzzyOnDroid",
    short: "IzzyOnDroid",
    paths: outline(
      <>
        <path d="M5 11a7 7 0 0 1 14 0z" />
        <path d="M8 5 6.5 3M16 5l1.5-2" />
        <path d="M9 14h6M12 14v6M9 20h6" />
      </>,
    ),
  },
  github: { name: "GitHub", short: "GitHub", paths: brand(GITHUB_PATH) },
  obtainium: {
    name: "Obtainium",
    short: "Obtainium",
    paths: outline(
      <>
        <path d="M12 3v12M7 10l5 5 5-5" />
        <path d="M5 20h14" />
      </>,
    ),
  },
  nix: { name: "Nix bundle", short: "Nix bundle", paths: brand(NIXOS_PATH) },
  bundle: { name: "Nix bundle", short: "Nix bundle", paths: brand(NIXOS_PATH) },
  url: {
    name: "Direct URL",
    short: "URL",
    paths: outline(
      <>
        <path d="M10 14a4 4 0 0 0 5.700 0l3-3a4 4 0 0 0-5.700-5.700l-1 1" />
        <path d="M14 10a4 4 0 0 0-5.700 0l-3 3a4 4 0 0 0 5.700 5.700l1-1" />
      </>,
    ),
  },
  local: {
    name: "Local APK file",
    short: "Local APK",
    paths: outline(
      <>
        <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" />
        <path d="M14 3v5h5" />
      </>,
    ),
  },
};

export function SourceChip({ source }: { source: string }): JSX.Element {
  const info = SOURCE_INFO[source.toLowerCase()];
  const name = info?.name ?? source;
  return (
    <span class="dp-src" title={name}>
      {info && (
        <svg class="dp-src-ico" viewBox="0 0 24 24" width="12" height="12" aria-hidden="true">
          {info.paths}
        </svg>
      )}
      {info?.short ?? source}
    </span>
  );
}

export function Badge({ kind, children }: { kind: string; children: ComponentChildren }): JSX.Element {
  return <span class={`dp-badge dp-${kind}`}>{children}</span>;
}


/**
 * The icon of a plan row: on the device its own; not there yet, the hub looks in
 * the APK bundle, then the store and the repo the config names. No icon leaves
 * the letter placeholder.
 */
export function rowIconSrc(deviceId: string, row: AppRow, done = false): string {
  if (row.installed || done) return appIconUrl(deviceId, row.package);
  return `/api/devices/${encodeURIComponent(deviceId)}/declaroid/icon/${encodeURIComponent(row.package)}.png?source=${encodeURIComponent(row.source)}`;
}
