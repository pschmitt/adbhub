import type { JSX } from "preact";
import { createPortal } from "preact/compat";
import { useEffect, useRef, useState } from "preact/hooks";
import {
  AppAdminDialog,
  AppJobToasts,
  installPwa,
  AppTileMenu,
  BulkBar,
  type AdminRequest,
} from "./components/AppAdmin";
import { AppInfoDialog } from "./components/AppInfo";
import { CommandPalette, PaletteEntry } from "./components/CommandPalette";
import { ConfirmDialog, ContextMenu, useContextTrigger, type MenuState } from "./components/ContextMenu";
import { Dashboard } from "./components/Dashboard";
import { DeviceSwitcher, MobileTabBar, type NavItem } from "./components/MobileNav";
import { canDisconnect, deviceActions, disconnectLabel, type DeviceKey } from "./deviceActions";
import { DEFAULT_PATH, FileExplorer, FilesPage, FxIcon } from "./components/FileExplorer";
import { Logcat } from "./components/Logcat";
import { Notifications } from "./components/Notifications";
import { DeviceInfo } from "./components/DeviceInfo";
import { DeclaroidPanel } from "./components/DeclaroidPanel";
import { LITE_MODES, openLiteSettings, policy, setLiteMode, useConnection } from "./connection";
import { LiteBadge } from "./components/LiteBadge";
import { useNotify } from "./notify";
import { saveNavStyle, useNavStyle } from "./components/FloatingNav";
import { buildStreamSettings, useStreamPrefs } from "./streamPrefs";
import { cycleLite, liteSummary } from "./liteQuick";
import { StreamSettingsDialog, Switch, type Setting } from "./components/StreamSettings";
import { InstallSheet } from "./components/InstallSheet";
import { AddDevice, type ScanOverview } from "./components/AddDevice";
import { NotifySettings } from "./components/NotifySettings";
import {
  DisplayPreset,
  ORIENTATIONS,
  ScrcpyViewer,
  AudioRole,
  ViewerActions,
} from "./components/ScrcpyViewer";
import { SettingsPanel } from "./components/SettingsPanel";
import { ShellPane } from "./components/ShellPane";
import { ScreenshotDialog, type ShotMode } from "./components/Screenshot";
import { toast, withToast } from "./toast";
import { APPS_CHANGED, dropTarget } from "./apkDrop";
import { affects, appIconUrl, appToastsOn, bumpIcons, setAppToasts, toastsFor, type AppsEvent } from "./appsLive";
import { type AppJob, initJobs, takeFinished, upsertJob, useJobs } from "./appJobs";
import { type DeclaroidJob, initDeclaroidJobs, upsertDeclaroidJob } from "./declaroidJobs";
import { DeclaroidJobToasts } from "./components/DeclaroidJobToasts";
import { StreamStart } from "./components/StreamStart";
import { loadAutoStream, saveAutoStream } from "./autoStream";
import { usePortalRoot } from "./portal";
import { isStandalone, promptInstall, useInstallable } from "./install";

interface DeviceCommandView {
  id: string;
  label: string;
  auto_on_offline_select: boolean;
  /** The device's connect command: replaced by Disconnect while it is online. */
  connect?: boolean;
}

interface DeviceView {
  id: string;
  label: string;
  configured: boolean;
  online: boolean;
  serial: string | null;
  state: string;
  transport: string | null;
  transports?: string[];
  form_factor?: string;
  image_url?: string | null;
  model: string | null;
  proxy_port: number | null;
  connect_targets: string[];
  commands?: DeviceCommandView[];
  can_unlock?: boolean;
  /** Hub default: the Screen tab starts the stream by itself. */
  auto_stream?: boolean;
  confirm?: { connect: boolean; unlock: boolean };
  usb_stuck?: boolean;
  /** Cluster node this device hangs off; null/absent: this host's adb server. */
  server?: string | null;
}

interface ClusterNode {
  name: string;
  up: boolean;
  route: string | null;
  remote: string | null;
  since: number | null;
  last_error: string | null;
}

/** Icons for the remote-app display size presets. */
function PresetIcon({ preset }: { preset: DisplayPreset }) {
  const common = {
    width: 14,
    height: 14,
    viewBox: "0 0 24 24",
    fill: "none",
    stroke: "currentColor",
    "stroke-width": 2,
    "stroke-linecap": "round",
    "stroke-linejoin": "round",
  } as const;
  switch (preset) {
    case "phone":
      return (
        <svg {...common}>
          <rect x="6" y="2" width="12" height="20" rx="2" />
          <line x1="11" y1="18" x2="13" y2="18" />
        </svg>
      );
    case "tablet":
      return (
        <svg {...common}>
          <rect x="4" y="2" width="16" height="20" rx="2" />
          <line x1="11" y1="18" x2="13" y2="18" />
        </svg>
      );
    case "window":
      return (
        <svg {...common}>
          <rect x="2" y="4" width="20" height="16" rx="2" />
          <line x1="2" y1="9" x2="22" y2="9" />
          <line x1="5.5" y1="6.5" x2="5.51" y2="6.5" />
          <line x1="8.5" y1="6.5" x2="8.51" y2="6.5" />
        </svg>
      );
    default:
      // Device screen: the physical display, full size.
      return (
        <svg {...common}>
          <polyline points="15 3 21 3 21 9" />
          <polyline points="9 21 3 21 3 15" />
          <line x1="21" y1="3" x2="14" y2="10" />
          <line x1="3" y1="21" x2="10" y2="14" />
        </svg>
      );
  }
}

function TransportIcon({ kind }: { kind: string }) {
  if (kind === "usb") {
    return (
      <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
        <line x1="12" y1="20" x2="12" y2="4" />
        <polyline points="9 7 12 4 15 7" />
        <circle cx="12" cy="20" r="1.5" fill="currentColor" />
        <path d="M12 16 7 12V9" />
        <circle cx="7" cy="8.5" r="1.3" fill="currentColor" />
        <path d="M12 14 17 10V8" />
        <rect x="15.8" y="6.8" width="2.4" height="2.4" fill="currentColor" />
      </svg>
    );
  }
  if (kind === "tunnel") {
    return (
      <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
        <rect x="3" y="11" width="18" height="11" rx="2" />
        <path d="M7 11V7a5 5 0 0 1 10 0v4" />
      </svg>
    );
  }
  return (
    <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
      <path d="M5 12.55a11 11 0 0 1 14.08 0" />
      <path d="M1.42 9a16 16 0 0 1 21.16 0" />
      <path d="M8.53 16.11a6 6 0 0 1 6.95 0" />
      <line x1="12" y1="20" x2="12.01" y2="20" />
    </svg>
  );
}

function DeviceAvatar({ device }: { device: DeviceView }) {
  return (
    <div class="device-avatar">
      {device.image_url ? (
        <img src={device.image_url} alt={device.label} />
      ) : device.form_factor === "tv" ? (
        <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
          <rect x="2" y="3" width="20" height="11" rx="2" />
          <path d="M12 14v2.5" />
          <rect x="7" y="17" width="10" height="4" rx="1.6" />
          <path d="M15 19h.01" />
        </svg>
      ) : device.form_factor === "tablet" ? (
        <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
          <rect x="4" y="2" width="16" height="20" rx="2.5" />
          <line x1="12" y1="18" x2="12.01" y2="18" />
        </svg>
      ) : (
        <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
          <rect x="6" y="2" width="12" height="20" rx="2.5" />
          <line x1="12" y1="18" x2="12.01" y2="18" />
        </svg>
      )}
      <span class={device.online ? "avatar-dot online" : "avatar-dot"} />
    </div>
  );
}

interface RemoteApp {
  package: string;
  activity: string | null;
  label: string;
  has_icon: boolean;
  /** Blocks screenshots: streams black (unless the screenshot module is on). */
  secure?: boolean;
  system?: boolean;
  uninstallable?: boolean;
}

const TABS: PickerOption<Tab>[] = [
  {
    id: "screen",
    label: "Screen",
    icon: (
      <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="2" width="14" height="20" rx="2"/><line x1="12" y1="18" x2="12.01" y2="18"/></svg>
    ),
  },
  {
    id: "apps",
    label: "Apps",
    icon: (
      <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="14" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/></svg>
    ),
  },
  {
    id: "shell",
    label: "Shell",
    icon: (
      <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="4 17 10 11 4 5"/><line x1="12" y1="19" x2="20" y2="19"/></svg>
    ),
  },
  {
    id: "logcat",
    label: "Logcat",
    icon: (
      <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9z"/><polyline points="14 3 14 9 20 9"/><line x1="8" y1="13" x2="16" y2="13"/><line x1="8" y1="17" x2="14" y2="17"/></svg>
    ),
  },
  {
    id: "files",
    label: "Files",
    icon: <FxIcon name="folder" />,
  },
  {
    id: "notifications",
    label: "Notifications",
    icon: (
      <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9"/><path d="M10.3 21a1.94 1.94 0 0 0 3.4 0"/></svg>
    ),
  },
  {
    id: "declaroid",
    label: "Declaroid",
    icon: (
      <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16z"/><polyline points="3.27 6.96 12 12.01 20.73 6.96"/><line x1="12" y1="22.08" x2="12" y2="12"/></svg>
    ),
  },
  {
    id: "settings",
    label: "Settings",
    icon: (
      <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33h0a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51h0a1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82v0a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>
    ),
  },
];

interface PickerOption<T extends string> {
  id: T;
  label: string;
  icon: JSX.Element;
}

