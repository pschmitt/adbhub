import { useCallback, useEffect, useRef, useState } from "preact/hooks";

/** A device notification as the helper app reports it (see Listener.java). */
export interface Notif {
  key: string;
  pkg: string;
  post_time: number;
  ongoing: boolean;
  clearable?: boolean;
  group_summary: boolean;
  has_intent?: boolean;
  group?: string;
  /** 1 min, 2 low, 3 default, 4 high, 5 urgent: 2 and below are silent. */
  importance?: number;
  title?: string;
  text?: string;
  big_text?: string;
  sub_text?: string;
  category?: string;
  /** The Android notification channel's id. */
  channel?: string;
  actions?: NotifAction[];
}

/** What the device's view hides, as the hub keeps it (the stream's `view` event). */
export interface HiddenView {
  notifications: Set<string>;
  apps: Set<string>;
  channels: Set<string>;
  /** Packages "Hide system notifications" hides (hub configuration). */
  system: Set<string>;
}

export const emptyView = (): HiddenView => ({
  notifications: new Set(),
  apps: new Set(),
  channels: new Set(),
  system: new Set(),
});

export type HiddenBy = "notification" | "app" | "channel";

export const channelRule = (pkg: string, channel: string) => `${pkg}:${channel}`;

/** Why a notification is hidden: its app outranks its channel, that the notification. */
export function hiddenBy(n: Notif, v: HiddenView): HiddenBy | null {
  if (v.apps.has(n.pkg)) return "app";
  if (n.channel && v.channels.has(channelRule(n.pkg, n.channel))) return "channel";
  if (v.notifications.has(n.key)) return "notification";
  return null;
}

export const HIDDEN_LABEL: Record<HiddenBy, string> = {
  notification: "Hidden",
  app: "App hidden",
  channel: "Channel hidden",
};

export const isSystem = (n: Notif, v: HiddenView) => v.system.has(n.pkg);

/** The filters of the list; kept per browser. */
export interface NmFilters {
  showHidden: boolean;
  hideSilent: boolean;
  hideSystem: boolean;
}

const FILTERS_KEY = "adbhub.notifications.filters";
const DEFAULT_FILTERS: NmFilters = { showHidden: false, hideSilent: false, hideSystem: false };

export function loadFilters(): NmFilters {
  try {
    const raw = JSON.parse(localStorage.getItem(FILTERS_KEY) ?? "{}") as Partial<NmFilters>;
    return {
      showHidden: raw.showHidden === true,
      hideSilent: raw.hideSilent === true,
      hideSystem: raw.hideSystem === true,
    };
  } catch {
    return { ...DEFAULT_FILTERS };
  }
}

export function saveFilters(f: NmFilters) {
  try {
    localStorage.setItem(FILTERS_KEY, JSON.stringify(f));
  } catch {
    // Storage may be unavailable (private mode): the choice just is not kept.
  }
}

/** The title, or the best stand-in: subtext, first line of the text, channel name, app. */
export function displayTitle(n: Notif, label: string): string {
  const first = (s?: string) => s?.split("\n").map((l) => l.trim()).find(Boolean);
  const channel = n.channel && /[a-z]/i.test(n.channel) ? n.channel.replace(/[_.-]+/g, " ").trim() : undefined;
  const named = channel ? channel.charAt(0).toUpperCase() + channel.slice(1) : undefined;
  return first(n.title) ?? first(n.sub_text) ?? first(n.big_text) ?? first(n.text) ?? named ?? label;
}

const device = (id: string) => `/api/devices/${encodeURIComponent(id)}/notifications`;

async function post(url: string, body?: unknown): Promise<void> {
  const res = await fetch(url, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!res.ok) {
    const b = (await res.json().catch(() => ({}))) as { error?: string };
    throw new Error(b.error ?? `HTTP ${res.status}`);
  }
}

/** Hide (or show again) one notification in the view; the device keeps it. */
export const hideNotification = (dev: string, key: string, hide: boolean) =>
  post(`${device(dev)}/${encodeURIComponent(key)}/${hide ? "hide" : "unhide"}`);

/** Hide (or show again) a whole app (`{app}`) or channel (`{channel: "pkg:channel"}`). */
export const hideRule = (dev: string, rule: { app: string } | { channel: string }, hide: boolean) =>
  post(`${device(dev)}/rules/${hide ? "hide" : "unhide"}`, rule);

/** Dismiss on the device from a page that is going away (survives unload). */
export function dismissBeacon(dev: string, key: string) {
  void fetch(`${device(dev)}/command`, {
    method: "POST",
    keepalive: true,
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ cmd: "dismiss", key }),
  }).catch(() => {});
}

export interface NotifAction {
  title: string;
  has_intent?: boolean;
  /** Takes typed text (a RemoteInput). */
  reply?: boolean;
  reply_label?: string;
}

export type Command =
  | { cmd: "dismiss"; key: string }
  | { cmd: "dismiss_all" }
  | { cmd: "open"; key: string }
  | { cmd: "action"; key: string; index: number }
  | { cmd: "reply"; key: string; index: number; text: string }
  | { cmd: "snooze"; key: string; ms: number };

export interface CommandResult {
  ok: boolean;
  error?: string;
  count?: number;
}

export type Phase = "connecting" | "live" | "error";

const COMMAND_TIMEOUT_MS = 10000;

export const isSilent = (n: Notif) => n.importance !== undefined && n.importance <= 2;

/** Newest first. */
export const byNewest = (a: Notif, b: Notif) => b.post_time - a.post_time;

/**
 * Notifications to list: a group summary only repeats its children, so it
 * is hidden while some notification of the same app and group exists.
 */
