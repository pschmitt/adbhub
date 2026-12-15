import { useEffect, useRef, useState } from "preact/hooks";
import { AnsiText } from "./ansi";
import { ConnectModal } from "./components/ConnectModal";
import { DisplayPreset, ScrcpyViewer, ViewerActions } from "./components/ScrcpyViewer";
import { ShellPane } from "./components/ShellPane";

interface DeviceCommandView {
  id: string;
  label: string;
  auto_on_offline_select: boolean;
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
}

type Tab = "screen" | "apps" | "shell" | "declaroid";

function parseRemoteAppRoute(): { device: string; pkg: string } | null {
  const m = window.location.pathname.match(/^\/app\/([^/]+)\/([^/]+)\/?$/);
  if (!m) return null;
  return { device: decodeURIComponent(m[1]), pkg: decodeURIComponent(m[2]) };
}

function parseDeviceRoute(): { device: string; tab: Tab } | null {
  const m = window.location.pathname.match(/^\/device\/([^/]+)(?:\/(screen|apps|shell|declaroid))?\/?$/);
  if (!m) return null;
  const tab = (m[2] as Tab | undefined) ?? "screen";
  return { device: decodeURIComponent(m[1]), tab };
}

export function App() {
  const remoteRoute = parseRemoteAppRoute();
  if (remoteRoute) {
    return (
      <ScrcpyViewer
        deviceId={remoteRoute.device}
        startApp={remoteRoute.pkg}
        standalone
      />
    );
  }

  const initialRoute = parseDeviceRoute();
  const [devices, setDevices] = useState<DeviceView[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(initialRoute?.device ?? null);
  const [tab, setTab] = useState<Tab>(initialRoute?.tab ?? "screen");
  const [apps, setApps] = useState<RemoteApp[]>([]);
  const [appsLoading, setAppsLoading] = useState(false);
  const [appFilter, setAppFilter] = useState("");
  const [activeRemoteApp, setActiveRemoteApp] = useState<string | null>(null);
  const [displayPreset, setDisplayPreset] = useState<DisplayPreset>(
    () => (localStorage.getItem("adbhub.displayPreset") as DisplayPreset) || "phone",
  );
  const [screenVirtual, setScreenVirtual] = useState(false);
  const [declaroidLogsByDevice, setDeclaroidLogsByDevice] = useState<Record<string, string>>({});
  const [declaroidRunning, setDeclaroidRunning] = useState(false);
  const [showConnect, setShowConnect] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const [cmdStatus, setCmdStatus] = useState<{ running: boolean; text: string } | null>(null);
  const [stayAwake, setStayAwake] = useState(
    () => localStorage.getItem("adbhub.stayAwake") !== "false",
  );
  const [autoUnlock, setAutoUnlock] = useState(
    () => localStorage.getItem("adbhub.autoUnlock") !== "false",
  );
  const [autoResizeFs, setAutoResizeFs] = useState(
    () => localStorage.getItem("adbhub.autoResizeFs") === "true",
  );
  const viewerActionsRef = useRef<ViewerActions | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);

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

  const toggleStayAwake = () => {
    setStayAwake((prev) => {
      const next = !prev;
      localStorage.setItem("adbhub.stayAwake", next ? "true" : "false");
      return next;
    });
  };

  const toggleAutoUnlock = () => {
    setAutoUnlock((prev) => {
      const next = !prev;
      localStorage.setItem("adbhub.autoUnlock", next ? "true" : "false");
      return next;
    });
  };

  const toggleAutoResizeFs = () => {
    setAutoResizeFs((prev) => {
      const next = !prev;
      localStorage.setItem("adbhub.autoResizeFs", next ? "true" : "false");
      return next;
    });
  };
  const [sidebarOpen, setSidebarOpen] = useState(
    () => localStorage.getItem("adbhub.sidebar") !== "closed",
  );

  const toggleSidebar = () => {
    setSidebarOpen((prev) => {
      const next = !prev;
      localStorage.setItem("adbhub.sidebar", next ? "open" : "closed");
      return next;
    });
  };

  useEffect(() => {
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const ws = new WebSocket(`${proto}//${window.location.host}/api/ws/events`);
    ws.onmessage = (ev) => {
      const msg = JSON.parse(ev.data);
      if (msg.type === "devices") {
        const list = msg.devices as DeviceView[];
        setDevices(list);
        setSelectedId((prev) => prev ?? list.find((d) => d.online)?.id ?? list[0]?.id ?? null);
      }
    };
    return () => ws.close();
  }, []);

  const selected = devices.find((d) => d.id === selectedId) ?? null;

  const loadApps = async (deviceId: string, refresh = false) => {
    setAppsLoading(true);
    try {
      const res = await fetch(
        `/api/devices/${encodeURIComponent(deviceId)}/apps?refresh=${refresh}`,
      );
      if (res.ok) {
        setApps(await res.json());
      }
    } finally {
      setAppsLoading(false);
    }
  };

  useEffect(() => {
    if (selectedId) {
      const targetPath = `/device/${encodeURIComponent(selectedId)}/${tab}`;
      if (window.location.pathname !== targetPath) {
        window.history.replaceState(null, "", targetPath);
      }
    }
  }, [selectedId, tab]);

  useEffect(() => {
    if (tab === "apps" && selected?.online) {
      loadApps(selected.id, false);
    }
  }, [tab, selected?.id, selected?.online]);

  const runDeclaroid = async (
    action: "diff" | "diff-full" | "modules" | "apply" | "apply-enforce",
  ) => {
    if (!selected) return;
    const devId = selected.id;
    setDeclaroidRunning(true);
    setDeclaroidLogsByDevice((prev) => ({ ...prev, [devId]: "" }));
    const id = encodeURIComponent(devId);
    const [url, method] =
      action === "apply"
        ? [`/api/devices/${id}/declaroid/apply?enforce=false`, "POST"]
        : action === "apply-enforce"
          ? [`/api/devices/${id}/declaroid/apply?enforce=true`, "POST"]
          : action === "modules"
            ? [`/api/devices/${id}/declaroid/modules`, "GET"]
            : action === "diff-full"
              ? [`/api/devices/${id}/declaroid/diff?full=true`, "GET"]
              : [`/api/devices/${id}/declaroid/diff`, "GET"];
    try {
      const res = await fetch(url, { method });
      if (!res.body) return;
      const reader = res.body.getReader();
      const dec = new TextDecoder();
      let buf = "";
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        buf += dec.decode(value, { stream: true });
        let idx: number;
        while ((idx = buf.indexOf("\n")) !== -1) {
          const line = buf.slice(0, idx).replace(/\r$/, "");
          buf = buf.slice(idx + 1);
          if (line.startsWith("data: ")) {
            const payload = line.slice(6);
            const append = payload.startsWith("__EXIT__:")
              ? `\n[exit ${payload.slice(9)}]\n`
              : `${payload}\n`;
            setDeclaroidLogsByDevice((prev) => ({
              ...prev,
              [devId]: (prev[devId] ?? "") + append,
            }));
          }
        }
      }
    } finally {
      setDeclaroidRunning(false);
    }
  };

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

  const filteredApps = apps.filter(
    (a) =>
      a.label.toLowerCase().includes(appFilter.toLowerCase()) ||
      a.package.toLowerCase().includes(appFilter.toLowerCase()),
  );

  return (
    <div class={sidebarOpen ? "shell" : "shell sidebar-collapsed"}>
      <aside class="sidebar">
        <div class="brand">
          <img src="/icon.svg" alt="adbhub" />
          <span class="brand-name">adbhub</span>
          <button
            class="btn icon-only brand-add"
            title="Connect or pair device"
            onClick={() => setShowConnect(true)}
          >
            +
          </button>
        </div>
        <div class="device-list">
          {devices.length === 0 && (
            <div class="device-meta">No devices on adb-server.</div>
          )}
          {devices.map((d) => (
            <button
              key={d.id}
              class={d.id === selectedId ? "device-item active" : "device-item"}
              onClick={() => selectDevice(d.id)}
            >
              <DeviceAvatar device={d} />
              <div class="device-info">
                <span class="device-label">{d.label}</span>
                <div class="device-meta">
                  {d.online ? (
                    (d.transports && d.transports.length > 0
                      ? d.transports
                      : [d.transport ?? "online"]
                    ).map((t) => (
                      <span key={t} class="meta-badge">
                        <TransportIcon kind={t} />
                        <span>{t}</span>
                      </span>
                    ))
                  ) : (
                    <span>{d.state}</span>
                  )}
                  {d.proxy_port && <span>:{d.proxy_port}</span>}
                </div>
              </div>
            </button>
          ))}
        </div>
      </aside>

      <div class="mobile-devices">
        <img class="mobile-brand" src="/icon.svg" alt="adbhub" />
        <button
          class="device-chip"
          title="Connect or pair device"
          onClick={() => setShowConnect(true)}
        >
          + Pair
        </button>
        {devices.map((d) => (
          <button
            key={d.id}
            class={d.id === selectedId ? "device-chip active" : "device-chip"}
            onClick={() => selectDevice(d.id)}
          >
            <span class={d.online ? "status-dot online" : "status-dot"} />
            <span>{d.id}</span>
          </button>
        ))}
      </div>

      <main class="main">
        {selected ? (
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
                <div class="segmented" role="tablist">
                  <button
                    role="tab"
                    aria-selected={tab === "screen"}
                    class={tab === "screen" ? "seg-btn active" : "seg-btn"}
                    onClick={() => {
                      setTab("screen");
                      setActiveRemoteApp(null);
                    }}
                  >
                    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="2" width="14" height="20" rx="2"/><line x1="12" y1="18" x2="12.01" y2="18"/></svg>
                    <span>Screen</span>
                  </button>
                  <button
                    role="tab"
                    aria-selected={tab === "apps"}
                    class={tab === "apps" ? "seg-btn active" : "seg-btn"}
                    onClick={() => setTab("apps")}
                  >
                    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="14" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/></svg>
                    <span>Apps</span>
                  </button>
                  <button
                    role="tab"
                    aria-selected={tab === "shell"}
                    class={tab === "shell" ? "seg-btn active" : "seg-btn"}
                    onClick={() => {
                      setTab("shell");
                      setActiveRemoteApp(null);
                    }}
                  >
                    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="4 17 10 11 4 5"/><line x1="12" y1="19" x2="20" y2="19"/></svg>
                    <span>Shell</span>
                  </button>
                  <button
                    role="tab"
                    aria-selected={tab === "declaroid"}
                    class={tab === "declaroid" ? "seg-btn active" : "seg-btn"}
                    onClick={() => setTab("declaroid")}
                  >
                    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16z"/><polyline points="3.27 6.96 12 12.01 20.73 6.96"/><line x1="12" y1="22.08" x2="12" y2="12"/></svg>
                    <span>Declaroid</span>
                  </button>
                </div>
              </div>
              <div class="topbar-right">
                {selected.online &&
                  selected.transports &&
                  selected.transports.length > 1 && (
                    <div class="segmented" title="Switch active ADB transport">
                      {selected.transports.map((t) => (
                        <button
                          key={t}
                          class={selected.transport === t ? "seg-btn active" : "seg-btn"}
                          onClick={() =>
                            fetch(
                              `/api/devices/${encodeURIComponent(selected.id)}/transport`,
                              {
                                method: "POST",
                                headers: { "Content-Type": "application/json" },
                                body: JSON.stringify({ transport: t }),
                              },
                            )
                          }
                        >
                          <TransportIcon kind={t} />
                          <span>{t}</span>
                        </button>
                      ))}
                    </div>
                  )}
                <div class="menu-wrap" ref={menuRef}>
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
                      {selected.online && (tab === "screen" || activeRemoteApp) && (
                        <>
                          <button
                            class="menu-item"
                            onClick={() => {
                              viewerActionsRef.current?.rotate();
                              setMenuOpen(false);
                            }}
                          >
                            <span>Rotate screen</span>
                          </button>
                          <button class="menu-item" onClick={toggleStayAwake}>
                            <span>Keep screen awake</span>
                            <span class={stayAwake ? "menu-pill on" : "menu-pill"}>
                              {stayAwake ? "On" : "Off"}
                            </span>
                          </button>
                          {selected.can_unlock && (
                            <>
                              <button
                                class="menu-item"
                                onClick={() => {
                                  void viewerActionsRef.current?.unlock();
                                  setMenuOpen(false);
                                }}
                              >
                                <span>Unlock device</span>
                              </button>
                              <button class="menu-item" onClick={toggleAutoUnlock}>
                                <span>Auto-unlock</span>
                                <span class={autoUnlock ? "menu-pill on" : "menu-pill"}>
                                  {autoUnlock ? "On" : "Off"}
                                </span>
                              </button>
                            </>
                          )}
                          {!activeRemoteApp && tab === "screen" && (
                            <button
                              class="menu-item"
                              onClick={() => {
                                setScreenVirtual((v) => !v);
                                setMenuOpen(false);
                              }}
                            >
                              <span>Display mode</span>
                              <span class={screenVirtual ? "menu-pill on" : "menu-pill"}>
                                {screenVirtual ? "Virtual" : "Physical"}
                              </span>
                            </button>
                          )}
                          {((activeRemoteApp && displayPreset !== "device") ||
                            (!activeRemoteApp && tab === "screen" && screenVirtual)) && (
                            <>
                              <div class="menu-sep" />
                              <button
                                class="menu-item"
                                onClick={() => {
                                  viewerActionsRef.current?.resize(1080, 2340);
                                  setMenuOpen(false);
                                }}
                              >
                                <span>Resize: Phone (1080×2340)</span>
                              </button>
                              <button
                                class="menu-item"
                                onClick={() => {
                                  viewerActionsRef.current?.resize(1600, 1000);
                                  setMenuOpen(false);
                                }}
                              >
                                <span>Resize: Tablet (1600×1000)</span>
                              </button>
                              <button
                                class="menu-item"
                                onClick={() => {
                                  viewerActionsRef.current?.resizeToViewport();
                                  setMenuOpen(false);
                                }}
                              >
                                <span>Resize: Fit window</span>
                              </button>
                              <button class="menu-item" onClick={toggleAutoResizeFs}>
                                <span>Resize on fullscreen</span>
                                <span class={autoResizeFs ? "menu-pill on" : "menu-pill"}>
                                  {autoResizeFs ? "On" : "Off"}
                                </span>
                              </button>
                            </>
                          )}
                          <div class="menu-sep" />
                        </>
                      )}
                      {selected.commands?.map((cmd) => (
                        <button
                          key={cmd.id}
                          class="menu-item"
                          disabled={cmdStatus?.running}
                          onClick={() => {
                            void runDeviceCommand(selected.id, cmd);
                            setMenuOpen(false);
                          }}
                        >
                          <span>{cmd.label}</span>
                        </button>
                      ))}
                      {selected.connect_targets.length > 0 && (
                        <button
                          class="menu-item"
                          onClick={() => {
                            void fetch(
                              `/api/devices/${encodeURIComponent(selected.id)}/reconnect`,
                              { method: "POST" },
                            );
                            setMenuOpen(false);
                          }}
                        >
                          <span>Reconnect</span>
                        </button>
                      )}
                    </div>
                  )}
                </div>
              </div>
            </header>

            <section class="stage">
              {!selected.online ? (
                <div class="empty-state">
                  <strong>{selected.label} is offline</strong>
                  <span>
                    {cmdStatus
                      ? cmdStatus.text
                      : "Connect the device over USB or run a connect action."}
                  </span>
                  {selected.commands && selected.commands.length > 0 && (
                    <div class="declaroid-bar">
                      {selected.commands.map((cmd) => (
                        <button
                          key={cmd.id}
                          class="btn primary"
                          disabled={cmdStatus?.running}
                          onClick={() => void runDeviceCommand(selected.id, cmd)}
                        >
                          {cmd.label}
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              ) : activeRemoteApp ? (
                <ScrcpyViewer
                  key={`${selected.id}:${selected.transport}:${activeRemoteApp}:${displayPreset}`}
                  deviceId={selected.id}
                  startApp={activeRemoteApp}
                  displayPreset={displayPreset}
                  stayAwake={stayAwake}
                  autoUnlock={autoUnlock}
                  autoResizeFs={autoResizeFs}
                  actionsRef={viewerActionsRef}
                  onExitRemoteApp={() => setActiveRemoteApp(null)}
                />
              ) : tab === "screen" ? (
                <ScrcpyViewer
                  key={`${selected.id}:${selected.transport}:${screenVirtual ? "virtual" : "physical"}`}
                  deviceId={selected.id}
                  displayPreset={screenVirtual ? displayPreset : "device"}
                  stayAwake={stayAwake}
                  autoUnlock={autoUnlock}
                  autoResizeFs={autoResizeFs}
                  actionsRef={viewerActionsRef}
                />
              ) : tab === "shell" ? (
                <ShellPane
                  key={`${selected.id}:${selected.transport}`}
                  deviceId={selected.id}
                />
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
                    <div class="segmented" title="Target display size for remote apps">
                      {(
                        [
                          ["phone", "Phone"],
                          ["tablet", "Tablet"],
                          ["window", "Window"],
                          ["device", "Device screen"],
                        ] as const
                      ).map(([val, label]) => (
                        <button
                          key={val}
                          class={displayPreset === val ? "seg-btn active" : "seg-btn"}
                          onClick={() => {
                            setDisplayPreset(val);
                            localStorage.setItem("adbhub.displayPreset", val);
                          }}
                        >
                          {label}
                        </button>
                      ))}
                    </div>
                    <button
                      class="btn"
                      disabled={appsLoading}
                      onClick={() => loadApps(selected.id, true)}
                    >
                      {appsLoading ? "Refreshing..." : "Refresh"}
                    </button>
                    <span class="apps-count">{filteredApps.length} apps</span>
                  </div>
                  <div class="apps-grid">
                    {filteredApps.map((app) => (
                      <div key={app.package} class="app-tile">
                        <button
                          class="app-open-hit"
                          title={`Open ${app.label} in virtual display`}
                          onClick={() => setActiveRemoteApp(app.package)}
                        >
                          <img
                            class="app-icon"
                            src={`/api/devices/${encodeURIComponent(selected.id)}/apps/${encodeURIComponent(app.package)}/icon.png`}
                            alt={app.label}
                            loading="lazy"
                          />
                          <span class="app-name">{app.label}</span>
                          <span class="app-pkg">{app.package}</span>
                        </button>
                        <div class="app-footer">
                          <button
                            class="btn primary"
                            onClick={() => setActiveRemoteApp(app.package)}
                          >
                            Open
                          </button>
                          <a
                            class="btn"
                            href={`/app/${encodeURIComponent(selected.id)}/${encodeURIComponent(app.package)}/`}
                            target="_blank"
                            rel="noreferrer"
                            title="Open standalone URL to install as Android WebAPK"
                          >
                            PWA
                          </a>
                        </div>
                      </div>
                    ))}
                  </div>
                </div>
              ) : (
                <div class="declaroid-wrap">
                  <div class="declaroid-bar">
                    <button
                      class="btn primary"
                      disabled={declaroidRunning}
                      onClick={() => void runDeclaroid("diff")}
                    >
                      Diff
                    </button>
                    <button
                      class="btn"
                      disabled={declaroidRunning}
                      onClick={() => void runDeclaroid("diff-full")}
                    >
                      Diff (full)
                    </button>
                    <button
                      class="btn"
                      disabled={declaroidRunning}
                      onClick={() => void runDeclaroid("modules")}
                    >
                      Modules
                    </button>
                    <button
                      class="btn"
                      disabled={declaroidRunning}
                      onClick={() => void runDeclaroid("apply")}
                    >
                      Apply
                    </button>
                    <button
                      class="btn"
                      disabled={declaroidRunning}
                      onClick={() => void runDeclaroid("apply-enforce")}
                    >
                      Apply --enforce
                    </button>
                  </div>
                  <pre class="term-box">
                    {declaroidLogsByDevice[selected.id] ? (
                      <AnsiText text={declaroidLogsByDevice[selected.id]} />
                    ) : (
                      `Select an action to run declaroid for ${selected.label}.`
                    )}
                  </pre>
                </div>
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
      {showConnect && <ConnectModal onClose={() => setShowConnect(false)} />}
    </div>
  );
}