/** A dropdown button: shows the current option, lists all of them on tap. */
function Picker<T extends string>({
  value,
  options,
  onSelect,
  title,
  class: cls,
}: {
  value: T;
  options: PickerOption<T>[];
  onSelect: (v: T) => void;
  title?: string;
  class?: string;
}) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const close = (e: PointerEvent) => {
      if (!ref.current?.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", close);
    return () => document.removeEventListener("pointerdown", close);
  }, [open]);
  const current = options.find((o) => o.id === value) ?? options[0];
  return (
    <div class={cls ? `menu-wrap picker ${cls}` : "menu-wrap picker"} ref={ref}>
      <button
        class="btn picker-btn"
        title={title}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
      >
        {current.icon}
        <span>{current.label}</span>
        <svg class="picker-chevron" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6" /></svg>
      </button>
      {open && (
        <div class="menu-dropdown picker-menu" role="menu">
          {title && <div class="menu-label">{title}</div>}
          {options.map((o) => (
            <button
              key={o.id}
              role="menuitemradio"
              aria-checked={o.id === value}
              class={o.id === value ? "menu-item active" : "menu-item"}
              onClick={() => {
                onSelect(o.id);
                setOpen(false);
              }}
            >
              <span class="menu-item-icon">
                {o.icon}
                {o.label}
              </span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

const MENU_ICONS: Record<string, JSX.Element> = {
  settings: (
    <>
      <path d="M4 6h10M18 6h2M4 12h2M10 12h10M4 18h12M20 18h0" />
      <circle cx="16" cy="6" r="2" />
      <circle cx="8" cy="12" r="2" />
      <circle cx="18" cy="18" r="2" />
    </>
  ),
  back: (
    <>
      <path d="M19 12H5" />
      <path d="M12 19l-7-7 7-7" />
    </>
  ),
  leaf: (
    <>
      <path d="M11 20A7 7 0 0 1 9.8 6.1C15.5 5 17 4.48 19 2c1 2 2 4.18 2 8 0 5.5-4.78 10-10 10Z" />
      <path d="M2 21c0-3 1.85-5.36 5.08-6C9.5 14.52 12 13 13 12" />
    </>
  ),
  scan: (
    <>
      <circle cx="12" cy="12" r="9" />
      <circle cx="12" cy="12" r="4.5" />
      <path d="M12 12 18 6" />
    </>
  ),
  install: (
    <>
      <rect x="5" y="2" width="14" height="20" rx="2.5" />
      <path d="M12 7v7M9 11l3 3 3-3M9 18h6" />
    </>
  ),
  stats: <path d="M3 12h4l3-8 4 16 3-8h4" />,
  touch: (
    <>
      <path d="M22 14a8 8 0 0 1-8 8" />
      <path d="M18 11v-1a2 2 0 0 0-2-2a2 2 0 0 0-2 2" />
      <path d="M14 10V9a2 2 0 0 0-2-2a2 2 0 0 0-2 2v1" />
      <path d="M10 9.5V4a2 2 0 0 0-2-2a2 2 0 0 0-2 2v10" />
      <path d="M18 11a2 2 0 1 1 4 0v3a8 8 0 0 1-8 8h-2c-2.8 0-4.5-.86-5.99-2.34l-3.6-3.6a2 2 0 0 1 2.83-2.82L7 15" />
    </>
  ),
  resize: (
    <>
      <rect x="3" y="3" width="18" height="18" rx="2" />
      <path d="M14 7h3v3" />
      <path d="M10 17H7v-3" />
      <path d="m17 7-4 4" />
      <path d="m7 17 4-4" />
    </>
  ),
  unplug: (
    <>
      <path d="M18.8 13.2l1.4-1.4a4 4 0 0 0-5.6-5.6l-1.4 1.4" />
      <path d="M5.2 10.8l-1.4 1.4a4 4 0 0 0 5.6 5.6l1.4-1.4" />
      <path d="M8 3v2" />
      <path d="M3 8h2" />
      <path d="M16 19v2" />
      <path d="M19 16h2" />
    </>
  ),
  plug: (
    <>
      <path d="M9 2v5" />
      <path d="M15 2v5" />
      <path d="M6 7h12v4a6 6 0 0 1-12 0z" />
      <path d="M12 17v5" />
    </>
  ),
  rotate: (
    <>
      <path d="M21 12a9 9 0 1 1-3-6.7L21 8" />
      <path d="M21 3v5h-5" />
    </>
  ),
  volume: (
    <>
      <path d="M11 5 6 9H2v6h4l5 4z" />
      <path d="M15.5 8.5a5 5 0 0 1 0 7M19 5a10 10 0 0 1 0 14" />
    </>
  ),
  vibrate: (
    <>
      <rect x="8" y="3" width="8" height="18" rx="2" />
      <path d="M4 8v8M20 8v8M1 10.5v3M23 10.5v3" />
    </>
  ),
  sun: (
    <>
      <circle cx="12" cy="12" r="4" />
      <path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4" />
    </>
  ),
  unlock: (
    <>
      <rect x="4" y="11" width="16" height="10" rx="2" />
      <path d="M8 11V7a4 4 0 0 1 7.8-1.2" />
    </>
  ),
  key: (
    <>
      <circle cx="7.5" cy="15.5" r="4.5" />
      <path d="m10.7 12.3 9.3-9.3M16 7l3 3M18 5l2 2" />
    </>
  ),
  monitor: (
    <>
      <rect x="2" y="4" width="20" height="13" rx="2" />
      <path d="M8 21h8M12 17v4" />
    </>
  ),
  phone: (
    <>
      <rect x="7" y="2" width="10" height="20" rx="2" />
      <path d="M11 18h2" />
    </>
  ),
  tablet: (
    <>
      <rect x="2" y="5" width="20" height="14" rx="2" />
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
  fit: (
    <>
      <path d="M15 3h6v6M9 21H3v-6M21 3l-7 7M3 21l7-7" />
    </>
  ),
  expand: (
    <>
      <path d="M8 3H5a2 2 0 0 0-2 2v3M21 8V5a2 2 0 0 0-2-2h-3M3 16v3a2 2 0 0 0 2 2h3M16 21h3a2 2 0 0 0 2-2v-3" />
    </>
  ),
  refresh: (
    <>
      <path d="M3 12a9 9 0 0 1 15-6.7L21 8M21 3v5h-5M21 12a9 9 0 0 1-15 6.7L3 16M3 21v-5h5" />
    </>
  ),
  bell: (
    <>
      <path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9" />
      <path d="M10.3 21a1.94 1.94 0 0 0 3.4 0" />
    </>
  ),
  plus: <path d="M12 5v14M5 12h14" />,
  dashboard: (
    <>
      <rect x="3" y="3" width="7" height="9" rx="1.5" />
      <rect x="14" y="3" width="7" height="5" rx="1.5" />
      <rect x="14" y="12" width="7" height="9" rx="1.5" />
      <rect x="3" y="16" width="7" height="5" rx="1.5" />
    </>
  ),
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
  camera: (
    <>
      <path d="M4 8h3l2-3h6l2 3h3v11H4z" />
      <circle cx="12" cy="13" r="3.5" />
    </>
  ),
  info: (
    <>
      <circle cx="12" cy="12" r="9" />
      <path d="M12 11v5" />
      <path d="M12 8h.01" />
    </>
  ),
};

/** Render into `target` when set (the fullscreen element), else in place. */
function MaybePortal({ target, children }: { target: Element | null; children: JSX.Element }) {
  return target ? createPortal(children, target) : children;
}

/** A 16px stroke icon for overflow-menu items. */
/** A Material-style on/off switch for menu rows (the row is the button). */
interface ReconnectResult {
  error?: string;
  results?: { target: string; ok: boolean; message: string }[];
}

/** Reconnect a device's ADB connect targets, with a toast for the outcome. */
function reconnectDevice(id: string, label: string) {
  return withToast(
    `Reconnecting ${label}…`,
    async () => {
      const res = await fetch(`/api/devices/${encodeURIComponent(id)}/reconnect`, { method: "POST" });
      const data = (await res.json().catch(() => ({}))) as ReconnectResult;
      if (!res.ok) throw new Error(data.error || `Reconnect failed (HTTP ${res.status})`);
      return data;
    },
    (data) => {
      const results = data.results ?? [];
      const good = results.find((r) => r.ok && /connected to/i.test(r.message));
      if (good) return { ok: true, text: `${label} is connected` };
      const why = results.map((r) => r.message).filter(Boolean).join("; ");
      return { ok: false, text: `${label}: ${why || "no connect target answered"}` };
    },
    "screen",
  );
}

/** Drop a device's network adb connection, with a toast for the outcome. */
function disconnectDevice(id: string, label: string) {
  return withToast(
    `Disconnecting ${label}…`,
    async () => {
      const res = await fetch(`/api/devices/${encodeURIComponent(id)}/disconnect`, { method: "POST" });
      const data = (await res.json().catch(() => ({}))) as { error?: string };
      if (!res.ok) throw new Error(data.error || `Disconnect failed (HTTP ${res.status})`);
      return data;
    },
    () => ({ ok: true, text: `${label} is disconnected` }),
  );
}

/** Press a device key (`POST /api/devices/{id}/key`), with a toast for the outcome. */
function sendDeviceKey(d: { id: string; label: string }, key: DeviceKey, label: string, confirmed: boolean) {
  return withToast(
    `${label}…`,
    async () => {
      const res = await fetch(`/api/devices/${encodeURIComponent(d.id)}/key`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ keys: [key], confirmed }),
      });
      const data = (await res.json().catch(() => ({}))) as { error?: string };
      if (!res.ok) throw new Error(data.error || `${label} failed (HTTP ${res.status})`);
    },
    () => ({ ok: true, text: `${label}: ${d.label}` }),
  );
}

/** Unlock with the PIN the hub has for the device. */
function sendUnlock(d: { id: string; label: string }) {
  return withToast(
    `Unlocking ${d.label}…`,
    async () => {
      const res = await fetch(`/api/devices/${encodeURIComponent(d.id)}/unlock`, { method: "POST" });
      const data = (await res.json().catch(() => ({}))) as { error?: string; locked?: boolean };
      if (!res.ok) throw new Error(data.error || `Unlock failed (HTTP ${res.status})`);
      return data;
    },
    (data) =>
      data.locked
        ? { ok: false, text: `${d.label} is still locked` }
        : { ok: true, text: `${d.label} is unlocked` },
  );
}

function copyText(text: string, what: string) {
  navigator.clipboard.writeText(text).then(
    () => toast(`Copied ${what}`, "ok"),
    () => toast(`Could not copy ${what}`, "err"),
  );
}

interface SidebarRowProps {
  d: DeviceView;
  active: boolean;
  onSelect: () => void;
  onInfo: () => void;
  onMenu: (x: number, y: number, from: HTMLElement) => void;
}

/** A device in the sidebar: select, info and the actions menu (right-click, long press, ⋯). */
function SidebarRow({ d, active, onSelect, onInfo, onMenu }: SidebarRowProps) {
  const trigger = useContextTrigger(onMenu);
  return (
    <div class={active ? "device-row active" : "device-row"} {...trigger} {...dropTarget(d)}>
      <button class={active ? "device-item active" : "device-item"} aria-haspopup="menu" onClick={onSelect}>
        <DeviceAvatar device={d} />
        <div class="device-info">
          <span class="device-label">{d.label}</span>
          <div class="device-meta">
            {d.online ? (
              (d.transports && d.transports.length > 0 ? d.transports : [d.transport ?? "online"]).map((t) => (
                <span key={t} class="meta-badge">
                  <TransportIcon kind={t} />
                  <span>{t}</span>
                </span>
              ))
            ) : (
              <span>{d.state}</span>
            )}
            {d.proxy_port && <span>:{d.proxy_port}</span>}
            {d.server && (
              <span class="meta-badge" title={`Connected to the ${d.server} cluster node`}>
                <MenuIcon name="plug" size={12} />
                <span>via {d.server}</span>
              </span>
            )}
          </div>
        </div>
      </button>
      {d.online && (
        <button
          class="device-info-btn shifted"
          title="Device info"
          aria-label={`Info for ${d.label}`}
          onClick={(e) => {
            e.stopPropagation();
            onInfo();
          }}
        >
          <MenuIcon name="info" />
        </button>
      )}
      <button
        class="device-info-btn device-menu-btn"
        title="Actions (right-click)"
        aria-label={`Actions for ${d.label}`}
        aria-haspopup="menu"
        onClick={(e) => {
          e.stopPropagation();
          const b = e.currentTarget as HTMLElement;
          const r = b.getBoundingClientRect();
          onMenu(r.left, r.bottom + 4, b);
        }}
      >
        <svg width="16" height="16" viewBox="0 0 24 24" fill="currentColor"><circle cx="5" cy="12" r="2" /><circle cx="12" cy="12" r="2" /><circle cx="19" cy="12" r="2" /></svg>
      </button>
    </div>
  );
}

function MenuIcon({ name, size = 16 }: { name: keyof typeof MENU_ICONS; size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
      {MENU_ICONS[name]}
    </svg>
  );
}

type BackendState = "connecting" | "online" | "offline";

const BACKEND_LABEL: Record<BackendState, string> = {
  connecting: "Connecting to adbhub…",
  online: "adbhub is online",
  offline: "adbhub is offline, reconnecting…",
};

/** The logo with a small dot for the backend connection. */
function BrandLogo({ state, class: cls }: { state: BackendState; class?: string }) {
  return (
    <span class={cls ? `brand-logo ${cls}` : "brand-logo"} title={BACKEND_LABEL[state]}>
      <img src="/icon.svg" alt="adbhub" />
      <span class={`backend-dot ${state}`} role="status" aria-label={BACKEND_LABEL[state]} />
    </span>
  );
}

type Tab = "screen" | "apps" | "shell" | "logcat" | "files" | "notifications" | "declaroid" | "settings";

/**
 * The dashboard lives under /hub, so its installed app's scope (/hub/) does
 * not contain the remote apps' (/app/...): Android would otherwise treat
 * every remote app as "already installed". Old root URLs redirect here.
 */
const HUB = "/hub";

/**
 * A whole device as an installed app lives at `/dev/<id>/`: a scope of its
 * own (the hub's and the remote apps' are not inside it). `PWA_DEVICE` is the
 * device that page was opened for; it keeps the view focused on it.
 */
const PWA_DEVICE: string | null = (() => {
  const m = window.location.pathname.match(/^\/dev\/([^/]+)/);
  return m ? decodeURIComponent(m[1]) : null;
})();

/** The URL of a route: under /hub, or under /dev/<id> for the device app's own device. */
function appUrl(rel: string): string {
  if (PWA_DEVICE) {
    const own = `/device/${encodeURIComponent(PWA_DEVICE)}`;
    if (rel === own || rel.startsWith(`${own}/`)) {
      return `/dev/${encodeURIComponent(PWA_DEVICE)}${rel.slice(own.length)}`;
    }
  }
  return HUB + rel;
}

/** The dashboard route without the /hub prefix ("/", "/device/...", ...). */
function hubPath(): string {
  const p = window.location.pathname;
  // /dev/<id>[/tab...] is the device route of the hub.
  const dev = p.match(/^\/dev\/([^/]+)(\/.*)?$/);
  if (dev) return `/device/${dev[1]}${dev[2] ?? ""}`;
  if (p === HUB) return "/";
  return p.startsWith(`${HUB}/`) ? p.slice(HUB.length) : p;
}

function parseRemoteAppRoute(): { device: string; pkg: string } | null {
  const m = window.location.pathname.match(/^\/app\/([^/]+)\/([^/]+)\/?$/);
  if (!m) return null;
  return { device: decodeURIComponent(m[1]), pkg: decodeURIComponent(m[2]) };
}

/** Path segments after a route prefix: absent is the default folder, empty is `/`. */
function decodeFilesPath(rest: string | undefined): string {
  if (rest === undefined) return DEFAULT_PATH;
  return `/${rest.split("/").filter(Boolean).map(decodeURIComponent).join("/")}`;
}

function encodeFilesPath(path: string): string {
  const segs = path.split("/").filter(Boolean).map(encodeURIComponent);
  return segs.length ? `/${segs.join("/")}` : "/";
}

/** `/device/<id>[/<tab>]`, `/device/<id>/apps/<pkg>` or `/device/<id>/files/<path>`. */
function parseDeviceRoute(): { device: string; tab: Tab; app: string | null; filesPath: string } | null {
  const f = hubPath().match(/^\/device\/([^/]+)\/files(?:\/(.*))?$/);
  if (f) {
    return { device: decodeURIComponent(f[1]), tab: "files", app: null, filesPath: decodeFilesPath(f[2]) };
  }
  const m = hubPath().match(
    /^\/device\/([^/]+)(?:\/(screen|apps|shell|logcat|notifications|declaroid|settings)(?:\/([^/]+))?)?\/?$/,
  );
  if (!m) return null;
  const tab = (m[2] as Tab | undefined) ?? "screen";
  const app = tab === "apps" && m[3] ? decodeURIComponent(m[3]) : null;
  return { device: decodeURIComponent(m[1]), tab, app, filesPath: DEFAULT_PATH };
}

/** The global file explorer: `/files` (drives) or `/files/<device>[/<path>]`. */
function parseFilesRoute(): { device: string | null; path: string } | null {
  const m = hubPath().match(/^\/files(?:\/([^/]+)(?:\/(.*))?)?$/);
  if (!m) return null;
  return {
    device: m[1] ? decodeURIComponent(m[1]) : null,
    path: m[1] ? decodeFilesPath(m[2]) : DEFAULT_PATH,
  };
}

function filesRoutePath(device: string | null, path: string): string {
  return device ? `/files/${encodeURIComponent(device)}${encodeFilesPath(path)}` : "/files";
}

/** `/` and `/dashboard` are the dashboard; deep links select a device. */
function isDashboardPath(): boolean {
  return /^\/(dashboard)?\/?$/.test(hubPath());
}

function routePath(device: string, tab: Tab, app: string | null, filesPath = DEFAULT_PATH): string {
  if (tab === "files") return `/device/${encodeURIComponent(device)}/files${encodeFilesPath(filesPath)}`;
  const base = `/device/${encodeURIComponent(device)}/${tab}`;
  return app ? `${base}/${encodeURIComponent(app)}` : base;
}

/** `/dev/<id>[/]?install`: the device's install screen (not in the installed app). */
function parseDeviceInstallRoute(): string | null {
  const m = window.location.pathname.match(/^\/dev\/([^/]+)\/?$/);
  if (!m || !new URLSearchParams(window.location.search).has("install") || isStandalone()) return null;
  return decodeURIComponent(m[1]);
}

/** The launch page (and scope) of a device installed as an app. */
function devicePwaHref(id: string): string {
  return `/dev/${encodeURIComponent(id)}/`;
}

/** A remote app's own page: the stream, or first its install screen. */
function RemoteAppPage({ device, pkg }: { device: string; pkg: string }) {
  const [installing, setInstalling] = useState(
    () =>
      new URLSearchParams(window.location.search).has("install") &&
      !isStandalone(),
  );
  if (installing) {
    return (
      <InstallSheet
        device={device}
        pkg={pkg}
        onOpen={() => {
          window.history.replaceState(null, "", window.location.pathname);
          setInstalling(false);
        }}
      />
    );
  }
  return <RemoteAppViewer device={device} pkg={pkg} />;
}

/**
 * The installed remote app: the stream plus the same "Stream settings" dialog
 * as the hub, opened from the floating button or the bottom dock (this page
 * has no overflow menu).
 */
function RemoteAppViewer({ device, pkg }: { device: string; pkg: string }) {
  const conn = useConnection();
  const prefs = useStreamPrefs(device, false, { key: "adbhub.appDisplayPreset", fallback: "window" });
  const [showSettings, setShowSettings] = useState(false);
  const [streamSize, setStreamSize] = useState<{ width: number; height: number } | null>(null);
  const viewerActionsRef = useRef<ViewerActions | null>(null);
  // Notification forwarding lives for the page's whole life; the dialog shows and drives it.
  const notify = useNotify(device, pkg);
  const navStyle = useNavStyle();
  // In fullscreen only the stream is drawn: the dialog goes into it.
  const root = usePortalRoot();
  const settings = buildStreamSettings({
    dev: { id: device, online: true },
    tab: "screen",
    activeRemoteApp: pkg,
    prefs,
    conn,
    viewerActionsRef,
    streamSize,
    icon: (name) => <MenuIcon name={name} />,
    notify,
    layout: { style: navStyle, set: saveNavStyle },
  });
  return (
    <>
      <ScrcpyViewer
        deviceId={device}
        startApp={pkg}
        appLabel={document.title.replace(/\s*\([^)]*\)\s*$/, "") || pkg}
        // The app's own display, sized to this screen.
        displayPreset={prefs.displayPreset}
        standalone
        stayAwake={prefs.stayAwake}
        orientation={prefs.orientation}
        autoUnlock={prefs.autoUnlock}
        autoResizeFs={prefs.autoResizeFs}
        showTouches={prefs.showTouches}
        statsForNerds={prefs.statsForNerds}
        audio={prefs.audioOn}
        audioInLite={prefs.audioInLite}
        vibration={prefs.vibrationOn}
        actionsRef={viewerActionsRef}
        onSize={setStreamSize}
        onOpenSettings={() => setShowSettings(true)}
      />
      {showSettings &&
        createPortal(
          <StreamSettingsDialog
            settings={settings}
            onClose={() => setShowSettings(false)}
            onApplied={(n) => {
              toast(`${n} setting${n > 1 ? "s" : ""} applied (restarting the stream)`, "ok", "screen");
              setShowSettings(false);
            }}
          />,
          root,
        )}
    </>
  );
}

export function App() {
  const remoteRoute = parseRemoteAppRoute();
  if (remoteRoute) return <RemoteAppPage device={remoteRoute.device} pkg={remoteRoute.pkg} />;
  const installRoute = parseDeviceInstallRoute();
  if (installRoute) {
    return (
      <InstallSheet
        device={installRoute}
        // Leaving the sheet loads the device's page again, without the query.
        onOpen={() => window.location.replace(window.location.pathname)}
      />
    );
  }

  const initialRoute = parseDeviceRoute();
  const initialFiles = initialRoute ? null : parseFilesRoute();
  const [devices, setDevices] = useState<DeviceView[]>([]);
  const [cluster, setCluster] = useState<ClusterNode[]>([]);
  const conn = useConnection();
  const lite = conn.decision.active;
  const clusterEvery = policy(lite).every.cluster;
  useEffect(() => {
    let stop = false;
    const load = () =>
      fetch("/api/cluster")
        .then((r) => (r.ok ? r.json() : []))
        .then((list: ClusterNode[]) => {
          if (!stop) setCluster(list);
        })
        .catch(() => {});
    load();
    const timer = setInterval(load, clusterEvery);
    return () => {
      stop = true;
      clearInterval(timer);
    };
  }, [clusterEvery]);
  const [selectedId, setSelectedId] = useState<string | null>(initialRoute?.device ?? null);
  // The dashboard is the landing view unless the URL selects a device.
  const [dashboard, setDashboard] = useState(!initialRoute);
  // The global file explorer takes the dashboard's place (`dashboard` stays
  // true); `gf` is its device ("drive") and folder.
  const [globalFiles, setGlobalFiles] = useState(initialFiles !== null);
  const [gf, setGf] = useState<{ device: string | null; path: string }>(
    initialFiles ?? { device: null, path: DEFAULT_PATH },
  );
  // The folder shown by the per-device Files tab.
  const [devPath, setDevPath] = useState(initialRoute?.filesPath ?? DEFAULT_PATH);
  const showDashboard = () => {
    setGlobalFiles(false);
    setDashboard(true);
  };
  const showGlobalFiles = (device: string | null = null, path = DEFAULT_PATH) => {
    setGf({ device, path });
    setGlobalFiles(true);
    setDashboard(true);
  };
  const [tab, setTab] = useState<Tab>(initialRoute?.tab ?? "screen");
  // App list and the device it belongs to: never show one device's apps
  // (and request their icons) while another device is selected.
  const [appsState, setAppsState] = useState<{ device: string; apps: RemoteApp[] } | null>(
    null,
  );
  const [appsLoading, setAppsLoading] = useState(false);
  // Per-tile "open the app menu here" hooks, for right-click and long press.
  const tileMenus = useRef(
    new Map<string, { current: ((x: number, y: number, from: Element) => void) | null }>(),
  );
  const tileMenu = (pkg: string) => {
    let ref = tileMenus.current.get(pkg);
    if (!ref) {
      ref = { current: null };
      tileMenus.current.set(pkg, ref);
    }
    return ref;
  };
  // A long press ends with a click on the tile: swallow it.
  const menuOpenedAt = useRef(0);
  const [appFilter, setAppFilter] = useState("");
  const [streamSize, setStreamSize] = useState<{ width: number; height: number } | null>(null);
  const [infoApp, setInfoApp] = useState<{ package: string; label: string } | null>(null);
  const [showSystemApps, setShowSystemApps] = useState(
    () => localStorage.getItem("adbhub.showSystemApps") !== "0",
  );
  const [appToasts, setAppToastsState] = useState(appToastsOn);
  const [selectMode, setSelectMode] = useState(false);
  const [selectedApps, setSelectedApps] = useState<Set<string>>(new Set());
  const [adminRequest, setAdminRequest] = useState<AdminRequest | null>(null);
  // The job whose details the dialog shows (reopened from its toast).
  const [adminJob, setAdminJob] = useState<string | null>(null);
  const appJobs = useJobs();
  // Tiles leaving (uninstalled), greyed (disabled) or pulsing (data cleared).
  const [leaving, setLeaving] = useState<Record<string, { app: RemoteApp; index: number }>>({});
  const [disabledApps, setDisabledApps] = useState<Set<string>>(new Set());
  const [pulsing, setPulsing] = useState<Set<string>>(new Set());
  const [activeRemoteApp, setActiveRemoteApp] = useState<string | null>(
    initialRoute?.app ?? null,
  );
  const [showAdd, setShowAdd] = useState(false);
  // New (not known, not dismissed) devices the last scans found: the badge.
  const [scanNew, setScanNew] = useState(0);
  const [showNotify, setShowNotify] = useState(false);
  const [infoFor, setInfoFor] = useState<string | null>(null);
  const [showPalette, setShowPalette] = useState(false);
  // The screenshot dialog (the capture runs inside it).
  const [shotReq, setShotReq] = useState<{ id: string; label: string; mode: ShotMode } | null>(null);
  // Ctrl/Cmd-K anywhere, ahead of the stream and shell (capture phase).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "k") {
        e.preventDefault();
        e.stopPropagation();
        setShowPalette((v) => !v);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);
  const switchTransport = (id: string, transport: string) =>
    fetch(`/api/devices/${encodeURIComponent(id)}/transport`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ transport }),
    });
  const [menuOpen, setMenuOpen] = useState(false);
  const [cmdStatus, setCmdStatus] = useState<{ running: boolean; text: string } | null>(null);
  const viewerActionsRef = useRef<ViewerActions | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);

  // In fullscreen only the stream is shown: the overflow menu then moves
  // into it (top right), and so do the dialogs opened from it.
  const [fsEl, setFsEl] = useState<Element | null>(null);
  useEffect(() => {
    const on = () => setFsEl(document.fullscreenElement?.classList.contains("viewer-wrap") ? document.fullscreenElement : null);
    document.addEventListener("fullscreenchange", on);
    return () => document.removeEventListener("fullscreenchange", on);
  }, []);

  useEffect(() => {
    if (!menuOpen) return;
    const onDocClick = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        setMenuOpen(false);
      }
    };
    document.addEventListener("mousedown", onDocClick);
    return () => document.removeEventListener("mousedown", onDocClick);
  }, [menuOpen]);

  // A device's own app starts without the hub's sidebar (and leaves the
  // hub's remembered choice alone).
  const [sidebarOpen, setSidebarOpen] = useState(
    () => !PWA_DEVICE && localStorage.getItem("adbhub.sidebar") !== "closed",
  );

  const toggleSidebar = () => {
    setSidebarOpen((prev) => {
      const next = !prev;
      if (!PWA_DEVICE) localStorage.setItem("adbhub.sidebar", next ? "open" : "closed");
      return next;
    });
  };

  // The events socket doubles as the backend liveness signal: it reconnects
  // with backoff, and the logo dot shows whether it is up.
  const [backend, setBackend] = useState<BackendState>("connecting");
  useEffect(() => {
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    let ws: WebSocket | null = null;
    let retry: number | undefined;
    let delay = 1000;
    let stopped = false;
    const connect = () => {
      ws = new WebSocket(`${proto}//${window.location.host}/api/ws/events`);
      ws.onopen = () => {
        delay = 1000;
        setBackend("online");
      };
      ws.onmessage = (ev) => {
        const msg = JSON.parse(ev.data);
        if (msg.type === "devices") {
          const list = msg.devices as DeviceView[];
          setDevices(list);
          setSelectedId((prev) => prev ?? list.find((d) => d.online)?.id ?? list[0]?.id ?? null);
        } else if (msg.type === "apps") {
          // The hub saw apps come or go on a device: its list is current.
          const ev = msg as AppsEvent;
          bumpIcons(ev.device ?? "", [...(ev.added ?? []), ...(ev.updated ?? [])]);
          if (affects(ev, selectedIdRef.current)) void loadAppsRef.current(selectedIdRef.current!, false);
          if (appToastsOn()) {
            const label = devicesRef.current.find((d) => d.id === ev.device)?.label ?? ev.device ?? "";
            for (const text of toastsFor(ev, label)) toast(text, "info");
          }
        } else if (msg.type === "jobs") {
          initJobs(msg.jobs as AppJob[]);
        } else if (msg.type === "job") {
          upsertJob(msg.job as AppJob);
        } else if (msg.type === "declaroid_jobs") {
          initDeclaroidJobs(msg.jobs as DeclaroidJob[]);
        } else if (msg.type === "declaroid_job") {
          upsertDeclaroidJob(msg.job as DeclaroidJob);
        } else if (msg.type === "scan") {
          // A background scan found devices nobody has seen yet.
          setScanNew(msg.new as number);
          const found = (msg.found ?? []) as { host: string; title: string; ip: string }[];
          for (const f of found.slice(0, 3)) {
            toast(`New ADB device on ${f.host}: ${f.title} (${f.ip})`, "info");
          }
        }
      };
      ws.onclose = () => {
        if (stopped) return;
        setBackend("offline");
        retry = window.setTimeout(connect, delay);
        delay = Math.min(delay * 2, 15000);
      };
    };
    // Reconnect at once when the tab or network comes back.
    const kick = () => {
      if (ws && ws.readyState === WebSocket.CLOSED) {
        window.clearTimeout(retry);
        delay = 1000;
        connect();
      }
    };
    connect();
    window.addEventListener("online", kick);
    document.addEventListener("visibilitychange", kick);
    return () => {
      stopped = true;
      window.clearTimeout(retry);
      window.removeEventListener("online", kick);
      document.removeEventListener("visibilitychange", kick);
      ws?.close();
    };
  }, []);

  // A notification opens /?scan=1: open the add-device dialog (scan section first).
  useEffect(() => {
    if (new URLSearchParams(window.location.search).get("scan") === "1") setShowAdd(true);
  }, []);

  // The badge of the scan entry: how many new devices the scans found.
  useEffect(() => {
    void fetch("/api/scan")
      .then((r) => (r.ok ? (r.json() as Promise<ScanOverview>) : null))
      .then((o) => o && setScanNew(o.new))
      .catch(() => {});
  }, []);

  const selected = devices.find((d) => d.id === selectedId) ?? null;
  const isTv = selected?.form_factor === "tv";
  const prefs = useStreamPrefs(selected?.id ?? null, isTv);
  const {
    displayPreset, setDisplayPreset, screenVirtual, setScreenVirtual, orientation, setOrientation,
    stayAwake, toggleStayAwake, autoUnlock, toggleAutoUnlock, autoResizeFs, toggleAutoResizeFs,
    showTouches, toggleShowTouches, statsForNerds, toggleStatsForNerds, audioOn, setAudio, toggleAudio,
    vibrationProblem, vibrationOn, toggleVibration, audioInLite, volumeTick,
  } = prefs;
  const [showSettings, setShowSettings] = useState(false);
  const navStyle = useNavStyle();
  // Another window may play the device's audio: this one can take it over.
  const [audioRole, setAudioRole] = useState<AudioRole | null>(null);
  const takeAudio = () => viewerActionsRef.current?.takeAudio();
  const selectedIdRef = useRef(selectedId);
  const appsStateRef = useRef(appsState);
  appsStateRef.current = appsState;
  selectedIdRef.current = selectedId;
  const openShot = (mode: ShotMode = "auto") => {
    if (selected?.online) setShotReq({ id: selected.id, label: selected.label, mode });
  };
  // Alt+Shift+S takes a screenshot of the selected device, also while the
  // stream has focus (where every plain key is typed into the device).
  const openShotRef = useRef(openShot);
  openShotRef.current = openShot;
  // Stream-only entries (Lite mode, stream settings and their Alt+Shift+O)
  // belong to the live screen: the Screen tab and a remote app's page.
  const streamView = tab === "screen" || !!activeRemoteApp;
  const streamViewRef = useRef(streamView);
  streamViewRef.current = streamView;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.altKey && e.shiftKey && !e.ctrlKey && !e.metaKey && e.code === "KeyS") {
        e.preventDefault();
        e.stopPropagation();
        openShotRef.current();
      } else if (e.altKey && e.shiftKey && !e.ctrlKey && !e.metaKey && e.code === "KeyO" && streamViewRef.current) {
        // Only where the stream settings are on offer (the menu hides them elsewhere).
        e.preventDefault();
        e.stopPropagation();
        setShowSettings((v) => !v);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);
  const apps = appsState && appsState.device === selectedId ? appsState.apps : [];

  const loadAppsRef = useRef<(deviceId: string, refresh?: boolean) => Promise<RemoteApp[] | null>>(
    async () => null,
  );
  const devicesRef = useRef<DeviceView[]>([]);
  devicesRef.current = devices;

  /** Fetches the list. `quiet`: no busy state, the grid is only updated in place. */
  const loadApps = async (deviceId: string, refresh = false, quiet = false): Promise<RemoteApp[] | null> => {
    if (!quiet) setAppsLoading(true);
    try {
      const res = await fetch(
        `/api/devices/${encodeURIComponent(deviceId)}/apps?refresh=${refresh}`,
      );
      // A slower answer for a device that is no longer selected is dropped.
      if (res.ok && selectedIdRef.current === deviceId) {
        const list = (await res.json()) as RemoteApp[];
        setAppsState({ device: deviceId, apps: list });
        return list;
      }
      return null;
    } catch {
      return null;
    } finally {
      if (!quiet) setAppsLoading(false);
    }
  };

  loadAppsRef.current = loadApps;
  /**
   * The effect of a finished job on the Apps grid, at once: removed apps
   * leave with an animation, disabled ones grey out, cleared ones pulse. A
   * quiet refresh then reconciles; an app that is still there is put back.
   */
  const playJob = (job: AppJob) => {
    const okPkgs = job.items.filter((i) => i.ok).map((i) => i.package);
    if (okPkgs.length === 0 || job.device !== selectedIdRef.current) return;
    const device = job.device;
    const current = appsStateRef.current?.device === device ? appsStateRef.current.apps : [];
    const reconcile = async (removed: string[]) => {
      const list = await loadApps(device, true, true);
      const back = list?.filter((a) => removed.includes(a.package)) ?? [];
      if (back.length > 0) {
        toast(`Still installed: ${back.map((a) => a.label).join(", ")}`, "err");
      }
    };
    if (job.action === "uninstall" || job.action === "uninstall_user") {
      const gone = current
        .map((app, index) => ({ app, index }))
        .filter(({ app }) => okPkgs.includes(app.package));
      setLeaving((l) => ({ ...l, ...Object.fromEntries(gone.map((g) => [g.app.package, g])) }));
      setAppsState((st) =>
        st && st.device === device ? { ...st, apps: st.apps.filter((a) => !okPkgs.includes(a.package)) } : st,
      );
      setSelectedApps((sel) => new Set([...sel].filter((p) => !okPkgs.includes(p))));
      window.setTimeout(() => {
        setLeaving((l) => {
          const next = { ...l };
          for (const p of okPkgs) delete next[p];
          return next;
        });
        void reconcile(okPkgs);
      }, 220);
    } else if (job.action === "disable") {
      setDisabledApps((s) => new Set([...s, ...okPkgs]));
      window.setTimeout(() => void loadApps(device, true, true), 600);
    } else if (job.action === "enable") {
      setDisabledApps((s) => new Set([...s].filter((p) => !okPkgs.includes(p))));
      void loadApps(device, true, true);
    } else if (job.action === "clear_data" || job.action === "clear_cache") {
      setPulsing((s) => new Set([...s, ...okPkgs]));
      window.setTimeout(
        () => setPulsing((s) => new Set([...s].filter((p) => !okPkgs.includes(p)))),
        700,
      );
    }
  };

  // A job ended: show its effect, unless its dialog is open (it plays on close).
  useEffect(() => {
    if (!selected) return;
    for (const job of takeFinished(selected.id, adminJob)) playJob(job);
  }, [appJobs, adminJob, selected?.id]);

  // Keep the URL in step with device, tab and opened app, so a reload lands
  // on the same view. Opening an app pushes a history entry (Back closes it).
  useEffect(() => {
    if (dashboard) {
      const target = appUrl(globalFiles ? filesRoutePath(gf.device, gf.path) : "/dashboard");
      if (window.location.pathname !== target) {
        // The bare start URL is replaced; later visits push, so Back works.
        if (hubPath() === "/") window.history.replaceState(null, "", target);
        else window.history.pushState(null, "", target);
      }
    } else if (selectedId) {
      const targetPath = appUrl(
        activeRemoteApp ? routePath(selectedId, "apps", activeRemoteApp) : routePath(selectedId, tab, null, devPath),
      );
      if (window.location.pathname !== targetPath) {
        const opening = (activeRemoteApp && !parseDeviceRoute()?.app) || !parseDeviceRoute();
        if (opening) window.history.pushState(null, "", targetPath);
        else window.history.replaceState(null, "", targetPath);
      }
    }
  }, [dashboard, globalFiles, gf, devPath, selectedId, tab, activeRemoteApp]);

  useEffect(() => {
    const onPop = () => {
      const route = parseDeviceRoute();
      if (!route) {
        const files = parseFilesRoute();
        if (files) {
          setGf(files);
          setGlobalFiles(true);
          setDashboard(true);
        } else if (isDashboardPath()) showDashboard();
        return;
      }
      setDashboard(false);
      setDevPath(route.filesPath);
      setSelectedId(route.device);
      setTab(route.tab);
      setActiveRemoteApp(route.app);
    };
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);

  useEffect(() => {
    if (tab === "apps" && selected?.online) {
      loadApps(selected.id, false);
    }
  }, [tab, selected?.id, selected?.online]);

  // An APK dropped on a device was installed: its app list changed.
  useEffect(() => {
    const on = (e: Event) => {
      const id = (e as CustomEvent<string>).detail;
      if (id === selectedIdRef.current && tab === "apps") void loadApps(id, true);
    };
    window.addEventListener(APPS_CHANGED, on);
    return () => window.removeEventListener(APPS_CHANGED, on);
  }, [tab]);

  const runDeviceCommand = async (deviceId: string, cmd: DeviceCommandView) => {
    setCmdStatus({ running: true, text: `Running "${cmd.label}"...` });
    try {
      const res = await fetch(
        `/api/devices/${encodeURIComponent(deviceId)}/commands/${encodeURIComponent(cmd.id)}`,
        { method: "POST" },
      );
      const data = await res.json();
      if (data.ok) {
        setCmdStatus({
          running: false,
          text: data.stdout || `"${cmd.label}" succeeded`,
        });
      } else {
        setCmdStatus({
          running: false,
          text: data.stderr || data.error || `"${cmd.label}" failed`,
        });
      }
    } catch (err) {
      setCmdStatus({ running: false, text: String(err) });
    }
  };

  const selectDevice = (id: string) => {
    setDashboard(false);
    if (id !== selectedId) setDevPath(DEFAULT_PATH);
    setSelectedId(id);
    setActiveRemoteApp(null);
    setCmdStatus(null);
    const dev = devices.find((d) => d.id === id);
    if (dev && !dev.online) {
      const autoCmd = dev.commands?.find((c) => c.auto_on_offline_select);
      if (autoCmd) {
        void runDeviceCommand(dev.id, autoCmd);
      }
    }
  };

  // Leaving the dashboard also leaves the global file explorer.
  useEffect(() => {
    if (!dashboard) setGlobalFiles(false);
  }, [dashboard]);

  const installable = useInstallable();

  // The hub never starts a stream by itself (that wakes the phone and keeps it
  // awake): only an explicit action does, once per device and page life, so a
  // reload (the update reload too) is back to the still picture.
  const [started, setStarted] = useState<ReadonlySet<string>>(new Set());
  const startStream = (id: string) => setStarted((s) => (s.has(id) ? s : new Set(s).add(id)));
  // "Start the stream automatically": this browser's choice per device, else the
  // hub's `auto_stream`. Never on a hidden page (it waits until the tab is shown).
  const [autoByDevice, setAutoByDevice] = useState<Record<string, boolean>>({});
  const autoStreamOf = (d: { id: string; auto_stream?: boolean }) =>
    autoByDevice[d.id] ?? loadAutoStream(d.id) ?? d.auto_stream ?? false;
  const setAutoStream = (id: string, on: boolean) => {
    saveAutoStream(id, on);
    setAutoByDevice((m) => ({ ...m, [id]: on }));
  };
  const [pageHidden, setPageHidden] = useState(() => document.hidden);
  useEffect(() => {
    const onVis = () => setPageHidden(document.hidden);
    document.addEventListener("visibilitychange", onVis);
    return () => document.removeEventListener("visibilitychange", onVis);
  }, []);
  const autoStartNow = !!selected && !pageHidden && autoStreamOf(selected);
  useEffect(() => {
    if (selected && autoStartNow && selected.online && !dashboard) startStream(selected.id);
  }, [selected?.id, autoStartNow, selected?.online, dashboard]);
  const openRemoteApp = (pkg: string) => {
    if (selectedId) startStream(selectedId);
    setActiveRemoteApp(pkg);
  };

  const openFromDashboard = (id: string, t: Tab) => {
    selectDevice(id);
    setTab(t);
    if (t === "screen") startStream(id);
  };

  // The device actions menu (right-click, long press, ⋯) and the question
  // that may come first (a device that asks before it wakes or unlocks).
  const [deviceMenu, setDeviceMenu] = useState<MenuState<{ id: string; screenOn?: boolean }> | null>(null);
  const [confirmReq, setConfirmReq] = useState<{
    title: string;
    text: string;
    confirmLabel: string;
    run: () => void;
  } | null>(null);

  const openDeviceMenu = (id: string, x: number, y: number, from: HTMLElement | null, screenOn?: boolean) => {
    setDeviceMenu({ x, y, from, target: { id, screenOn } });
    if (!devices.find((d) => d.id === id)?.online) return;
    // The screen state names the row (Screen on or off); it arrives a moment later.
    void fetch(`/api/devices/${encodeURIComponent(id)}/glance`)
      .then((r) => (r.ok ? r.json() : null))
      .then((g: { screen_on?: boolean } | null) => {
        if (typeof g?.screen_on !== "boolean") return;
        const on = g.screen_on;
        setDeviceMenu((m) => (m && m.target.id === id ? { ...m, target: { id, screenOn: on } } : m));
      })
      .catch(() => {});
  };

  const actionsFor = (d: DeviceView, screenOn?: boolean) =>
    deviceActions(d, screenOn, {
      press: (key, label) => {
        // Waking a device that asks first (a TV by default) needs a yes.
        if ((key === "wake" || key === "power") && d.confirm?.connect) {
          setConfirmReq({
            title: `Turn on ${d.label}?`,
            text: `${d.label} asks before anything wakes it.`,
            confirmLabel: label,
            run: () => void sendDeviceKey(d, key, label, true),
          });
        } else {
          void sendDeviceKey(d, key, label, false);
        }
      },
      unlock: () => {
        if (d.confirm?.unlock || d.confirm?.connect) {
          setConfirmReq({
            title: `Unlock ${d.label}?`,
            text: `${d.label} asks before it is unlocked.`,
            confirmLabel: "Unlock",
            run: () => void sendUnlock(d),
          });
        } else {
          void sendUnlock(d);
        }
      },
      open: (tab) => openFromDashboard(d.id, tab),
      screenshot: () => setShotReq({ id: d.id, label: d.label, mode: "auto" }),
      copyId: () => copyText(d.id, "the device id"),
      info: () => setInfoFor(d.id),
      installApp: () => void installPwa(devicePwaHref(d.id)),
      reconnect: () => void reconnectDevice(d.id, d.label),
      disconnect: () => void disconnectDevice(d.id, d.label),
    });

  const summary = liteSummary(conn);
  const streamSettings = (): Setting[] =>
    buildStreamSettings({
      dev: selected,
      tab,
      activeRemoteApp,
      prefs,
      conn,
      viewerActionsRef,
      streamSize,
      icon: (name) => <MenuIcon name={name} />,
      layout: { style: navStyle, set: saveNavStyle },
      autoStream: selected
        ? { value: autoStreamOf(selected), set: (on) => setAutoStream(selected.id, on) }
        : undefined,
    });
  void volumeTick;

  const paletteEntries = (): PaletteEntry[] => {
    const out: PaletteEntry[] = [];
    const icon = (name: keyof typeof MENU_ICONS) => <MenuIcon name={name} />;
    out.push({
      id: "go:dashboard",
      section: "Go to",
      label: "Dashboard",
      keywords: "overview home devices grid",
      hint: dashboard ? "current" : undefined,
      icon: icon("dashboard"),
      run: showDashboard,
    });
    // Stream-only entries (settings, Lite mode, stream actions) are offered on
    // the Screen tab and remote-app pages only, like the overflow menu.
    if (streamView) {
    out.push({
      id: "settings:stream",
      section: "Settings",
      label: "Stream settings…",
      keywords: "picture sound audio orientation keep awake lite preferences options dialog",
      hint: "Alt+Shift+O",
      icon: icon("settings"),
      run: () => setShowSettings(true),
    });
    for (const m of LITE_MODES) {
      out.push({
        id: `lite:${m.id}`,
        section: "Settings",
        label: `Lite mode: ${m.label}`,
        keywords: "slow mobile cellular data saver animations bandwidth",
        hint: conn.mode === m.id ? "current" : undefined,
        icon: icon("leaf"),
        run: () => setLiteMode(m.id),
      });
    }
    out.push({
      id: "lite:details",
      section: "Settings",
      label: "Lite mode: why, and the signals",
      keywords: "connection network rtt cellular",
      hint: conn.decision.active ? conn.decision.reason ?? undefined : "off",
      icon: icon("leaf"),
      run: () => openLiteSettings(),
    });
    }
    out.push({
      id: "go:files",
      section: "Go to",
      label: "Files (all devices)",
      keywords: "file explorer browse drives storage upload download",
      hint: dashboard && globalFiles ? "current" : undefined,
      icon: <FxIcon name="folder" />,
      run: () => showGlobalFiles(),
    });
    const dev = selected;
    if (dev) {
      for (const t of TABS) {
        out.push({
          id: `tab:${t.id}`,
          section: "Go to",
          label: t.label,
          keywords: "tab view",
          hint: tab === t.id ? "current" : undefined,
          icon: t.icon,
          run: () => {
            setDashboard(false);
            setTab(t.id);
            if (t.id === "screen" || t.id === "shell" || t.id === "logcat") setActiveRemoteApp(null);
          },
        });
      }
    }
    if (dev?.online) {
      const a = (id: string, label: string, ic: keyof typeof MENU_ICONS, run: () => void, hint?: string, keywords?: string) =>
        out.push({ id: `act:${id}`, section: `Actions · ${dev.label}`, label, icon: icon(ic), run, hint, keywords });
      if (streamView) {
      a("rotate", "Rotate screen", "rotate", () => viewerActionsRef.current?.rotate(), undefined, "orientation landscape portrait");
      for (const o of ORIENTATIONS) {
        a(`orient:${o.id}`, o.id === "auto" ? "Orientation: follow the device" : `Orientation: fixed at ${o.label}`, "rotate", () => setOrientation(o.id), orientation === o.id ? "current" : undefined, "portrait landscape upside down rotate");
      }
      a("awake", "Keep screen awake", "sun", toggleStayAwake, stayAwake ? "On" : "Off", "stay on");
      a("touches", "Show touches", "touch", toggleShowTouches, showTouches ? "On" : "Off", "taps pointer indicator");
      a("audio", "Device audio", "volume", toggleAudio, audioOn ? "On" : "Off", "sound speaker mute opus");
      if (!vibrationProblem) {
        a("vibration", "Device vibration", "vibrate", toggleVibration, vibrationOn ? "On" : "Off", "buzz haptic rumble");
      }
      if (audioRole === "other") {
        a("take-audio", "Take over audio", "volume", takeAudio, "another window", "sound speaker play here move");
      }
      a("nerds", "Stats for nerds", "stats", toggleStatsForNerds, statsForNerds ? "On" : "Off", "fps bitrate codec decoder encoder latency overlay debug");
      if (dev.can_unlock) {
        a("unlock", "Unlock device", "unlock", () => void viewerActionsRef.current?.unlock(), undefined, "pin password");
        a("autounlock", "Auto-unlock", "key", toggleAutoUnlock, autoUnlock ? "On" : "Off");
      }
      a("screen-mode", "Display mode: physical / virtual", "monitor", () => {
        startStream(dev.id);
        setTab("screen");
        setActiveRemoteApp(null);
        setScreenVirtual((v) => !v);
      }, screenVirtual ? "Virtual" : "Physical");
      }
      a("refresh-apps", "Refresh app list", "refresh", () => {
        setTab("apps");
        void loadApps(dev.id, true);
      });
      if (dev.configured) a("notify", "Notification forwarding…", "bell", () => setShowNotify(true), undefined, "push");
      for (const t of dev.transports ?? []) {
        if (t !== dev.transport)
          a(`transport:${t}`, `Switch ADB transport to ${t.toUpperCase()}`, "refresh", () => void switchTransport(dev.id, t), undefined, "usb tcp wifi");
      }
    }
    if (dev) {
      for (const cmd of dev.commands ?? []) {
        out.push({ id: `cmd:${cmd.id}`, section: `Actions · ${dev.label}`, label: cmd.label, icon: icon("play"), run: () => void runDeviceCommand(dev.id, cmd) });
      }
      // The same actions as the device's context menu.
      for (const e of actionsFor(dev)) {
        if (e.disabled) continue;
        out.push({
          id: `devact:${e.id}`,
          section: `Actions · ${dev.label}`,
          label: e.label,
          icon: e.icon,
          hint: e.shortcut,
          keywords: e.keywords,
          run: e.run,
        });
      }
    }
    for (const d of devices) {
      out.push({
        id: `dev:${d.id}`,
        section: "Devices",
        label: d.label,
        keywords: `${d.id} ${d.model ?? ""}`,
        hint: d.id === selectedId ? "current" : d.online ? "online" : "offline",
        icon: icon(d.form_factor === "tv" ? "tv" : d.form_factor === "tablet" ? "tablet" : "phone"),
        run: () => selectDevice(d.id),
      });
    }
    out.push(
      { id: "general:add-device", section: "General", label: scanNew ? `Add device… (${scanNew} new)` : "Add device…", icon: icon("plus"), keywords: "scan pair connect discover find adb wifi wireless mdns qr code network", run: () => setShowAdd(true) },
      { id: "general:sidebar", section: "General", label: sidebarOpen ? "Hide sidebar" : "Show sidebar", icon: icon("sidebar"), run: toggleSidebar },
    );
    if (installable) {
      out.push({ id: "general:install", section: "General", label: "Install adbhub as an app", icon: icon("install"), keywords: "pwa home screen desktop", run: () => void promptInstall() });
    }
    if (dev?.online) {
      for (const p of streamView ? (["phone", "tablet", "window", "device"] as const) : []) {
        out.push({
          id: `preset:${p}`,
          section: "Display size for apps",
          label: { phone: "Phone", tablet: "Tablet", window: "Window", device: "Device screen" }[p],
          hint: displayPreset === p ? "current" : undefined,
          keywords: "resolution preset size",
          icon: <PresetIcon preset={p} />,
          run: () => {
            setDisplayPreset(p);
            localStorage.setItem("adbhub.displayPreset", p);
          },
        });
      }
      for (const app of apps) {
        out.push({
          id: `app:${app.package}`,
          section: `Apps · ${dev.label}`,
          label: app.label,
          keywords: app.package,
          hint: app.package,
          icon: (
            <img
              class="palette-app-icon"
              src={appIconUrl(dev.id, app.package)}
              alt=""
              loading="lazy"
            />
          ),
          run: () => {
            setTab("apps");
            openRemoteApp(app.package);
          },
        });
      }
    }
    return out;
  };

  // The palette lists the selected device's apps: load them on open.
  useEffect(() => {
    if (showPalette && selected?.online && appsState?.device !== selected.id && !appsLoading) {
      void loadApps(selected.id);
    }
  }, [showPalette, selected?.id, selected?.online]);

  const systemAppCount = apps.filter((a) => a.system).length;
  const filteredApps = apps.filter(
    (a) =>
      (showSystemApps || !a.system) &&
      (a.label.toLowerCase().includes(appFilter.toLowerCase()) ||
        a.package.toLowerCase().includes(appFilter.toLowerCase())),
  );

  // Tiles that left the list a moment ago stay for their exit animation.
  const displayApps = [...filteredApps];
  for (const { app, index } of Object.values(leaving).sort((a, b) => a.index - b.index)) {
    if (!displayApps.some((a) => a.package === app.package)) {
      displayApps.splice(Math.min(index, displayApps.length), 0, app);
    }
  }
  // Actions still running on the selected device, per app.
  const busyBy = new Map<string, Set<string>>();
  for (const j of appJobs) {
    if (j.done || j.device !== selected?.id) continue;
    for (const i of j.items) {
      if (i.state === "done") continue;
      if (!busyBy.has(i.package)) busyBy.set(i.package, new Set());
      busyBy.get(i.package)!.add(j.action);
    }
  }
  const tileClass = (pkg: string) =>
    [
      "app-tile",
      selectMode && "selectable",
      selectMode && selectedApps.has(pkg) && "selected",
      pkg in leaving && "leaving",
      busyBy.has(pkg) && "busy",
      disabledApps.has(pkg) && "fx-disabled",
      pulsing.has(pkg) && "pulse",
    ]
      .filter(Boolean)
      .join(" ");

  // Phone navigation: the bottom tab bar and the top bar's device switcher.
  const tabOpt = (id: Tab) => TABS.find((t) => t.id === id)!;
  const goTab = (t: Tab) => {
    if (dashboard && selectedId) selectDevice(selectedId);
    setTab(t);
    if (t === "screen" || t === "shell" || t === "logcat") setActiveRemoteApp(null);
  };
  const tabItem = (id: Tab): NavItem => ({
    id,
    label: tabOpt(id).label,
    icon: tabOpt(id).icon,
    active: !dashboard && tab === id,
    disabled: !selectedId,
    onSelect: () => goTab(id),
  });
  const mobileTabs: NavItem[] = [
    // A device's own installed app keeps to that device (the switcher still
    // leads back to the hub).
    ...(PWA_DEVICE ? [] : [{
      id: "devices",
      label: "Devices",
      icon: <MenuIcon name="dashboard" />,
      active: dashboard && !globalFiles,
      badge: scanNew,
      onSelect: showDashboard,
    }]),
    tabItem("screen"),
    tabItem("apps"),
    {
      ...tabItem("files"),
      // Without a device, Files is the file browser of all devices.
      active: dashboard ? globalFiles : tab === "files",
      disabled: false,
      onSelect: () => (selectedId ? goTab("files") : showGlobalFiles()),
    },
  ];
  const mobileMore = (["shell", "logcat", "notifications", "declaroid", "settings"] as Tab[]).map(tabItem);
  const switcherPlaces: NavItem[] = [
    { id: "dashboard", label: "Dashboard", icon: <MenuIcon name="dashboard" />, onSelect: showDashboard },
    { id: "files", label: "Files on all devices", icon: <FxIcon name="folder" size={16} />, onSelect: () => showGlobalFiles() },
    { id: "add", label: "Add device", icon: <MenuIcon name="plus" />, badge: scanNew, onSelect: () => setShowAdd(true) },
  ];
  const switcherDevices: NavItem[] = devices.map((d) => ({
    id: d.id,
    label: d.label === d.id ? d.id : `${d.label} (${d.id})`,
    icon: <span class={d.online ? "status-dot online" : "status-dot"} />,
    active: !dashboard && d.id === selectedId,
    onSelect: () => selectDevice(d.id),
  }));

  return (
    <div class={sidebarOpen ? "shell" : "shell sidebar-collapsed"}>
      <aside class="sidebar">
        <div class="brand">
          <BrandLogo state={backend} />
          <span class="brand-name">adbhub</span>
          {installable && (
            <button
              class="btn icon-only brand-install"
              title="Install adbhub as an app"
              aria-label="Install adbhub as an app"
              onClick={() => void promptInstall()}
            >
              <MenuIcon name="install" />
            </button>
          )}
          <button
            class="btn icon-only brand-add"
            title={scanNew ? `Add device (${scanNew} new found)` : "Add device: scan, connect or pair"}
            aria-label="Add device"
            onClick={() => setShowAdd(true)}
          >
            +
            {scanNew > 0 && <span class="scan-badge">{scanNew}</span>}
          </button>
        </div>
        <div class="device-list">
          <button
            class={dashboard && !globalFiles ? "device-item active" : "device-item"}
            onClick={showDashboard}
          >
            <div class="device-avatar">
              <MenuIcon name="dashboard" />
            </div>
            <div class="device-info">
              <span class="device-label">Dashboard</span>
              <div class="device-meta">
                <span>
                  {devices.filter((d) => d.online).length}/{devices.length} online
                </span>
              </div>
            </div>
          </button>
          <button
            class={dashboard && globalFiles ? "device-item active" : "device-item"}
            onClick={() => showGlobalFiles()}
          >
            <div class="device-avatar">
              <FxIcon name="folder" />
            </div>
            <div class="device-info">
              <span class="device-label">Files</span>
              <div class="device-meta">
                <span>Browse all devices</span>
              </div>
            </div>
          </button>
          {devices.length === 0 && (
            <div class="device-meta">No devices on adb-server.</div>
          )}
          {devices.map((d) => (
            <SidebarRow
              key={d.id}
              d={d}
              active={!dashboard && d.id === selectedId}
              onSelect={() => selectDevice(d.id)}
              onInfo={() => setInfoFor(d.id)}
              onMenu={(x, y, from) => openDeviceMenu(d.id, x, y, from)}
            />
          ))}
        </div>
        {cluster.length > 0 && (
          <div class="cluster-list">
            {cluster.map((n) => (
              <div key={n.name} class={n.up ? "cluster-node up" : "cluster-node"} title={n.up ? `${n.remote ?? ""} via ${n.route ?? "?"}` : (n.last_error ?? "not connected")}>
                <MenuIcon name="plug" />
                <span class="cluster-name">{n.name}</span>
                <span class="cluster-state">{n.up ? `via ${n.route ?? "?"}` : "disconnected"}</span>
              </div>
            ))}
          </div>
        )}
      </aside>

      <main class="main">
        {dashboard && globalFiles ? (
          <FilesPage
            devices={devices}
            deviceId={gf.device}
            path={gf.path}
            sidebarOpen={sidebarOpen}
            onToggleSidebar={toggleSidebar}
            onSearch={() => setShowPalette(true)}
            onNavigate={(device, path) => setGf({ device, path })}
          />
        ) : dashboard ? (
          <Dashboard
            devices={devices}
            backend={backend}
            sidebarOpen={sidebarOpen}
            onToggleSidebar={toggleSidebar}
            onOpen={openFromDashboard}
            onInfo={setInfoFor}
            onReconnect={(id, label) => void reconnectDevice(id, label)}
            onMenu={openDeviceMenu}
            onAdd={() => setShowAdd(true)}
            scanNew={scanNew}
            onSearch={() => setShowPalette(true)}
            renderTransport={(k) => <TransportIcon kind={k} />}
          />
        ) : selected ? (
          <>
            <header class="topbar">
              <div class="topbar-left">
                <button
                  class="btn icon-only sidebar-toggle"
                  title={sidebarOpen ? "Hide sidebar" : "Show sidebar"}
                  onClick={toggleSidebar}
                >
                  <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                    <rect x="3" y="3" width="18" height="18" rx="2" />
                    <line x1="9" y1="3" x2="9" y2="21" />
                  </svg>
                </button>
                <DeviceSwitcher
                  current={{
                    label: selected.label,
                    online: selected.online,
                    sub: activeRemoteApp ? undefined : TABS.find((t) => t.id === tab)?.label,
                  }}
                  devices={switcherDevices}
                  places={switcherPlaces}
                />
                <Picker
                  class="tab-picker"
                  value={tab}
                  options={TABS}
                  onSelect={(t) => {
                    setTab(t);
                    if (t === "screen" || t === "shell" || t === "logcat") setActiveRemoteApp(null);
                  }}
                />
              </div>
              <div class="topbar-right">
                {/* Lite mode is about the stream: only shown with one. */}
                {(tab === "screen" || activeRemoteApp) && <LiteBadge />}
                <button
                  class="btn icon-only"
                  title="Search actions, apps and devices (Ctrl+K)"
                  onClick={() => setShowPalette(true)}
                >
                  <MenuIcon name="search" />
                </button>
                <MaybePortal target={fsEl}>
                <div class={fsEl ? "menu-wrap fs-menu" : "menu-wrap"} ref={menuRef}>
                  <button
                    class="btn icon-only"
                    title="Device actions"
                    aria-expanded={menuOpen}
                    onClick={() => setMenuOpen((o) => !o)}
                  >
                    <svg width="16" height="16" viewBox="0 0 24 24" fill="currentColor">
                      <circle cx="12" cy="5" r="1.8" />
                      <circle cx="12" cy="12" r="1.8" />
                      <circle cx="12" cy="19" r="1.8" />
                    </svg>
                  </button>
                  {menuOpen && (
                    <div class="menu-dropdown">
                      {/* On phones the transport switch lives here, not in the toolbar. */}
                      {selected.server && !(selected.online && selected.transports && selected.transports.length > 1) && (
                        <div class="menu-row" title={`Connected to the ${selected.server} cluster node`}>
                          <span class="menu-item-icon menu-row-title">
                            <MenuIcon name="plug" />
                            ADB <span class="via-badge">via {selected.server}</span>
                          </span>
                        </div>
                      )}
                      {selected.online && selected.transports && selected.transports.length > 1 && (
                        <div class="menu-transport">
                          <div class="menu-row">
                            <span class="menu-item-icon menu-row-title">
                              <MenuIcon name="plug" />
                              ADB transport
                              {selected.server && (
                                <span class="via-badge" title={`Connected to the ${selected.server} cluster node`}>via {selected.server}</span>
                              )}
                            </span>
                            <div class="segmented menu-seg">
                              {selected.transports.map((t) => (
                                <button
                                  key={t}
                                  class={selected.transport === t ? "seg-btn active" : "seg-btn"}
                                  onClick={() => {
                                    if (selected.transport !== t) void switchTransport(selected.id, t);
                                  }}
                                >
                                  <TransportIcon kind={t} />
                                  <span>{t.toUpperCase()}</span>
                                </button>
                              ))}
                            </div>
                          </div>
                          <div class="menu-sep" />
                        </div>
                      )}
                      {selected.online && (tab === "screen" || activeRemoteApp) && (
                        <>
                          {audioRole === "other" && (
                            <button
                              class="menu-item"
                              title="Audio is playing in another window: play it here instead"
                              onClick={takeAudio}
                            >
                              <span class="menu-item-icon"><MenuIcon name="volume" />Take over audio</span>
                            </button>
                          )}
                          {selected.can_unlock && (
                            <div class="menu-split">
                              <button
                                class="menu-item"
                                onClick={() => {
                                  void viewerActionsRef.current?.unlock();
                                  setMenuOpen(false);
                                }}
                              >
                                <span class="menu-item-icon"><MenuIcon name="unlock" />Unlock device</span>
                              </button>
                              <button
                                class="menu-switch"
                                role="switch"
                                aria-checked={autoUnlock}
                                title="Unlock automatically when the screen is locked"
                                onClick={toggleAutoUnlock}
                              >
                                Auto
                                <Switch on={autoUnlock} />
                              </button>
                            </div>
                          )}
                          <div class="menu-sep" />
                        </>
                      )}
                      {streamView && (
                        <>
                          <button
                            class="menu-item"
                            title={`Lite mode: ${summary}. Click to switch Auto, On, Off (details in Settings)`}
                            onClick={() => cycleLite(conn)}
                          >
                            <span class="menu-item-icon"><MenuIcon name="leaf" />Lite mode</span>
                            <span class="menu-kbd">{summary}</span>
                          </button>
                          <button
                            class="menu-item"
                            title="Picture, sound, device and connection settings (Alt+Shift+O)"
                            onClick={() => {
                              setShowSettings(true);
                              setMenuOpen(false);
                            }}
                          >
                            <span class="menu-item-icon"><MenuIcon name="settings" />Stream settings…</span>
                            <span class="menu-kbd">Alt+Shift+O</span>
                          </button>
                        </>
                      )}
                      {selected.configured && (
                        <button
                          class="menu-item"
                          onClick={() => {
                            setShowNotify(true);
                            setMenuOpen(false);
                          }}
                        >
                          <span class="menu-item-icon">
                            <MenuIcon name="bell" />
                            Notifications
                          </span>
                        </button>
                      )}
                      {selected.commands?.map((cmd) =>
                        cmd.connect && selected.online ? (
                          // Connected: the connect command makes way for Disconnect
                          // (nothing to offer over USB).
                          canDisconnect(selected) && (
                            <button
                              key={cmd.id}
                              class="menu-item"
                              onClick={() => {
                                void disconnectDevice(selected.id, selected.label);
                                setMenuOpen(false);
                              }}
                            >
                              <span class="menu-item-icon"><MenuIcon name="unplug" />{disconnectLabel(cmd.label)}</span>
                            </button>
                          )
                        ) : (
                          <button
                            key={cmd.id}
                            class="menu-item"
                            disabled={cmdStatus?.running}
                            onClick={() => {
                              void runDeviceCommand(selected.id, cmd);
                              setMenuOpen(false);
                            }}
                          >
                            <span class="menu-item-icon"><MenuIcon name="play" />{cmd.label}</span>
                          </button>
                        ),
                      )}
                      {selected.online && (
                        <button
                          class="menu-item"
                          title="Alt+Shift+S"
                          onClick={() => {
                            openShot("auto");
                            setMenuOpen(false);
                          }}
                        >
                          <span class="menu-item-icon"><MenuIcon name="camera" />Screenshot</span>
                        </button>
                      )}
                      {selected.online && (
                        <button
                          class="menu-item"
                          onClick={() => {
                            setInfoFor(selected.id);
                            setMenuOpen(false);
                          }}
                        >
                          <span class="menu-item-icon"><MenuIcon name="info" />Device info</span>
                        </button>
                      )}
                      {!isStandalone() && (
                        <button
                          class="menu-item"
                          onClick={() => {
                            void installPwa(devicePwaHref(selected.id));
                            setMenuOpen(false);
                          }}
                        >
                          <span class="menu-item-icon"><MenuIcon name="install" />Install as app</span>
                        </button>
                      )}
                      {selected.connect_targets.length > 0 && (
                        <button
                          class="menu-item"
                          onClick={() => {
                            void reconnectDevice(selected.id, selected.label);
                            setMenuOpen(false);
                          }}
                        >
                          <span class="menu-item-icon"><MenuIcon name="refresh" />Reconnect</span>
                        </button>
                      )}
                      {canDisconnect(selected) && !selected.commands?.some((c) => c.connect) && (
                        <button
                          class="menu-item"
                          onClick={() => {
                            void disconnectDevice(selected.id, selected.label);
                            setMenuOpen(false);
                          }}
                        >
                          <span class="menu-item-icon"><MenuIcon name="unplug" />Disconnect</span>
                        </button>
                      )}
                    </div>
                  )}
                </div>
                </MaybePortal>
              </div>
            </header>

            <section class="stage" {...(tab === "screen" || tab === "apps" ? dropTarget(selected) : {})}>
              {!selected.online ? (
                <div class="empty-state">
                  <strong>{selected.label} is offline</strong>
                  <span>
                    {cmdStatus
                      ? cmdStatus.text
                      : "Connect the device over USB or run a connect action from the ⋯ menu."}
                  </span>
                </div>
              ) : (tab === "screen" || activeRemoteApp) && !started.has(selected.id) && !autoStartNow ? (
                <StreamStart
                  key={selected.id}
                  deviceId={selected.id}
                  label={selected.label}
                  autoStream={autoStreamOf(selected)}
                  onAutoStream={(on) => setAutoStream(selected.id, on)}
                  onStart={() => startStream(selected.id)}
                />
              ) : activeRemoteApp ? (
                <ScrcpyViewer
                  key={`${selected.id}:${selected.transport}:${activeRemoteApp}:${displayPreset}`}
                  deviceId={selected.id}
                  startApp={activeRemoteApp}
                  appLabel={apps.find((a) => a.package === activeRemoteApp)?.label}
                  displayPreset={displayPreset}
                  stayAwake={stayAwake}
                  orientation={orientation}
                  autoUnlock={autoUnlock}
                  autoResizeFs={autoResizeFs}
                  showTouches={showTouches}
                  audio={audioOn}
                  audioInLite={audioInLite}
                  vibration={vibrationOn}
                  onAudioRole={setAudioRole}
                  statsForNerds={statsForNerds}
                  transport={selected.transport}
                  tv={selected.form_factor === "tv"}
                  actionsRef={viewerActionsRef}
                  onScreenshot={() => openShot("auto")}
                  onSize={setStreamSize}
                  onOpenSettings={() => setShowSettings(true)}
                  onExitRemoteApp={() => setActiveRemoteApp(null)}
                />
              ) : tab === "screen" ? (
                <ScrcpyViewer
                  key={`${selected.id}:${selected.transport}:${screenVirtual ? "virtual" : "physical"}`}
                  deviceId={selected.id}
                  // "Device screen" means mirroring: a virtual screen then fits the window.
                  displayPreset={
                    screenVirtual ? (displayPreset === "device" ? "window" : displayPreset) : "device"
                  }
                  stayAwake={stayAwake}
                  orientation={orientation}
                  autoUnlock={autoUnlock}
                  autoResizeFs={autoResizeFs}
                  showTouches={showTouches}
                  audio={audioOn}
                  audioInLite={audioInLite}
                  vibration={vibrationOn}
                  onAudioRole={setAudioRole}
                  statsForNerds={statsForNerds}
                  transport={selected.transport}
                  tv={selected.form_factor === "tv"}
                  actionsRef={viewerActionsRef}
                  onScreenshot={() => openShot("auto")}
                  onSize={setStreamSize}
                  onOpenSettings={() => setShowSettings(true)}
                />
              ) : tab === "shell" ? (
                <ShellPane
                  key={`${selected.id}:${selected.transport}`}
                  deviceId={selected.id}
                />
              ) : tab === "logcat" ? (
                <Logcat
                  key={selected.id}
                  deviceId={selected.id}
                  deviceLabel={selected.label}
                  online={selected.online}
                />
              ) : tab === "files" ? (
                <FileExplorer
                  devices={devices}
                  deviceId={selected.id}
                  path={devPath}
                  global={false}
                  onNavigate={(_device, path) => setDevPath(path)}
                />
              ) : tab === "notifications" ? (
                <Notifications
                  key={selected.id}
                  deviceId={selected.id}
                  deviceLabel={selected.label}
                  online={selected.online}
                />
              ) : tab === "settings" ? (
                <SettingsPanel key={selected.id} deviceId={selected.id} transports={selected.transports ?? (selected.transport ? [selected.transport] : [])} />
              ) : tab === "apps" ? (
                <div class="stage-scroll">
                  <div class="apps-toolbar">
                    <input
                      class="search-input"
                      type="search"
                      placeholder="Filter apps..."
                      value={appFilter}
                      onInput={(e) => setAppFilter((e.target as HTMLInputElement).value)}
                    />
                    <Picker
                      value={displayPreset}
                      title="Display size for opened apps"
                      options={(
                        [
                          ["phone", "Phone"],
                          ["tablet", "Tablet"],
                          ["window", "Window"],
                          ["device", "Device screen"],
                        ] as const
                      ).map(([id, label]) => ({ id, label, icon: <PresetIcon preset={id} /> }))}
                      onSelect={(val) => {
                        setDisplayPreset(val);
                        localStorage.setItem("adbhub.displayPreset", val);
                      }}
                    />
                    <button
                      class="btn apps-icon-btn"
                      title="Refresh the app list"
                      aria-label="Refresh the app list"
                      disabled={appsLoading}
                      onClick={() => loadApps(selected.id, true)}
                    >
                      <svg class={appsLoading ? "spin" : undefined} width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="23 4 23 10 17 10"/><polyline points="1 20 1 14 7 14"/><path d="M3.51 9a9 9 0 0 1 14.85-3.36L23 10M1 14l4.64 4.36A9 9 0 0 0 20.49 15"/></svg>
                      <span class="apps-btn-label">{appsLoading ? "Refreshing..." : "Refresh"}</span>
                    </button>
                    <button
                      class={selectMode ? "btn primary apps-icon-btn" : "btn apps-icon-btn"}
                      title={selectMode ? "Done selecting" : "Select apps"}
                      aria-label={selectMode ? "Done selecting" : "Select apps"}
                      onClick={() => {
                        setSelectMode(!selectMode);
                        setSelectedApps(new Set());
                      }}
                    >
                      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="18" height="18" rx="3"/><path d="m8 12 3 3 5-6"/></svg>
                      <span class="apps-btn-label">{selectMode ? "Done" : "Select"}</span>
                    </button>
                    <button
                      class="btn apps-system-toggle"
                      role="switch"
                      aria-checked={showSystemApps}
                      title={showSystemApps ? "Hide preinstalled system apps" : "Show preinstalled system apps"}
                      onClick={() => {
                        const next = !showSystemApps;
                        setShowSystemApps(next);
                        localStorage.setItem("adbhub.showSystemApps", next ? "1" : "0");
                      }}
                    >
                      <Switch on={showSystemApps} />
                      <span>System apps</span>
                    </button>
                    <button
                      class="btn apps-system-toggle"
                      role="switch"
                      aria-checked={appToasts}
                      title={
                        appToasts
                          ? "Stop announcing apps installed or removed on devices"
                          : "Announce apps installed or removed on devices"
                      }
                      onClick={() => {
                        const next = !appToasts;
                        setAppToastsState(next);
                        setAppToasts(next);
                        toast(next ? "Announcing installed and removed apps" : "Not announcing apps", "info");
                      }}
                    >
                      <Switch on={appToasts} />
                      <span>Announce changes</span>
                    </button>
                    <span class="apps-count">
                      {filteredApps.length} apps
                      {!showSystemApps && systemAppCount > 0 && ` · ${systemAppCount} system hidden`}
                    </span>
                  </div>
                  <div class="apps-grid">
                    {displayApps.map((app) => (
                      <div
                        key={app.package}
                        class={tileClass(app.package)}
                        onContextMenu={(e: MouseEvent) => {
                          if (selectMode) return;
                          e.preventDefault();
                          menuOpenedAt.current = Date.now();
                          tileMenu(app.package).current?.(
                            e.clientX,
                            e.clientY,
                            e.currentTarget as Element,
                          );
                        }}
                        onClickCapture={(e: MouseEvent) => {
                          if (Date.now() - menuOpenedAt.current < 800) {
                            e.preventDefault();
                            e.stopPropagation();
                          }
                        }}
                        onClick={
                          selectMode
                            ? () => {
                                const next = new Set(selectedApps);
                                if (!next.delete(app.package)) next.add(app.package);
                                setSelectedApps(next);
                              }
                            : undefined
                        }
                      >
                        {selectMode ? (
                          <input
                            class="app-check"
                            type="checkbox"
                            tabIndex={-1}
                            checked={selectedApps.has(app.package)}
                          />
                        ) : (
                          <AppTileMenu
                            app={app}
                            openAtRef={tileMenu(app.package)}
                            busy={busyBy.get(app.package)}
                            onAction={(req) => {
                              setAdminJob(null);
                              setAdminRequest(req);
                            }}
                            onOpen={() => openRemoteApp(app.package)}
                            onInfo={() => setInfoApp({ package: app.package, label: app.label })}
                            pwaHref={`/app/${encodeURIComponent(selected.id)}/${encodeURIComponent(app.package)}/`}
                          />
                        )}
                        <button
                          class="app-open-hit"
                          title={`Open ${app.label} in virtual display`}
                          onClick={selectMode ? undefined : () => openRemoteApp(app.package)}
                        >
                          <img
                            class="app-icon"
                            src={appIconUrl(selected.id, app.package)}
                            alt={app.label}
                            loading="lazy"
                          />
                          <span class="app-name">{app.label}</span>
                          {app.secure && (
                            <span
                              class="app-private"
                              title="This app blocks screenshots, so it shows black here. The Enable Screenshot (LSPosed) module lifts that."
                            >
                              <svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="11" width="16" height="10" rx="2" /><path d="M8 11V7a4 4 0 0 1 8 0v4" /></svg>
                              Private
                            </span>
                          )}
                          <span class="app-pkg">{app.package}</span>
                        </button>
                      </div>
                    ))}
                  </div>
                  {selectMode && (
                    <BulkBar
                      count={selectedApps.size}
                      onClear={() => setSelectedApps(new Set())}
                      onAction={(action) => {
                        setAdminJob(null);
                        setAdminRequest({ action, packages: [...selectedApps] });
                      }}
                    />
                  )}
                  {infoApp && (
                    <AppInfoDialog
                      deviceId={selected.id}
                      app={infoApp}
                      onClose={() => setInfoApp(null)}
                      onOpen={() => {
                        openRemoteApp(infoApp.package);
                        setInfoApp(null);
                      }}
                      onOpenOnDevice={() => setAdminRequest({ action: "app_info", packages: [infoApp.package] })}
                    />
                  )}
                  <AppAdminDialog
                    deviceId={selected.id}
                    deviceLabel={selected.label}
                    deviceImage={selected.image_url ?? undefined}
                    apps={apps}
                    request={adminRequest}
                    jobId={adminJob}
                    onJob={setAdminJob}
                    onClose={() => {
                      setAdminRequest(null);
                      setAdminJob(null);
                                    }}
                  />
                  <AppJobToasts
                    deviceLabel={(id) => devices.find((d) => d.id === id)?.label ?? id}
                    appLabel={(pkg) => apps.find((a) => a.package === pkg)?.label ?? pkg}
                    shownJob={adminRequest ? adminJob : null}
                    onOpen={(job) => {
                      setAdminJob(job.id);
                      setAdminRequest({ action: job.action as AdminRequest["action"], packages: job.items.map((i) => i.package) });
                    }}
                  />
                </div>
              ) : (
                <DeclaroidPanel
                  key={selected.id}
                  deviceId={selected.id}
                  deviceLabel={selected.label}
                  online={selected.online}
                />
              )}
            </section>
          </>
        ) : (
          <div class="empty-state">
            <strong>Select a device</strong>
            <span>Choose a connected phone or tablet to view its screen, apps, or declaroid status.</span>
          </div>
        )}
      </main>
      <MobileTabBar tabs={mobileTabs} more={mobileMore} />
      <MaybePortal target={fsEl}>
        <>
          {showAdd && <AddDevice
              onClose={() => setShowAdd(false)}
              onOverview={(o) => setScanNew(o.new)}
              onOpen={(id) => {
                setShowAdd(false);
                selectDevice(id);
              }}
            />}
          {deviceMenu && devices.find((d) => d.id === deviceMenu.target.id) && (
            <ContextMenu
              x={deviceMenu.x}
              y={deviceMenu.y}
              title={devices.find((d) => d.id === deviceMenu.target.id)!.label}
              items={actionsFor(devices.find((d) => d.id === deviceMenu.target.id)!, deviceMenu.target.screenOn)}
              restoreFocus={deviceMenu.from}
              onClose={() => setDeviceMenu(null)}
            />
          )}
          <DeclaroidJobToasts
            deviceLabel={(id) => devices.find((d) => d.id === id)?.label ?? id}
            shownDevice={!dashboard && tab === "declaroid" ? selectedId : null}
            onOpen={(job) => {
              selectDevice(job.device);
              setTab("declaroid");
            }}
          />
          {confirmReq && (
            <ConfirmDialog
              title={confirmReq.title}
              confirmLabel={confirmReq.confirmLabel}
              onCancel={() => setConfirmReq(null)}
              onConfirm={() => {
                const run = confirmReq.run;
                setConfirmReq(null);
                run();
              }}
            >
              {confirmReq.text}
            </ConfirmDialog>
          )}
          {showSettings && (
            <StreamSettingsDialog
              settings={streamSettings()}
              onClose={() => setShowSettings(false)}
              onApplied={(n) => {
                toast(`${n} setting${n > 1 ? "s" : ""} applied (restarting the stream)`, "ok", "screen");
                setShowSettings(false);
              }}
            />
          )}
          {showPalette && (
            <CommandPalette entries={paletteEntries()} onClose={() => setShowPalette(false)} />
          )}
          {infoFor && devices.find((d) => d.id === infoFor) && (
            <DeviceInfo
              deviceId={infoFor}
              deviceLabel={devices.find((d) => d.id === infoFor)!.label}
              avatar={<DeviceAvatar device={devices.find((d) => d.id === infoFor)!} />}
              onClose={() => setInfoFor(null)}
            />
          )}
          {shotReq && (
            <ScreenshotDialog
              key={`${shotReq.id}:${shotReq.mode}`}
              deviceId={shotReq.id}
              deviceLabel={shotReq.label}
              mode={shotReq.mode}
              onClose={() => setShotReq(null)}
            />
          )}
          {showNotify && selected && (
            <NotifySettings
              deviceId={selected.id}
              deviceLabel={selected.label}
              onClose={() => setShowNotify(false)}
            />
          )}
        </>
      </MaybePortal>
    </div>
  );
}
