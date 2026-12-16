import type { ComponentChildren, JSX } from "preact";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { AnsiText } from "../ansi";
import "./DeclaroidPanel.css";

/* ---- declaroid --json events (see declaroid docs/commands.md) ---- */

interface AppRow {
  package: string;
  label: string;
  source: string;
  status: string; // installed | missing | disabled | unwanted | removed | extra
  action: string; // install | update | remove | keep | extra
  installed: boolean;
  current: number | string | null;
  wanted: number | string | null;
  step?: "running" | "ok" | "error";
}

interface ModuleRow {
  id: string;
  name: string;
  version: string;
  enabled: boolean | null;
  state: string; // installed | missing | extra
}

interface GrantRow {
  package: string;
  uid: number | null;
  state: string;
}

type Phase = "idle" | "planning" | "applying";
type Confirm = null | "apply" | "enforce";

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Ev = Record<string, any>;

interface Props {
  deviceId: string;
  deviceLabel: string;
  online: boolean;
}

/** Reads an SSE response line by line; `onData` gets each `data:` payload. */
async function readSse(
  res: Response,
  signal: AbortSignal,
  onData: (payload: string) => void,
): Promise<void> {
  if (!res.ok || !res.body) {
    throw new Error(`HTTP ${res.status}`);
  }
  const reader = res.body.getReader();
  const dec = new TextDecoder();
  let buf = "";
  while (!signal.aborted) {
    const { done, value } = await reader.read();
    if (done) break;
    buf += dec.decode(value, { stream: true });
    let idx: number;
    while ((idx = buf.indexOf("\n")) !== -1) {
      const line = buf.slice(0, idx).replace(/\r$/, "");
      buf = buf.slice(idx + 1);
      if (line.startsWith("data: ")) onData(line.slice(6));
    }
  }
}

function toRow(ev: Ev): AppRow {
  return {
    package: String(ev.package),
    label: ev.label ? String(ev.label) : String(ev.package),
    source: ev.source ? String(ev.source) : "",
    status: ev.status ?? "",
    action: ev.action ?? "keep",
    installed: ev.installed === true,
    current: ev.current ?? null,
    wanted: ev.wanted ?? null,
  };
}

function AppIcon({ src, label }: { src: string | null; label: string }): JSX.Element {
  const [failed, setFailed] = useState(false);
  if (!src || failed) {
    return (
      <div class="dp-icon dp-icon-ph" aria-hidden="true">
        {(label.trim()[0] ?? "?").toUpperCase()}
      </div>
    );
  }
  return <img class="dp-icon" src={src} alt="" loading="lazy" onError={() => setFailed(true)} />;
}

/* Monochrome in-house glyphs (24x24, currentColor) per declaroid store. */
const SOURCE_INFO: Record<string, { name: string; short: string; paths: JSX.Element }> = {
  gplay: {
    name: "Google Play",
    short: "Play",
    paths: <path d="M6 3.5v17l14-8.5z" fill="currentColor" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" />,
  },
  fdroid: {
    name: "F-Droid",
    short: "F-Droid",
    paths: (
      <g fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
        <path d="M5 11a7 7 0 0 1 14 0z" />
        <path d="M8 5 6.5 3M16 5l1.5-2" />
        <rect x="5" y="12" width="14" height="8" rx="2" />
        <path d="M12 12v8M9 16h6" />
      </g>
    ),
  },
  izzyondroid: {
    name: "IzzyOnDroid",
    short: "Izzy",
    paths: (
      <g fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
        <path d="M5 11a7 7 0 0 1 14 0z" />
        <path d="M8 5 6.5 3M16 5l1.5-2" />
        <path d="M9 14h6M12 14v6M9 20h6" />
      </g>
    ),
  },
  github: {
    name: "GitHub",
    short: "GitHub",
    paths: (
      <path
        fill="currentColor"
        d="M12 2.5a9.5 9.5 0 0 0-3 18.5c.5.1.7-.2.7-.5v-1.7c-2.7.6-3.3-1.3-3.3-1.3-.4-1.1-1.1-1.4-1.1-1.4-.9-.6.1-.6.1-.6 1 .1 1.5 1 1.5 1 .9 1.5 2.3 1.1 2.8.8.1-.6.3-1.1.6-1.3-2.1-.2-4.4-1.1-4.4-4.7 0-1 .4-1.9 1-2.5-.1-.3-.4-1.2.1-2.5 0 0 .8-.3 2.6 1a9 9 0 0 1 4.8 0c1.8-1.2 2.6-1 2.6-1 .5 1.3.2 2.2.1 2.5.6.6 1 1.5 1 2.5 0 3.6-2.2 4.4-4.4 4.7.3.3.7.9.7 1.8V20.5c0 .3.2.6.7.5A9.5 9.5 0 0 0 12 2.5z"
      />
    ),
  },
  url: {
    name: "Direct URL",
    short: "URL",
    paths: (
      <g fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
        <path d="M10 14a4 4 0 0 0 5.700 0l3-3a4 4 0 0 0-5.700-5.700l-1 1" />
        <path d="M14 10a4 4 0 0 0-5.700 0l-3 3a4 4 0 0 0 5.700 5.700l1-1" />
      </g>
    ),
  },
  local: {
    name: "Local APK file",
    short: "Local",
    paths: (
      <g fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
        <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" />
        <path d="M14 3v5h5" />
      </g>
    ),
  },
};

