import type { ComponentChildren, JSX } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import { AdbCommands } from "./AdbCommands";
import { NotificationSummary } from "./NotificationSummary";
import { dropTarget } from "../apkDrop";
import { policy, thumbQuery, useLite } from "../connection";
import { useContextTrigger } from "./ContextMenu";
import { FloatingNav } from "./FloatingNav";
import { LiteBadge } from "./LiteBadge";
import { isStandalone, promptInstall, useInstallable } from "../install";
import "./Dashboard.css";

/** The slice of a device the dashboard needs (see `DeviceView` in App.tsx). */
export interface DashDevice {
  id: string;
  label: string;
  online: boolean;
  state: string;
  transport: string | null;
  transports?: string[];
  form_factor?: string;
  image_url?: string | null;
  model: string | null;
  proxy_port: number | null;
  connect_targets: string[];
  server?: string | null;
}

export type DashTab = "screen" | "shell" | "apps" | "notifications";

interface Props {
  devices: DashDevice[];
  backend: "connecting" | "online" | "offline";
  sidebarOpen: boolean;
  onToggleSidebar: () => void;
  onOpen: (id: string, tab: DashTab) => void;
  onInfo: (id: string) => void;
  onReconnect: (id: string, label: string) => void;
  /** Open the device's actions menu (right-click, long press, ⋯); `screenOn` when known. */
  onMenu: (id: string, x: number, y: number, from: HTMLElement, screenOn?: boolean) => void;
  onAdd: () => void;
  scanNew: number;
  onSearch: () => void;
  /** Fetch the device list again (the floating button's Refresh). */
  onRefresh: () => void;
  renderTransport: (kind: string) => JSX.Element;
}

interface Glance {
  battery_level?: number;
  charging?: boolean;
  temperature?: number;
  screen_on?: boolean;
}

const SVG = {
  width: 15,
  height: 15,
  viewBox: "0 0 24 24",
  fill: "none",
  stroke: "currentColor",
  "stroke-width": 2,
  "stroke-linecap": "round" as const,
  "stroke-linejoin": "round" as const,
};

