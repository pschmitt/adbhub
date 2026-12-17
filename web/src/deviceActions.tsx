import type { JSX } from "preact";
import type { MenuEntry } from "./components/ContextMenu";
import { isStandalone } from "./install";

/** What the actions need to know of a device (`DeviceView` in App.tsx has more). */
export interface ActionDevice {
  id: string;
  label: string;
  online: boolean;
  form_factor?: string;
  can_unlock?: boolean;
  connect_targets: string[];
  /** `usb`, `tcp` or `tunnel` while online. */
  transport?: string | null;
}

/** Whether the device is on a network connection `adb disconnect` can drop. */
export function canDisconnect(d: { online: boolean; transport?: string | null }): boolean {
  return d.online && d.transport === "tcp";
}

/** The label a connect command gets while the device is connected: "Connect p11" -> "Disconnect p11". */
export function disconnectLabel(label: string): string {
  return /^connect\b/i.test(label) ? label.replace(/^connect/i, "Disconnect") : `Disconnect ${label}`;
}

export type ActionTab = "screen" | "shell" | "logcat" | "files" | "apps";

/** Names of the device keys: the ones of `src/keycodes.rs`. */
export type DeviceKey =
  | "home"
  | "back"
  | "power"
  | "wake"
  | "sleep"
  | "volume-up"
  | "volume-down"
  | "mute"
  | "select";

export interface DeviceActionHandlers {
  press: (key: DeviceKey, label: string) => void;
  unlock: () => void;
  open: (tab: ActionTab) => void;
  screenshot: () => void;
  copyId: () => void;
  info: () => void;
  /** Install the device as an app (PWA); not offered inside an installed app. */
  installApp?: () => void;
  reconnect: () => void;
  disconnect: () => void;
}

/**
 * The shortcuts of the screen view (scrcpy's: Alt plus a letter). They are
 * shown beside the actions; they work while the stream has focus.
 */
export const KEY_SHORTCUTS: Partial<Record<DeviceKey, string>> = {
  home: "Alt+H",
  back: "Alt+B",
  power: "Alt+P",
  mute: "Alt+M",
  "volume-up": "Alt+↑",
  "volume-down": "Alt+↓",
};

function Ic({ d }: { d: string }): JSX.Element {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
      <path d={d} />
    </svg>
  );
}

const P = {
  screenOn: "M12 2v2 M12 20v2 M4.9 4.9l1.4 1.4 M17.7 17.7l1.4 1.4 M2 12h2 M20 12h2 M4.9 19.1l1.4-1.4 M17.7 6.3l1.4-1.4 M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8z",
  screenOff: "M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8z",
  home: "M12 5a7 7 0 1 0 0 14 7 7 0 0 0 0-14z",
  back: "M19 12H5 M12 19l-7-7 7-7",
  power: "M12 2v10 M18.4 6.6a9 9 0 1 1-12.8 0",
  select: "M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6z M3 5h18v14H3z",
  volUp: "M11 5 6 9H2v6h4l5 4z M15.5 8.5a5 5 0 0 1 0 7 M19 5a10 10 0 0 1 0 14",
  volDown: "M11 5 6 9H2v6h4l5 4z M15.5 8.5a5 5 0 0 1 0 7",
  mute: "M11 5 6 9H2v6h4l5 4z M22 9l-6 6 M16 9l6 6",
  unlock: "M4 11h16v10H4z M8 11V7a4 4 0 0 1 7.8-1.2",
  camera: "M4 8h3l2-3h6l2 3h3v11H4z M12 9.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7z",
  screen: "M7 2h10a2 2 0 0 1 2 2v16a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2z M11 18h2",
  shell: "M4 17l6-6-6-6 M12 19h8",
  logcat: "M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9z M14 3v6h6 M8 13h8 M8 17h6",
  files: "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z",
  apps: "M3 3h7v7H3z M14 3h7v7h-7z M14 14h7v7h-7z M3 14h7v7H3z",
  info: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z M12 11v5 M12 8h.01",
  copy: "M9 9h11v11H9z M5 15H4V4h11v1",
  unplug: "M18.8 13.2l1.4-1.4a4 4 0 0 0-5.6-5.6l-1.4 1.4 M5.2 10.8l-1.4 1.4a4 4 0 0 0 5.6 5.6l1.4-1.4 M8 3v2 M3 8h2 M16 19v2 M19 16h2",
  install: "M5 4a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2v16a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2z M12 7v7 M9 11l3 3 3-3 M9 18h6",
  refresh: "M3 12a9 9 0 0 1 15-6.7L21 8 M21 3v5h-5 M21 12a9 9 0 0 1-15 6.7L3 16 M3 21v-5h5",
};

