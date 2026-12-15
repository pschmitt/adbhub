// Web Push helpers shared by the hub settings and the remote-app bell.

export const pushSupported = () =>
  "serviceWorker" in navigator && "PushManager" in window && "Notification" in window;

function b64urlToBytes(s: string): Uint8Array<ArrayBuffer> {
  const pad = "=".repeat((4 - (s.length % 4)) % 4);
  const raw = atob((s + pad).replace(/-/g, "+").replace(/_/g, "/"));
  const out = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i);
  return out;
}

export async function currentSubscription(): Promise<PushSubscription | null> {
  const reg = await navigator.serviceWorker.ready;
  return reg.pushManager.getSubscription();
}

/** This browser's push subscription, created (asking for permission) if needed. */
export async function ensureSubscription(): Promise<PushSubscription> {
  if ((await Notification.requestPermission()) !== "granted") {
    throw new Error("Notifications are blocked for this site");
  }
  const reg = await navigator.serviceWorker.ready;
  const existing = await reg.pushManager.getSubscription();
  if (existing) return existing;
  const res = await fetch("/api/push/vapid");
  if (!res.ok) throw new Error("Notification forwarding is not available on the hub");
  const { public_key } = (await res.json()) as { public_key: string };
  return reg.pushManager.subscribe({
    userVisibleOnly: true,
    applicationServerKey: b64urlToBytes(public_key),
  });
}

export interface PushFilter {
  app?: string;
  all?: boolean;
  packages?: string[];
}

export async function saveSubscription(device: string, sub: PushSubscription, filter: PushFilter) {
  const res = await fetch("/api/push/subscribe", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ device, subscription: sub.toJSON(), ...filter }),
  });
  if (!res.ok) throw new Error((await res.text()) || `HTTP ${res.status}`);
}

export async function pushCall(path: "unsubscribe" | "status" | "test", device: string, endpoint: string) {
  const res = await fetch(`/api/push/${path}`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ device, endpoint }),
  });
  if (!res.ok) throw new Error((await res.text()) || `HTTP ${res.status}`);
  return res;
}
