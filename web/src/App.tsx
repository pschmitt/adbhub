import { useEffect, useState } from "preact/hooks";
import { ScrcpyViewer } from "./components/ScrcpyViewer";

interface DeviceView {
  id: string;
  label: string;
  configured: boolean;
  online: boolean;
  serial: string | null;
  state: string;
  transport: string | null;
  model: string | null;
  proxy_port: number | null;
  connect_targets: string[];
}

interface RemoteApp {
  package: string;
  activity: string | null;
  label: string;
  has_icon: boolean;
}

type Tab = "screen" | "apps" | "declaroid";

function parseRemoteAppRoute(): { device: string; pkg: string } | null {
  const m = window.location.pathname.match(/^\/app\/([^/]+)\/([^/]+)\/?$/);
  if (!m) return null;
  return { device: decodeURIComponent(m[1]), pkg: decodeURIComponent(m[2]) };
}

export function App() {
  // Standalone remote-app PWA mode: /app/<device>/<package>/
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

  const [devices, setDevices] = useState<DeviceView[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [tab, setTab] = useState<Tab>("screen");
  const [apps, setApps] = useState<RemoteApp[]>([]);
  const [appsLoading, setAppsLoading] = useState(false);
  const [appFilter, setAppFilter] = useState("");
  const [activeRemoteApp, setActiveRemoteApp] = useState<string | null>(null);
  const [declaroidLogs, setDeclaroidLogs] = useState<string>("");
  const [declaroidRunning, setDeclaroidRunning] = useState(false);

  useEffect(() => {
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const ws = new WebSocket(`${proto}//${window.location.host}/api/ws/events`);
    ws.onmessage = (ev) => {
      const msg = JSON.parse(ev.data);
      if (msg.type === "devices") {
        const list = msg.devices as DeviceView[];
        setDevices(list);
        setSelectedId((prev) => prev ?? list[0]?.id ?? null);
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
    if (tab === "apps" && selected?.online) {
      loadApps(selected.id, false);
    }
  }, [tab, selected?.id, selected?.online]);

  const runDeclaroid = async (apply: boolean, enforce = false) => {
    if (!selected) return;
    setDeclaroidRunning(true);
    setDeclaroidLogs("");
    const url = apply
      ? `/api/devices/${encodeURIComponent(selected.id)}/declaroid/apply?enforce=${enforce}`
      : `/api/devices/${encodeURIComponent(selected.id)}/declaroid/diff`;
    try {
      const res = await fetch(url, { method: apply ? "POST" : "GET" });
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
            const data = line.slice(6);
            setDeclaroidLogs((prev) => prev + data + "\n");
          }
        }
      }
    } finally {
      setDeclaroidRunning(false);
    }
  };

  const filteredApps = apps.filter(
    (a) =>
      a.label.toLowerCase().includes(appFilter.toLowerCase()) ||
      a.package.toLowerCase().includes(appFilter.toLowerCase()),
  );

  return (
    <div class="layout">
      <aside class="sidebar">
        <div class="brand">
          <img src="/icon.svg" alt="adbhub" />
          <h1>adbhub</h1>
        </div>
        {devices.length === 0 && (
          <div class="meta-line">No devices detected on adb-server.</div>
        )}
        {devices.map((d) => (
          <button
            key={d.id}
            class={d.id === selectedId ? "device-card active" : "device-card"}
            onClick={() => {
              setSelectedId(d.id);
              setActiveRemoteApp(null);
            }}
          >
            <div class="device-row">
              <span class="device-name">{d.label}</span>
              <span class={d.online ? "pill online" : "pill"}>{d.state}</span>
            </div>
            <div class="meta-line">
              {d.transport && <span>{d.transport}</span>}
              {d.proxy_port && <span>proxy :{d.proxy_port}</span>}
              {d.model && <span>{d.model}</span>}
            </div>
          </button>
        ))}
      </aside>

      <main class="main">
        {selected ? (
          <>
            <header class="topbar">
              <div class="tabs">
                <button
                  class={tab === "screen" ? "tab active" : "tab"}
                  onClick={() => {
                    setTab("screen");
                    setActiveRemoteApp(null);
                  }}
                >
                  Screen
                </button>
                <button
                  class={tab === "apps" ? "tab active" : "tab"}
                  onClick={() => setTab("apps")}
                >
                  Remote Apps
                </button>
                <button
                  class={tab === "declaroid" ? "tab active" : "tab"}
                  onClick={() => setTab("declaroid")}
                >
                  Declaroid
                </button>
              </div>
              {selected.connect_targets.length > 0 && (
                <button
                  class="btn"
                  onClick={() =>
                    fetch(`/api/devices/${encodeURIComponent(selected.id)}/reconnect`, {
                      method: "POST",
                    })
                  }
                >
                  Reconnect
                </button>
              )}
            </header>

            <section class="content">
              {!selected.online ? (
                <div class="status-banner">
                  Device <strong>{selected.id}</strong> is offline.
                </div>
              ) : activeRemoteApp ? (
                <ScrcpyViewer
                  deviceId={selected.id}
                  startApp={activeRemoteApp}
                  onExitRemoteApp={() => setActiveRemoteApp(null)}
                />
              ) : tab === "screen" ? (
                <ScrcpyViewer deviceId={selected.id} />
              ) : tab === "apps" ? (
                <>
                  <div class="apps-toolbar">
                    <input
                      class="search-input"
                      type="search"
                      placeholder="Filter apps..."
                      value={appFilter}
                      onInput={(e) => setAppFilter((e.target as HTMLInputElement).value)}
                    />
                    <button
                      class="btn"
                      disabled={appsLoading}
                      onClick={() => loadApps(selected.id, true)}
                    >
                      {appsLoading ? "Refreshing..." : "Refresh"}
                    </button>
                  </div>
                  <div class="apps-grid">
                    {filteredApps.map((app) => (
                      <div key={app.package} class="app-card">
                        <img
                          src={`/api/devices/${encodeURIComponent(selected.id)}/apps/${encodeURIComponent(app.package)}/icon.png`}
                          alt={app.label}
                          loading="lazy"
                        />
                        <div class="app-label">{app.label}</div>
                        <div class="app-pkg">{app.package}</div>
                        <div class="app-actions">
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
                </>
              ) : (
                <>
                  <div class="tabs">
                    <button
                      class="btn primary"
                      disabled={declaroidRunning}
                      onClick={() => runDeclaroid(false)}
                    >
                      Diff
                    </button>
                    <button
                      class="btn"
                      disabled={declaroidRunning}
                      onClick={() => runDeclaroid(true, false)}
                    >
                      Apply
                    </button>
                    <button
                      class="btn"
                      disabled={declaroidRunning}
                      onClick={() => runDeclaroid(true, true)}
                    >
                      Apply --enforce
                    </button>
                  </div>
                  <pre class="term-box">
                    {declaroidLogs || "Run Diff or Apply to stream declaroid output."}
                  </pre>
                </>
              )}
            </section>
          </>
        ) : (
          <section class="content">
            <div class="status-banner">Select a device to begin.</div>
          </section>
        )}
      </main>
    </div>
  );
}