/**
 * Every action of a device's menu and of the command palette, one list.
 * `screenOn` is the screen state when known: the menu then offers only the
 * action that changes something (both while it is not known). An offline
 * device keeps the rows, disabled, except what needs no connection.
 */
export function deviceActions(
  d: ActionDevice,
  screenOn: boolean | undefined,
  h: DeviceActionHandlers,
): MenuEntry[] {
  const tv = d.form_factor === "tv";
  const live = d.online;
  const out: MenuEntry[] = [];
  const add = (e: Omit<MenuEntry, "run" | "disabled"> & { run: () => void; offline?: boolean }, sep = false) => {
    const { offline, ...rest } = e;
    out.push({ ...rest, disabled: !live && !offline, separatorBefore: sep && out.length > 0 });
  };
  const key = (k: DeviceKey, label: string, icon: string, keywords: string, sep = false) =>
    add(
      { id: `key:${k}`, label, icon: <Ic d={icon} />, shortcut: KEY_SHORTCUTS[k], keywords, run: () => h.press(k, label) },
      sep,
    );

  if (screenOn !== true) key("wake", "Screen on", P.screenOn, "wake display light up");
  if (screenOn !== false) key("sleep", "Screen off", P.screenOff, "sleep display lock dark");
  key("home", "Home", P.home, "home button launcher", true);
  key("back", "Back", P.back, "back button return");
  if (tv) key("select", "Select (d-pad centre)", P.select, "ok enter dpad center confirm");
  key("power", "Power button", P.power, "power button wake sleep lock");
  key("volume-up", "Volume up", P.volUp, "louder sound", true);
  key("volume-down", "Volume down", P.volDown, "quieter sound");
  key("mute", "Mute / unmute", P.mute, "mute unmute silence sound volume");
  if (d.can_unlock) {
    add({ id: "unlock", label: "Unlock", icon: <Ic d={P.unlock} />, keywords: "unlock pin password", run: h.unlock }, true);
  }
  add(
    { id: "screenshot", label: "Screenshot", icon: <Ic d={P.camera} />, shortcut: "Alt+Shift+S", keywords: "capture image png picture screencap", run: h.screenshot },
    !d.can_unlock,
  );
  add({ id: "open:screen", label: "Open screen", icon: <Ic d={P.screen} />, keywords: "mirror stream scrcpy", run: () => h.open("screen") }, true);
  add({ id: "open:shell", label: "Shell", icon: <Ic d={P.shell} />, keywords: "terminal adb command", run: () => h.open("shell") });
  add({ id: "open:logcat", label: "Logcat", icon: <Ic d={P.logcat} />, keywords: "log", run: () => h.open("logcat") });
  add({ id: "open:files", label: "Files", icon: <Ic d={P.files} />, keywords: "file explorer storage", run: () => h.open("files") });
  add({ id: "open:apps", label: "Apps", icon: <Ic d={P.apps} />, keywords: "launcher packages", run: () => h.open("apps") });
  add({ id: "info", label: "Device info", icon: <Ic d={P.info} />, keywords: "serial imei mac ip details about", run: h.info }, true);
  if (h.installApp && !isStandalone()) {
    add({ id: "install-app", label: "Install as app", icon: <Ic d={P.install} />, keywords: "pwa home screen shortcut webapk standalone", run: h.installApp, offline: true });
  }
  add({ id: "copy-id", label: "Copy device id", icon: <Ic d={P.copy} />, keywords: "copy clipboard name", run: h.copyId, offline: true });
  if (d.connect_targets.length > 0) {
    add({ id: "reconnect", label: live ? "Reconnect" : "Connect", icon: <Ic d={P.refresh} />, keywords: "connect adb wifi reconnect", run: h.reconnect, offline: true });
  }
  if (canDisconnect(d)) {
    add({ id: "disconnect", label: "Disconnect", icon: <Ic d={P.unplug} />, keywords: "disconnect adb wifi network drop", run: h.disconnect });
  }
  return out;
}