export function listable(items: Iterable<Notif>): Notif[] {
  const all = [...items];
  const grouped = new Set(all.filter((n) => !n.group_summary).map((n) => `${n.pkg}|${n.group ?? ""}`));
  return all.filter((n) => !n.group_summary || !grouped.has(`${n.pkg}|${n.group ?? ""}`));
}

/** Whether a notification matches a filter box entry. */
export function matches(n: Notif, label: string, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  return [n.title, n.text, n.big_text, n.sub_text, label, n.pkg].some((s) => s?.toLowerCase().includes(q));
}

/** "now", "5 min ago", "3 h ago", "2 d ago". */
export function timeAgo(ms: number, now = Date.now()): string {
  const s = Math.max(0, Math.round((now - ms) / 1000));
  if (s < 45) return "now";
  const m = Math.round(s / 60);
  if (m < 60) return `${m} min ago`;
  const h = Math.round(m / 60);
  if (h < 24) return `${h} h ago`;
  return `${Math.round(h / 24)} d ago`;
}

/** `com.example.mail` -> "Mail", for an app the catalog does not know. */
export function packageLabel(pkg: string): string {
  const last = pkg.split(".").filter(Boolean).pop() ?? pkg;
  return last.charAt(0).toUpperCase() + last.slice(1);
}

export const appIconUrl = (device: string, pkg: string) =>
  `/api/devices/${encodeURIComponent(device)}/apps/${encodeURIComponent(pkg)}/icon.png?v=3`;

/**
 * Live notifications of a device over `/api/devices/{id}/notifications/stream`
 * (snapshot, then posted/removed events), reconnecting with a back-off, and
 * a `send` for commands that resolves with the helper's result.
 */
export function useNotificationStream(deviceId: string, enabled: boolean) {
  const [items, setItems] = useState<Map<string, Notif>>(new Map());
  const [view, setView] = useState<HiddenView>(emptyView());
  const [phase, setPhase] = useState<Phase>("connecting");
  const [status, setStatus] = useState("");
  const [error, setError] = useState<string | null>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const nextId = useRef(1);
  const pending = useRef(
    new Map<number, { resolve: (r: CommandResult) => void; reject: (e: Error) => void; timer: number }>(),
  );

  useEffect(() => {
    setItems(new Map());
    setView(emptyView());
    setPhase("connecting");
    setStatus("");
    setError(null);
    if (!enabled) return;
    let stopped = false;
    let retries = 0;
    let retryTimer = 0;

    const failPending = (msg: string) => {
      for (const p of pending.current.values()) {
        window.clearTimeout(p.timer);
        p.reject(new Error(msg));
      }
      pending.current.clear();
    };

    const open = () => {
      const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
      const ws = new WebSocket(
        `${proto}//${window.location.host}/api/devices/${encodeURIComponent(deviceId)}/notifications/stream`,
      );
      wsRef.current = ws;
      // Collected until "ready", so a reconnect swaps the list in one go.
      const fresh = new Map<string, Notif>();
      let ready = false;
      let failure: string | null = null;
      ws.onmessage = (ev) => {
        let m: { event: string; [k: string]: unknown };
        try {
          m = JSON.parse(ev.data as string);
        } catch {
          return;
        }
        switch (m.event) {
          case "status":
            setStatus(String(m.message ?? ""));
            break;
          case "view":
            setView({
              notifications: new Set((m.notifications as string[]) ?? []),
              apps: new Set((m.apps as string[]) ?? []),
              channels: new Set((m.channels as string[]) ?? []),
              system: new Set((m.system_packages as string[]) ?? []),
            });
            break;
          case "snapshot":
            fresh.set(m.key as string, m as unknown as Notif);
            break;
          case "ready":
            ready = true;
            retries = 0;
            setItems(new Map(fresh));
            setPhase("live");
            setError(null);
            break;
          case "posted":
            if (ready) setItems((prev) => new Map(prev).set(m.key as string, m as unknown as Notif));
            else fresh.set(m.key as string, m as unknown as Notif);
            break;
          case "removed":
            if (ready)
              setItems((prev) => {
                const next = new Map(prev);
                next.delete(m.key as string);
                return next;
              });
            else fresh.delete(m.key as string);
            break;
          case "result": {
            const p = pending.current.get(m.id as number);
            if (p) {
              window.clearTimeout(p.timer);
              pending.current.delete(m.id as number);
              p.resolve(m as unknown as CommandResult);
            }
            break;
          }
          case "error":
            failure = String(m.message ?? "error");
            setError(failure);
            break;
        }
      };
      ws.onclose = () => {
        if (wsRef.current === ws) wsRef.current = null;
        failPending("the connection to adbhub closed");
        if (stopped) return;
        setPhase(failure ? "error" : "connecting");
        retries += 1;
        retryTimer = window.setTimeout(open, Math.min(15000, 1000 * 2 ** Math.min(retries, 4)));
      };
    };
    open();
    return () => {
      stopped = true;
      window.clearTimeout(retryTimer);
      wsRef.current?.close();
      wsRef.current = null;
      failPending("closed");
    };
  }, [deviceId, enabled]);

  const send = useCallback((command: Command): Promise<CommandResult> => {
    const ws = wsRef.current;
    if (!ws || ws.readyState !== WebSocket.OPEN) return Promise.reject(new Error("not connected to the device"));
    const id = nextId.current++;
    return new Promise<CommandResult>((resolve, reject) => {
      const timer = window.setTimeout(() => {
        pending.current.delete(id);
        reject(new Error("the helper app did not answer (is it up to date?)"));
      }, COMMAND_TIMEOUT_MS);
      pending.current.set(id, { resolve, reject, timer });
      ws.send(JSON.stringify({ id, ...command }));
    });
  }, []);

  return { items, view, phase, status, error, send };
}
