import { useEffect, useState } from "preact/hooks";
import { toast } from "./toast";

/**
 * Volume follow: the device being streamed takes the media volume of the
 * phone this page runs on, so that phone's volume keys drive it. A page
 * cannot read Android's volume itself, so the phone must be one of the hub's
 * devices: the user names it once per browser ("This phone"), and the hub
 * watches its volume over adb while the stream is open (a lease the page
 * renews).
 */
const KEY = "adbhub.volumeSource";
/** The hub ends a follow 60 s after the last renewal. */
const RENEW_MS = 20_000;

export function loadVolumeSource(): string | null {
  return localStorage.getItem(KEY) || null;
}

export function saveVolumeSource(id: string | null) {
  if (id) localStorage.setItem(KEY, id);
  else localStorage.removeItem(KEY);
}

function followUrl(target: string) {
  return `/api/devices/${encodeURIComponent(target)}/volume/follow`;
}

async function startFollow(target: string, source: string): Promise<{ ok: boolean; started?: boolean; error?: string }> {
  try {
    const r = await fetch(followUrl(target), {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ source }),
    });
    return await r.json();
  } catch (err) {
    return { ok: false, error: String(err) };
  }
}

/** While `active`, `target`'s volume follows this browser's phone (if one is set). */
export function useVolumeFollow(target: string, source: string | null, active: boolean) {
  useEffect(() => {
    if (!active || !source || source === target) return;
    let stop = false;
    let failed = false;
    const renew = async (first: boolean) => {
      const r = await startFollow(target, source);
      if (stop) return;
      if (!r.ok) {
        // Once per failure streak, not on every renewal.
        if (!failed) toast(`Volume follow: ${r.error ?? "failed"}`, "err", "screen");
        failed = true;
      } else {
        if (first || failed) toast("Volume follows this phone", "ok", "screen");
        failed = false;
      }
    };
    void renew(true);
    const timer = window.setInterval(() => void renew(false), RENEW_MS);
    return () => {
      stop = true;
      window.clearInterval(timer);
      void fetch(followUrl(target), { method: "DELETE", keepalive: true }).catch(() => {});
    };
  }, [target, source, active]);
}

/** The hub's devices, for the "This phone" choice (loaded once per page). */
let devicesCache: Promise<{ id: string; label: string }[]> | null = null;

export function useDeviceChoices(): { id: string; label: string }[] {
  const [list, setList] = useState<{ id: string; label: string }[]>([]);
  useEffect(() => {
    devicesCache ??= fetch("/api/devices")
      .then((r) => r.json())
      .then((l: { id: string; label?: string }[]) => l.map((d) => ({ id: d.id, label: d.label || d.id })))
      .catch(() => {
        devicesCache = null;
        return [];
      });
    let stop = false;
    void devicesCache.then((l) => !stop && setList(l));
    return () => {
      stop = true;
    };
  }, []);
  return list;
}