const ICONS = {
  screen: (
    <>
      <rect x="5" y="2" width="14" height="20" rx="2" />
      <path d="M12 18h.01" />
    </>
  ),
  shell: (
    <>
      <path d="m4 17 6-6-6-6" />
      <path d="M12 19h8" />
    </>
  ),
  apps: (
    <>
      <rect x="3" y="3" width="7" height="7" rx="1.5" />
      <rect x="14" y="3" width="7" height="7" rx="1.5" />
      <rect x="14" y="14" width="7" height="7" rx="1.5" />
      <rect x="3" y="14" width="7" height="7" rx="1.5" />
    </>
  ),
  info: (
    <>
      <circle cx="12" cy="12" r="9" />
      <path d="M12 11v5M12 8h.01" />
    </>
  ),
  more: (
    <>
      <circle cx="5" cy="12" r="1.6" fill="currentColor" />
      <circle cx="12" cy="12" r="1.6" fill="currentColor" />
      <circle cx="19" cy="12" r="1.6" fill="currentColor" />
    </>
  ),
  install: (
    <>
      <rect x="5" y="2" width="14" height="20" rx="2.5" />
      <path d="M12 7v7M9 11l3 3 3-3M9 18h6" />
    </>
  ),
  refresh: <path d="M3 12a9 9 0 0 1 15-6.7L21 8M21 3v5h-5M21 12a9 9 0 0 1-15 6.7L3 16M3 21v-5h5" />,
  plus: <path d="M12 5v14M5 12h14" />,
  folder: <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />,
  search: (
    <>
      <circle cx="11" cy="11" r="7" />
      <path d="m20 20-3.5-3.5" />
    </>
  ),
  sidebar: (
    <>
      <rect x="3" y="3" width="18" height="18" rx="2" />
      <path d="M9 3v18" />
    </>
  ),
  moon: <path d="M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8z" />,
  bolt: <path d="M13 2 4 14h7l-1 8 9-12h-7z" />,
  thermo: <path d="M14 14.8V4a2 2 0 0 0-4 0v10.8a4 4 0 1 0 4 0z" />,
  port: <path d="M9 2v5M15 2v5M7 7h10v3a5 5 0 0 1-10 0zM12 15v7" />,
  tablet: (
    <>
      <rect x="4" y="2" width="16" height="20" rx="2.5" />
      <path d="M12 18h.01" />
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
  phone: (
    <>
      <rect x="6" y="2" width="12" height="20" rx="2.5" />
      <path d="M12 18h.01" />
    </>
  ),
  offline: (
    <>
      <path d="M2 2l20 20" />
      <path d="M5 12.55a11 11 0 0 1 5.17-2.39M10.71 5.05A16 16 0 0 1 22.58 9M1.42 9a15.9 15.9 0 0 1 4.7-2.88M8.53 16.11a6 6 0 0 1 6.95 0M12 20h.01" />
    </>
  ),
};

function Icon({ name, size = 15 }: { name: keyof typeof ICONS; size?: number }) {
  return (
    <svg {...SVG} width={size} height={size}>
      {ICONS[name]}
    </svg>
  );
}

const SHOT_CACHE = "adbhub-dash-shots";
const shotKey = (id: string) => `/__dash-shot/${encodeURIComponent(id)}`;

/** Last dashboard screenshot of a device, if the browser kept one. */
async function cachedShot(id: string): Promise<Blob | null> {
  if (!("caches" in window)) return null;
  try {
    const res = await (await caches.open(SHOT_CACHE)).match(shotKey(id));
    return res ? await res.blob() : null;
  } catch {
    return null;
  }
}

async function storeShot(id: string, blob: Blob) {
  if (!("caches" in window)) return;
  try {
    const cache = await caches.open(SHOT_CACHE);
    await cache.put(
      shotKey(id),
      new Response(blob, { headers: { "content-type": blob.type || "image/png" } }),
    );
  } catch {
    // Storage full or unavailable: the dashboard works without it.
  }
}

/** Run `fn` now (after `delay`) and then `every` ms after each run ends. */
function useLoop(fn: () => Promise<void>, every: number, delay: number, enabled: boolean) {
  const ref = useRef(fn);
  ref.current = fn;
  useEffect(() => {
    if (!enabled) return;
    let stopped = false;
    let timer: number | undefined;
    const tick = async () => {
      try {
        await ref.current();
      } catch {
        // The next round tries again.
      }
      if (!stopped) timer = window.setTimeout(tick, every);
    };
    timer = window.setTimeout(tick, delay);
    return () => {
      stopped = true;
      window.clearTimeout(timer);
    };
  }, [enabled, every, delay]);
}

type Shot = { url: string | null; off: boolean };
/** The hub's stored last screen-on picture, shown grayed out while the screen is off. */
type LastShot = { url: string; at: number };

/** "just now", "5 min ago", "3 h ago", "2 d ago". */
function ago(at: number, now: number): string {
  const s = Math.max(0, Math.round(now / 1000 - at));
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  return `${Math.floor(s / 86400)} d ago`;
}

function BatteryChip({ glance }: { glance: Glance }) {
  if (glance.battery_level === undefined) return null;
  const level = glance.battery_level;
  // Neutral unless low; charging shows a yellow bolt over the battery.
  const low = !glance.charging && level <= 15;
  return (
    <span
      class={low ? "dash-battery low" : "dash-battery"}
      title={`${level}%, ${glance.charging ? "charging" : "on battery"}`}
    >
      {glance.charging && (
        <span class="dash-battery-bolt">
          <Icon name="bolt" size={11} />
        </span>
      )}
      <span class="dash-battery-body">
        <span class="dash-battery-fill" style={{ width: `${level}%` }} />
        <span class="dash-battery-level">{level}</span>
      </span>
    </span>
  );
}

function Placeholder({ device, children }: { device: DashDevice; children?: ComponentChildren }) {
  return (
    <div class="dash-ph">
      {device.image_url && <img class="dash-ph-photo" src={device.image_url} alt="" />}
      {!device.image_url && device.form_factor === "tv" && (
        <svg class="dash-ph-art" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="0.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          {ICONS.tv}
        </svg>
      )}
      <div class="dash-ph-msg">{children}</div>
    </div>
  );
}

function DeviceCard({
  device,
  index,
  visible,
  onOpen,
  onInfo,
  onReconnect,
  onMenu,
  renderTransport,
}: {
  device: DashDevice;
  index: number;
  visible: boolean;
  onOpen: Props["onOpen"];
  onInfo: Props["onInfo"];
  onReconnect: Props["onReconnect"];
  onMenu: Props["onMenu"];
  renderTransport: Props["renderTransport"];
}) {
  const [glance, setGlance] = useState<Glance>({});
  const [shot, setShot] = useState<Shot>({ url: null, off: false });
  const [loaded, setLoaded] = useState(false);
  const [last, setLast] = useState<LastShot | null>(null);
  const lastRef = useRef<string | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const [showAdb, setShowAdb] = useState(false);
  const urlRef = useRef<string | null>(null);
  const alive = useRef(true);
  const id = encodeURIComponent(device.id);
  const active = device.online && visible;
  // Lite mode: smaller thumbnails, refreshed less often.
  const lite = useLite();
  const every = policy(lite).every;

  // Show the last picture right away (kept in Cache Storage across
  // visits) until a fresh one arrives.
  useEffect(() => {
    void cachedShot(device.id).then((blob) => {
      if (!blob || !alive.current || urlRef.current || !device.online) return;
      const url = URL.createObjectURL(blob);
      urlRef.current = url;
      setShot({ url, off: false });
    });
  }, [device.id]);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
      if (urlRef.current) URL.revokeObjectURL(urlRef.current);
      if (lastRef.current) URL.revokeObjectURL(lastRef.current);
    };
  }, []);

  // The stored picture comes from the hub's disk: no device access.
  const loadLast = async () => {
    const stored = await fetch(`/api/devices/${id}/lastshot`);
    if (!stored.ok || !alive.current) return;
    const at = Number(stored.headers.get("x-shot-at"));
    const url = URL.createObjectURL(await stored.blob());
    if (!alive.current) {
      URL.revokeObjectURL(url);
      return;
    }
    const old = lastRef.current;
    lastRef.current = url;
    setNow(Date.now());
    setLast({ url, at: Number.isFinite(at) && at > 0 ? at : 0 });
    if (old) window.setTimeout(() => URL.revokeObjectURL(old), 1000);
  };

  // An offline card shows the stored picture too.
  useEffect(() => {
    if (!device.online) void loadLast();
  }, [device.online, device.id]);

  // The age label of the last picture ticks along.
  useEffect(() => {
    if (!last) return;
    const t = window.setInterval(() => setNow(Date.now()), 30000);
    return () => window.clearInterval(t);
  }, [last]);

  // A device that went offline drops its stale picture.
  useEffect(() => {
    if (device.online) return;
    if (urlRef.current) URL.revokeObjectURL(urlRef.current);
    urlRef.current = null;
    setShot({ url: null, off: false });
    setGlance({});
    setLoaded(false);
  }, [device.online]);

  useLoop(
    async () => {
      const res = await fetch(`/api/devices/${id}/glance`);
      if (res.ok && alive.current) setGlance((await res.json()) as Glance);
    },
    every.glance,
    index * 250,
    active,
  );

  // Staggered, so the devices are not all captured in the same second.
  useLoop(
    async () => {
      const res = await fetch(`/api/devices/${id}/screenshot?mode=screencap${thumbQuery(lite)}`);
      if (!alive.current) return;
      if (res.status === 409) {
        setShot((s) => ({ ...s, off: true }));
        await loadLast();
        return;
      }
      if (!res.ok) return;
      const blob = await res.blob();
      void storeShot(device.id, blob);
      const url = URL.createObjectURL(blob);
      if (!alive.current) {
        URL.revokeObjectURL(url);
        return;
      }
      const old = urlRef.current;
      urlRef.current = url;
      setShot({ url, off: false });
      if (old) window.setTimeout(() => URL.revokeObjectURL(old), 1000);
    },
    every.shot,
    300 + index * 700,
    active,
  );

  const transports =
    device.transports && device.transports.length > 0
      ? device.transports
      : device.transport
        ? [device.transport]
        : [];
  const glanceRef = useRef(glance);
  glanceRef.current = glance;
  const trigger = useContextTrigger((x, y, from) => onMenu(device.id, x, y, from, glanceRef.current.screen_on));
  const kind = device.form_factor === "tv" ? "tv" : device.form_factor === "tablet" ? "tablet" : "phone";

  return (
    <article class={`${device.online ? "dash-card online" : "dash-card"}${kind === "tv" ? " tv" : ""}`} {...trigger} {...dropTarget(device)}>
      <button
        class="dash-info-btn dash-badge-btn dash-menu-btn"
        title="Actions (right-click)"
        aria-label={`Actions for ${device.label}`}
        aria-haspopup="menu"
        onClick={(e) => {
          e.stopPropagation();
          const b = e.currentTarget as HTMLElement;
          const r = b.getBoundingClientRect();
          onMenu(device.id, r.left, r.bottom + 4, b, glance.screen_on);
        }}
      >
        <Icon name="more" size={16} />
      </button>
      <button
        class="dash-shot"
        disabled={!device.online}
        title={device.online ? `Open the screen of ${device.label}` : `${device.label} is offline`}
        onClick={() => onOpen(device.id, "screen")}
      >
        {!device.online && last ? (
          <div class="dash-ph dash-last">
            <img class="dash-img loaded dash-img-off" src={last.url} alt={`Last screen of ${device.label}`} />
            <div class="dash-ph-msg dash-last-msg">
              <Icon name="offline" size={22} />
              <span>Offline{last.at > 0 ? ` \u00b7 last seen ${ago(last.at, now)}` : ""}</span>
            </div>
          </div>
        ) : !device.online ? (
          <Placeholder device={device}>
            <Icon name="offline" size={22} />
            <span>{device.state === "offline" ? "Offline" : device.state}</span>
          </Placeholder>
        ) : shot.off && last ? (
          <div class="dash-ph dash-last">
            <img class="dash-img loaded dash-img-off" src={last.url} alt={`Last screen of ${device.label}`} />
            <div class="dash-ph-msg dash-last-msg">
              <Icon name="moon" size={22} />
              <span>Screen off</span>
              {last.at > 0 && <small>Last seen {ago(last.at, now)}</small>}
            </div>
          </div>
        ) : shot.off ? (
          <Placeholder device={device}>
            <Icon name="moon" size={22} />
            <span>Screen off</span>
          </Placeholder>
        ) : shot.url ? (
          <img
            class={loaded ? "dash-img loaded" : "dash-img"}
            src={shot.url}
            alt={`Screen of ${device.label}`}
            onLoad={() => setLoaded(true)}
          />
        ) : (
          <div class="dash-ph dash-loading">
            <span class="dash-shimmer" />
          </div>
        )}
        <span class="dash-badges">
          <span class={device.online ? "dash-state online" : "dash-state"}>
            <span class="dash-dot" />
            {device.online ? "Online" : "Offline"}
          </span>
          {device.online && (
            <button
              class="dash-info-btn dash-badge-btn"
              title="Device info"
              aria-label={`Info for ${device.label}`}
              onClick={() => onInfo(device.id)}
            >
              <Icon name="info" size={16} />
            </button>
          )}
        </span>
      </button>
      <div class="dash-body">
        <div class="dash-title">
          <span class="dash-avatar">
            {device.image_url ? <img src={device.image_url} alt="" /> : <Icon name={kind} size={18} />}
          </span>
          <div class="dash-names">
            <strong>{device.label}</strong>
            <span>{device.model ?? device.id}</span>
          </div>
          {device.online && <BatteryChip glance={glance} />}
        </div>
        <div class="dash-chips">
          {device.online &&
            transports.map((t) => (
              <span key={t} class="dash-chip">
                {renderTransport(t)}
                {t}
              </span>
            ))}
          {device.server && (
            <span class="dash-chip" title={`Connected to the ${device.server} cluster node`}>
              <Icon name="port" size={12} />
              via {device.server}
            </span>
          )}
          {device.proxy_port && (
            <button
              class="dash-chip dash-chip-btn"
              title="ADB port: show the adb commands"
              onClick={() => setShowAdb(true)}
            >
              <Icon name="port" size={12} />:{device.proxy_port}
            </button>
          )}
          {showAdb && device.proxy_port && (
            <AdbCommands label={device.label} port={device.proxy_port} onClose={() => setShowAdb(false)} />
          )}
          {glance.temperature !== undefined && device.online && (
            <span class="dash-chip" title="Battery temperature">
              <Icon name="thermo" size={12} />
              {glance.temperature.toFixed(1)} °C
            </span>
          )}
        </div>
        <div class="dash-actions">
          {device.online ? (
            <>
              <button class="btn" onClick={() => onOpen(device.id, "shell")}>
                <Icon name="shell" />
                Shell
              </button>
              <button class="btn" onClick={() => onOpen(device.id, "apps")}>
                <Icon name="apps" />
                Apps
              </button>
            </>
          ) : device.connect_targets.length > 0 ? (
            <button class="btn primary" onClick={() => onReconnect(device.id, device.label)}>
              <Icon name="refresh" />
              Reconnect
            </button>
          ) : (
            <span class="dash-hint">Plug in the device over USB to bring it online.</span>
          )}
        </div>
      </div>
    </article>
  );
}