function SourceChip({ source }: { source: string }): JSX.Element {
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

function Badge({ kind, children }: { kind: string; children: ComponentChildren }): JSX.Element {
  return <span class={`dp-badge dp-${kind}`}>{children}</span>;
}

function rowBadge(row: AppRow): JSX.Element {
  if (row.step === "running") {
    return (
      <Badge kind="running">
        <span class="dp-spin" /> working
      </Badge>
    );
  }
  if (row.step === "ok") return <Badge kind="install">done</Badge>;
  if (row.step === "error") return <Badge kind="remove">failed</Badge>;
  switch (row.action) {
    case "install":
      return <Badge kind="install">install</Badge>;
    case "update":
      return <Badge kind="update">update</Badge>;
    case "remove":
      return <Badge kind="remove">remove</Badge>;
    case "extra":
      return <Badge kind="extra">extra</Badge>;
    default:
      return <Badge kind="keep">{row.status === "disabled" ? "disabled" : "unchanged"}</Badge>;
  }
}

function versionText(row: AppRow): string {
  const cur = row.current;
  const want = row.wanted;
  if (cur != null && want != null && cur !== want) return `${cur} → ${want}`;
  if (cur != null) return `v${cur}`;
  if (row.action === "install") return "not installed → latest";
  return "";
}

function AppLine({ row, deviceId }: { row: AppRow; deviceId: string }): JSX.Element {
  const iconSrc =
    row.installed || row.step === "ok"
      ? `/api/devices/${encodeURIComponent(deviceId)}/apps/${encodeURIComponent(row.package)}/icon.png`
      : null;
  const muted = row.action === "keep" && !row.step;
  return (
    <li class={`dp-row${muted ? " dp-muted" : ""}`}>
      <AppIcon src={iconSrc} label={row.label} />
      <div class="dp-main">
        <div class="dp-name">{row.label}</div>
        <div class="dp-sub">
          <span class="dp-pkg">{row.package}</span>
          {row.source && row.source !== "?" && <SourceChip source={row.source} />}
        </div>
      </div>
      <div class="dp-ver">{versionText(row)}</div>
      {rowBadge(row)}
    </li>
  );
}

function Section(props: {
  title: string;
  kind: string;
  rows: AppRow[];
  deviceId: string;
  open?: boolean;
  hint?: string;
}): JSX.Element | null {
  if (props.rows.length === 0) return null;
  return (
    <details class="dp-section" open={props.open}>
      <summary>
        <span class={`dp-dot dp-${props.kind}`} />
        {props.title}
        <span class="dp-count">{props.rows.length}</span>
        {props.hint && <span class="dp-hint">{props.hint}</span>}
      </summary>
      <ul class="dp-list">
        {props.rows.map((r) => (
          <AppLine key={r.package} row={r} deviceId={props.deviceId} />
        ))}
      </ul>
    </details>
  );
}

export function DeclaroidPanel({ deviceId, deviceLabel, online }: Props): JSX.Element {
  const [apps, setApps] = useState<Record<string, AppRow>>({});
  const [modules, setModules] = useState<Record<string, ModuleRow>>({});
  const [grants, setGrants] = useState<Record<string, GrantRow>>({});
  const [phase, setPhase] = useState<Phase>("idle");
  const [full, setFull] = useState(false);
  const [confirm, setConfirm] = useState<Confirm>(null);
  const [logOpen, setLogOpen] = useState(false);
  const [log, setLog] = useState("");
  const [textMode, setTextMode] = useState(false);
  const [planned, setPlanned] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const abortRef = useRef<AbortController | null>(null);
  const logRef = useRef<HTMLPreElement | null>(null);

  const id = encodeURIComponent(deviceId);
  const busy = phase !== "idle";

  const appendLog = (text: string) => setLog((prev) => prev + text + "\n");

  const onEvent = (ev: Ev) => {
    switch (ev.event) {
      case "app":
        if (ev.package) setApps((prev) => ({ ...prev, [ev.package]: { ...prev[ev.package], ...toRow(ev) } }));
        break;
      case "module":
        if (ev.id)
          setModules((prev) => ({
            ...prev,
            [ev.id]: {
              id: String(ev.id),
              name: ev.name ? String(ev.name) : String(ev.id),
              version: ev.version ? String(ev.version) : "",
              enabled: ev.enabled ?? null,
              state: ev.state ?? "",
            },
          }));
        break;
      case "grant":
        if (ev.package)
          setGrants((prev) => ({
            ...prev,
            [ev.package]: { package: String(ev.package), uid: ev.uid ?? null, state: ev.state ?? "" },
          }));
        break;
      case "step":
        if (ev.package && ev.status) {
          const step = ev.status as AppRow["step"];
          setApps((prev) => {
            const cur: AppRow = prev[ev.package] ?? {
              package: String(ev.package),
              label: ev.label ? String(ev.label) : String(ev.package),
              source: "",
              status: "",
              action: ev.phase === "uninstall" ? "remove" : "install",
              installed: false,
              current: null,
              wanted: null,
            };
            return { ...prev, [ev.package]: { ...cur, step } };
          });
          if (ev.status === "error") appendLog(`ERR ${ev.label ?? ev.package}: ${ev.message || "failed"}`);
        }
        break;
      case "log": {
        const tag = ev.level === "error" ? "ERR" : ev.level === "warn" ? "WRN" : "INF";
        appendLog(`${tag} ${ev.message ?? ""}`);
        break;
      }
      default:
        break;
    }
  };

  /** One declaroid SSE run. Resolves true if it exited with status 0. */
  const stream = async (url: string, method: string, signal: AbortSignal): Promise<boolean> => {
    let ok = true;
    const res = await fetch(url, { method, signal });
    await readSse(res, signal, (payload) => {
      if (payload.startsWith("__MODE__:")) {
        if (payload === "__MODE__:text") setTextMode(true);
        return;
      }
      if (payload.startsWith("__EXIT__:")) {
        const code = payload.slice(9);
        if (code !== "0") ok = false;
        appendLog(`[exit ${code}]`);
        return;
      }
      if (payload.startsWith("__ERROR__:")) {
        ok = false;
        appendLog(payload.slice(10));
        return;
      }
      if (payload.startsWith("{")) {
        try {
          onEvent(JSON.parse(payload) as Ev);
          return;
        } catch {
          /* not an event: fall through to the raw log */
        }
      }
      appendLog(payload);
    });
    return ok;
  };

  const begin = (next: Phase): AbortSignal => {
    abortRef.current?.abort();
    const ctl = new AbortController();
    abortRef.current = ctl;
    setPhase(next);
    setError(null);
    return ctl.signal;
  };

  const refreshPlan = async (keepLog = false) => {
    const signal = begin("planning");
    if (!keepLog) setLog("");
    setTextMode(false);
    setApps({});
    setModules({});
    setGrants({});
    try {
      const q = `json=true&full=${full}`;
      await Promise.all([
        stream(`/api/devices/${id}/declaroid/diff?${q}`, "GET", signal),
        stream(`/api/devices/${id}/declaroid/modules?json=true`, "GET", signal),
      ]);
      setPlanned(true);
    } catch (err) {
      if (!signal.aborted) setError(String(err instanceof Error ? err.message : err));
    } finally {
      if (!signal.aborted) setPhase("idle");
    }
  };

  const applyNow = async (enforce: boolean) => {
    setConfirm(null);
    const signal = begin("applying");
    setLog("");
    setLogOpen(true);
    setTextMode(false);
    // Rows keep their diff state; steps then update them live.
    setApps((prev) =>
      Object.fromEntries(Object.entries(prev).map(([k, r]) => [k, { ...r, step: undefined }])),
    );
    let ok = false;
    try {
      ok = await stream(`/api/devices/${id}/declaroid/apply?enforce=${enforce}&json=true`, "POST", signal);
    } catch (err) {
      if (!signal.aborted) setError(String(err instanceof Error ? err.message : err));
    }
    if (signal.aborted) return;
    setPhase("idle");
    if (!ok) setError("declaroid apply reported errors, see the log");
    else await refreshPlan(true);
  };

  // Plan on first view and whenever the device changes (the parent keys us).
  useEffect(() => {
    if (online) void refreshPlan();
    return () => abortRef.current?.abort();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [deviceId]);

  useEffect(() => {
    const el = logRef.current;
    if (el && logOpen) el.scrollTop = el.scrollHeight;
  }, [log, logOpen]);

  const groups = useMemo(() => {
    const rows = Object.values(apps).sort((a, b) => a.label.localeCompare(b.label, undefined, { sensitivity: "base" }));
    return {
      install: rows.filter((r) => r.action === "install"),
      update: rows.filter((r) => r.action === "update"),
      remove: rows.filter((r) => r.action === "remove"),
      extra: rows.filter((r) => r.action === "extra"),
      keep: rows.filter((r) => r.action === "keep"),
      failed: rows.filter((r) => r.step === "error").length,
      total: rows.length,
    };
  }, [apps]);

  const moduleRows = useMemo(
    () => Object.values(modules).sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" })),
    [modules],
  );
  const grantRows = useMemo(
    () => Object.values(grants).sort((a, b) => a.package.localeCompare(b.package)),
    [grants],
  );

  const pending = groups.install.length + groups.update.length + groups.remove.length;
  const moduleDrift = moduleRows.filter((m) => m.state !== "installed").length;
  const hasRows = groups.total > 0 || moduleRows.length > 0;

  return (
    <div class="dp">
      <div class="dp-toolbar">
        <button class="btn" disabled={busy || !online} onClick={() => void refreshPlan()}>
          {phase === "planning" ? <span class="dp-spin" /> : null}
          Refresh plan
        </button>
        <label class="dp-check">
          <input type="checkbox" checked={full} disabled={busy} onChange={(e) => setFull(e.currentTarget.checked)} />
          <span>Include other apps</span>
        </label>
        <span class="dp-spacer" />
        <button class="btn primary" disabled={busy || !online} onClick={() => setConfirm("apply")}>
          {phase === "applying" ? <span class="dp-spin" /> : null}
          Apply{pending > 0 ? ` (${pending})` : ""}
        </button>
        <button class="btn dp-danger-btn" disabled={busy || !online} onClick={() => setConfirm("enforce")}>
          Apply with enforce
        </button>
      </div>

      <div class="dp-chips">
        <span class="dp-chip dp-install">Install <b>{groups.install.length}</b></span>
        <span class="dp-chip dp-update">Update <b>{groups.update.length}</b></span>
        <span class="dp-chip dp-remove">Remove <b>{groups.remove.length}</b></span>
        {groups.extra.length > 0 && <span class="dp-chip dp-extra">Extra <b>{groups.extra.length}</b></span>}
        <span class="dp-chip dp-keep">Unchanged <b>{groups.keep.length}</b></span>
        {groups.failed > 0 && <span class="dp-chip dp-remove">Failed <b>{groups.failed}</b></span>}
        {moduleRows.length > 0 && (
          <span class={`dp-chip ${moduleDrift > 0 ? "dp-extra" : "dp-keep"}`}>
            Modules <b>{moduleRows.length}</b>
          </span>
        )}
        {busy && <span class="dp-chip dp-running"><span class="dp-spin" /> {phase === "applying" ? "Applying" : "Planning"} {deviceLabel}</span>}
      </div>

      {error && <div class="dp-error">{error}</div>}
      {textMode && (
        <div class="dp-note">
          The installed declaroid has no structured output yet; showing its plain log instead. Update declaroid for the
          native view.
        </div>
      )}
      {!online && <div class="dp-note">This device is offline.</div>}

      <div class="dp-body">
        {!hasRows && !busy && planned && !textMode && <div class="dp-empty">Nothing to show: the device matches its config.</div>}
        {!hasRows && !busy && !planned && online && <div class="dp-empty">No plan yet. Press Refresh plan.</div>}

        <Section title="To install" kind="install" rows={groups.install} deviceId={deviceId} open />
        <Section title="To update" kind="update" rows={groups.update} deviceId={deviceId} open />
        <Section title="To remove" kind="remove" rows={groups.remove} deviceId={deviceId} open />
        <Section
          title="Not in the config"
          kind="extra"
          rows={groups.extra}
          deviceId={deviceId}
          hint="removed by Apply with enforce"
        />
        <Section title="Unchanged" kind="keep" rows={groups.keep} deviceId={deviceId} open={pending === 0 && groups.total < 12} />

        {moduleRows.length > 0 && (
          <details class="dp-section" open={moduleDrift > 0}>
            <summary>
              <span class="dp-dot dp-update" />
              Root modules<span class="dp-count">{moduleRows.length}</span>
            </summary>
            <ul class="dp-list">
              {moduleRows.map((m) => (
                <li key={m.id} class={`dp-row${m.state === "installed" ? " dp-muted" : ""}`}>
                  <div class="dp-icon dp-icon-ph" aria-hidden="true">
                    M
                  </div>
                  <div class="dp-main">
                    <div class="dp-name">{m.name}</div>
                    <div class="dp-sub">
                      <span class="dp-pkg">{m.id}</span>
                    </div>
                  </div>
                  <div class="dp-ver">{m.version}</div>
                  {m.state === "missing" && <Badge kind="install">missing</Badge>}
                  {m.state === "extra" && <Badge kind="extra">extra</Badge>}
                  {m.enabled != null && (
                    <span class={`dp-toggle${m.enabled ? " on" : ""}`} title={m.enabled ? "enabled" : "disabled"}>
                      <i />
                    </span>
                  )}
                </li>
              ))}
            </ul>
          </details>
        )}

        {grantRows.length > 0 && (
          <details class="dp-section" open={grantRows.some((g) => g.state !== "granted")}>
            <summary>
              <span class="dp-dot dp-keep" />
              Root grants<span class="dp-count">{grantRows.length}</span>
            </summary>
            <ul class="dp-list">
              {grantRows.map((g) => (
                <li key={g.package} class={`dp-row${g.state === "granted" ? " dp-muted" : ""}`}>
                  <div class="dp-icon dp-icon-ph" aria-hidden="true">
                    #
                  </div>
                  <div class="dp-main">
                    <div class="dp-name">{g.package}</div>
                    {g.uid != null && <div class="dp-sub">uid {g.uid}</div>}
                  </div>
                  <Badge kind={g.state === "granted" ? "keep" : g.state === "missing" ? "install" : "extra"}>
                    {g.state}
                  </Badge>
                </li>
              ))}
            </ul>
          </details>
        )}
      </div>

      <details class="dp-log" open={logOpen} onToggle={(e) => setLogOpen((e.currentTarget as HTMLDetailsElement).open)}>
        <summary>Log</summary>
        <pre class="term-box dp-logbox" ref={logRef}>
          {log ? <AnsiText text={log} /> : "No output yet."}
        </pre>
      </details>

      {confirm && (
        <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && setConfirm(null)}>
          <div class="modal-card">
            <div class="modal-header">
              <h2>{confirm === "enforce" ? "Apply with enforce?" : "Apply declaroid config?"}</h2>
            </div>
            <div class="modal-msg">
              {confirm === "enforce" ? (
                <>
                  This installs everything that is missing on <b>{deviceLabel}</b> and also{" "}
                  <b>uninstalls every app that is not in the config</b>
                  {groups.extra.length > 0 ? ` (${groups.extra.length} found by the last plan)` : ""}. That cannot be
                  undone.
                </>
              ) : (
                <>
                  This installs {pending > 0 ? `${pending} pending change(s)` : "what is missing"} on <b>{deviceLabel}</b>{" "}
                  and converges its configured state.
                </>
              )}
            </div>
            <div class="dp-dialog-actions">
              <button class="btn" onClick={() => setConfirm(null)}>
                Cancel
              </button>
              <button
                class={confirm === "enforce" ? "btn dp-danger-btn" : "btn primary"}
                onClick={() => void applyNow(confirm === "enforce")}
              >
                {confirm === "enforce" ? "Apply and remove extras" : "Apply"}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