/** Phone-sized layouts, where the sidebar is hidden (the 860px breakpoint of styles.css). */
const NARROW = "(max-width: 860px)";

/** The floating button shows on narrow screens and in the installed dashboard. */
function useFabVisible(): boolean {
  const [narrow, setNarrow] = useState(() => window.matchMedia(NARROW).matches);
  useEffect(() => {
    const m = window.matchMedia(NARROW);
    const on = () => setNarrow(m.matches);
    m.addEventListener("change", on);
    return () => m.removeEventListener("change", on);
  }, []);
  return narrow || isStandalone();
}

const BACKEND_TEXT = {
  connecting: "Connecting to adbhub…",
  online: "adbhub is online",
  offline: "adbhub is offline, reconnecting…",
};

export function Dashboard({
  devices,
  backend,
  sidebarOpen,
  onToggleSidebar,
  onOpen,
  onInfo,
  onReconnect,
  onMenu,
  onAdd,
  scanNew,
  onSearch,
  onRefresh,
  renderTransport,
}: Props) {
  const fab = useFabVisible();
  const installable = useInstallable();
  const [visible, setVisible] = useState(!document.hidden);
  useEffect(() => {
    const on = () => setVisible(!document.hidden);
    document.addEventListener("visibilitychange", on);
    return () => document.removeEventListener("visibilitychange", on);
  }, []);
  const online = devices.filter((d) => d.online).length;
  // Online devices first, in their usual order.
  const sorted = [...devices].sort((a, b) => Number(b.online) - Number(a.online));

  return (
    <>
      <header class="topbar">
        <div class="topbar-left">
          <button
            class="btn icon-only sidebar-toggle"
            title={sidebarOpen ? "Hide sidebar" : "Show sidebar"}
            onClick={onToggleSidebar}
          >
            <Icon name="sidebar" size={16} />
          </button>
          <h1 class="dash-heading">Dashboard</h1>
        </div>
        <div class="topbar-right">
          <LiteBadge />
          <button class="btn icon-only" title="Search actions, apps and devices (Ctrl+K)" onClick={onSearch}>
            <Icon name="search" size={16} />
          </button>
        </div>
      </header>
      <section class="stage">
        <div class={fab ? "stage-scroll dash has-fab" : "stage-scroll dash"}>
          <div class="dash-summary">
            <span class="dash-count">
              <strong>{online}</strong>
              <span>/ {devices.length} online</span>
            </span>
            <span class={`dash-backend ${backend}`} title={BACKEND_TEXT[backend]}>
              <span class="dash-dot" />
              {BACKEND_TEXT[backend]}
            </span>
            <button class="btn dash-pair" onClick={onAdd} title="Scan the network, connect or pair a device">
              <Icon name="plus" />
              Add device{scanNew > 0 ? ` (${scanNew})` : ""}
            </button>
          </div>
          <NotificationSummary
            devices={devices}
            visible={visible}
            onOpen={(id) => onOpen(id, "notifications")}
          />
          {devices.length === 0 ? (
            <div class="empty-state">
              <strong>No devices yet</strong>
              <span>Plug in a phone or tablet, or find one on the network.</span>
              <button class="btn primary" onClick={onAdd}>
                <Icon name="plus" />
                Add device{scanNew > 0 ? ` (${scanNew} new)` : ""}
              </button>
            </div>
          ) : (
            <div class="dash-grid">
              {sorted.map((d, i) => (
                <DeviceCard
                  key={d.id}
                  device={d}
                  index={i}
                  visible={visible}
                  onOpen={onOpen}
                  onInfo={onInfo}
                  onReconnect={onReconnect}
                  onMenu={onMenu}
                  renderTransport={renderTransport}
                />
              ))}
            </div>
          )}
        </div>
      </section>
      {fab && (
        <FloatingNav plain title="Dashboard actions (drag to move)">
          <button class="btn icon-only" title="Add device: scan, connect or pair" aria-label="Add device" onClick={onAdd}>
            <Icon name="plus" size={20} />
            {scanNew > 0 && <span class="float-nav-badge">{scanNew}</span>}
          </button>
          <button class="btn icon-only" title="Search actions, apps and devices" aria-label="Search" onClick={onSearch}>
            <Icon name="search" size={20} />
          </button>
          <button class="btn icon-only" title="Refresh the device list" aria-label="Refresh" onClick={onRefresh}>
            <Icon name="refresh" size={20} />
          </button>
          {installable && (
            <button
              class="btn icon-only"
              title="Install adbhub as an app"
              aria-label="Install adbhub as an app"
              onClick={() => void promptInstall()}
            >
              <Icon name="install" size={20} />
            </button>
          )}
        </FloatingNav>
      )}
    </>
  );
}
