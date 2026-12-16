import { useEffect, useRef, useState } from "preact/hooks";
import { done, toast, withToast } from "../toast";
import { currentSubscription, ensureSubscription, pushCall, pushSupported, saveSubscription } from "../push";
import { ConnectForm } from "./ConnectForm";
import "./AddDevice.css";

export interface ScanFound {
  ip: string;
  port: number;
  sources: string[];
  state: "connectable" | "needs_pairing" | "needs_authorization";
  name?: string | null;
  model?: string | null;
  device?: string | null;
  product?: string | null;
  serial?: string | null;
  tls?: boolean;
  first_seen: number;
  last_seen: number;
  status: "new" | "known" | "dismissed";
  /** The id of the device it is, when known. */
  device_id?: string | null;
}

export interface ScanHost {
  host: string;
  local: boolean;
  online: boolean;
  scanned_at: number | null;
  scanning: boolean;
  results: ScanFound[];
}

export interface ScanOverview {
  enabled: boolean;
  hosts: ScanHost[];
  new: number;
}

interface Progress {
  phase: string;
  done: number;
  total: number;
  found: number;
}

interface Props {
  onClose: () => void;
  /** Fresh results (the count for the badge). */
  onOverview: (o: ScanOverview) => void;
}

const SVG = {
  fill: "none",
  stroke: "currentColor",
  "stroke-width": 2,
  "stroke-linecap": "round" as const,
  "stroke-linejoin": "round" as const,
};

const ICONS = {
  scan: (
    <>
      <circle cx="12" cy="12" r="9" />
      <circle cx="12" cy="12" r="4.5" />
      <path d="M12 12 18 6" />
    </>
  ),
  connect: <path d="M5 12.55a11 11 0 0 1 14 0M8.5 16a6 6 0 0 1 7 0M12 20h.01" />,
  pair: <path d="M10 13a5 5 0 0 0 7.5.5l3-3a5 5 0 0 0-7-7l-1.7 1.7M14 11a5 5 0 0 0-7.5-.5l-3 3a5 5 0 0 0 7 7l1.7-1.7" />,
  hide: (
    <>
      <path d="M3 3l18 18" />
      <path d="M10.6 5.1A10 10 0 0 1 12 5c6 0 9.5 7 9.5 7a16 16 0 0 1-3.2 4M6.5 6.5A16 16 0 0 0 2.5 12S6 19 12 19a9.7 9.7 0 0 0 4-.9" />
    </>
  ),
  show: (
    <>
      <path d="M2.5 12S6 5 12 5s9.5 7 9.5 7-3.5 7-9.5 7-9.5-7-9.5-7z" />
      <circle cx="12" cy="12" r="3" />
    </>
  ),
  copy: (
    <>
      <rect x="9" y="9" width="11" height="11" rx="2" />
      <path d="M5 15V6a2 2 0 0 1 2-2h9" />
    </>
  ),
  close: <path d="M18 6 6 18M6 6l12 12" />,
  plus: <path d="M12 5v14M5 12h14" />,
};

function Icon({ name, size = 15 }: { name: keyof typeof ICONS; size?: number }) {
  return (
    <svg {...SVG} width={size} height={size} viewBox="0 0 24 24" aria-hidden="true">
      {ICONS[name]}
    </svg>
  );
}

const STATE_TEXT: Record<ScanFound["state"], string> = {
  connectable: "connectable",
  needs_pairing: "needs pairing",
  needs_authorization: "needs authorization",
};

const SOURCE_TEXT: Record<string, string> = {
  mdns_connect: "mDNS",
  mdns_pairing: "mDNS pairing",
  mdns_adb: "mDNS",
  probe: "probe",
};

/** "just now", "5m ago", ... */
export function ago(unix: number, now = Date.now() / 1000): string {
  const s = Math.max(0, now - unix);
  if (s < 45) return "just now";
  if (s < 3600) return `${Math.max(1, Math.round(s / 60))}m ago`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
  return `${Math.floor(s / 86400)}d ago`;
}

const target = (r: ScanFound) => `${r.ip}:${r.port}`;
const title = (r: ScanFound) => r.model || r.name || r.product || r.device || "unknown device";

/** A name usable as a Nix attribute (mirrors `suggest_device_id` on the server). */
export function suggestId(text: string): string {
  const id = text
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]/g, "-")
    .split("-")
    .filter(Boolean)
    .join("-");
  return id || "device";
}

export function nixSnippet(r: ScanFound): string {
  return `devices.${r.device_id || suggestId(title(r))}.connect = [ "${target(r)}" ];`;
}

const errorOf = async (res: Response) => {
  const data = (await res.json().catch(() => ({}))) as { error?: string; message?: string };
  return data.error || data.message || `HTTP ${res.status}`;
};

/** Read the server-sent events of a response body. */
async function readEvents(res: Response, on: (event: string, data: string) => void) {
  const reader = res.body?.getReader();
  if (!reader) return;
  const dec = new TextDecoder();
  let buf = "";
  let event = "message";
  let data: string[] = [];
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    buf += dec.decode(value, { stream: true });
    let nl: number;
    while ((nl = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, nl).replace(/\r$/, "");
      buf = buf.slice(nl + 1);
      if (line === "") {
        if (data.length) on(event, data.join("\n"));
        event = "message";
        data = [];
      } else if (line.startsWith("event:")) {
        event = line.slice(6).trim();
      } else if (line.startsWith("data:")) {
        data.push(line.slice(5).replace(/^ /, ""));
      }
    }
  }
}

/** Scan the network and connect or pair by hand: the one place to add a device. */
export function AddDevice({ onClose, onOverview }: Props) {
  const [overview, setOverview] = useState<ScanOverview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [host, setHost] = useState<string | null>(null);
  const [progress, setProgress] = useState<Progress | null>(null);
  const [showDismissed, setShowDismissed] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const abort = useRef<AbortController | null>(null);
  const scanHeading = useRef<HTMLHeadingElement>(null);
  const autoScanned = useRef(false);
  // Set when a scan result's Pair was clicked: prefills (and remounts) the manual form.
  const [pairing, setPairing] = useState<{ target: string; server: string | null; n: number } | null>(null);
  // Whether this browser gets a notification when a background scan finds a new device.
  const [notify, setNotify] = useState<boolean | null>(null);

  const apply = (o: ScanOverview) => {
    setOverview(o);
    onOverview(o);
    setHost((h) => (h && o.hosts.some((x) => x.host === h) ? h : (o.hosts[0]?.host ?? null)));
  };

  const load = async () => {
    try {
      const res = await fetch("/api/scan");
      if (!res.ok) throw new Error(await errorOf(res));
      apply((await res.json()) as ScanOverview);
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  useEffect(() => {
    if (pushSupported()) {
      void currentSubscription()
        .then((sub) => (sub ? pushCall("status", "@scan", sub.endpoint) : null))
        .then((res) => (res ? res.json() : null))
        .then((st) => setNotify(Boolean(st?.subscribed)))
        .catch(() => setNotify(false));
    }
    void load();
    return () => abort.current?.abort();
  }, []);

  useEffect(() => {
    scanHeading.current?.focus();
  }, []);

  const current = overview?.hosts.find((h) => h.host === host) ?? null;
  const hostArg = current && !current.local ? current.host : null;
  const rows = (current?.results ?? []).filter((r) => showDismissed || r.status !== "dismissed");

  const scan = async () => {
    if (!current || progress) return;
    const ctl = new AbortController();
    abort.current = ctl;
    setProgress({ phase: "mdns", done: 0, total: 0, found: 0 });
    const toastId = toast(`Scanning from ${current.host}…`, "busy");
    let summary: string | null = null;
    let failure: string | null = null;
    try {
      const res = await fetch("/api/scan", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ host: hostArg }),
        signal: ctl.signal,
      });
      if (!res.ok) throw new Error(await errorOf(res));
      await readEvents(res, (event, data) => {
        const v = JSON.parse(data);
        if (event === "progress") setProgress(v as Progress);
        else if (event === "error") failure = v.error ?? "scan failed";
        else if (event === "result") {
          summary = `${v.results.length} on ${v.host}, ${v.new} new`;
          for (const p of v.problems ?? []) toast(p, "info");
        }
      });
      if (failure) throw new Error(failure);
    } catch (err) {
      if (!ctl.signal.aborted) failure = err instanceof Error ? err.message : String(err);
    } finally {
      setProgress(null);
    }
    if (ctl.signal.aborted) {
      done(toastId, true, "Scan stopped");
      return;
    }
    done(toastId, !failure, failure ?? `Scan done: ${summary ?? "no results"}`);
    await load();
  };

  // Nothing to show yet: look right away instead of presenting an empty list.
  useEffect(() => {
    if (autoScanned.current || !overview?.enabled || !current) return;
    autoScanned.current = true;
    if (current.online && !current.scanning && !current.scanned_at && current.results.length === 0) {
      void scan();
    }
  }, [overview]);

  const act = async (r: ScanFound, what: "connect" | "dismiss" | "restore") => {
    setBusy(target(r));
    const body = JSON.stringify({
      host: hostArg,
      target: target(r),
      undo: what === "restore",
    });
    const path = what === "connect" ? "/api/scan/connect" : "/api/scan/dismiss";
    const label =
      what === "connect"
        ? { busy: `Connecting ${target(r)}…`, ok: `Connected ${target(r)}` }
        : what === "dismiss"
          ? { busy: `Dismissing ${target(r)}…`, ok: `Dismissed ${target(r)}` }
          : { busy: `Restoring ${target(r)}…`, ok: `Restored ${target(r)}` };
    await withToast(
      label.busy,
      async () => {
        const res = await fetch(path, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body,
        });
        if (!res.ok) throw new Error(await errorOf(res));
        return (await res.json().catch(() => ({}))) as { message?: string };
      },
      (d) => ({ ok: true, text: what === "connect" && d.message ? d.message : label.ok }),
    );
    setBusy(null);
    await load();
  };

  const toggleNotify = async (on: boolean) => {
    await withToast(
      on ? "Turning on notifications…" : "Turning off notifications…",
      async () => {
        if (on) {
          await saveSubscription("@scan", await ensureSubscription(), { all: true });
        } else {
          const sub = await currentSubscription();
          if (sub) await pushCall("unsubscribe", "@scan", sub.endpoint);
        }
        setNotify(on);
      },
      () => ({ ok: true, text: on ? "You will hear about new devices" : "Notifications for new devices are off" }),
    );
  };

  const copy = async (r: ScanFound) => {
    const text = nixSnippet(r);
    try {
      await navigator.clipboard.writeText(text);
      toast("Copied the Nix snippet", "ok");
    } catch {
      toast("Cannot copy here: " + text, "err");
    }
  };

  const phase = progress
    ? progress.phase === "remote"
      ? "Waiting for the node"
      : progress.phase === "mdns"
        ? "Browsing mDNS"
        : `Probing ${progress.done}/${progress.total}`
    : null;

  return (
    <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && onClose()}>
      <div class="modal-card scan-card" role="dialog" aria-label="Add device">
        <div class="modal-header">
          <h2 class="scan-title">
            <Icon name="plus" size={18} />
            Add device
          </h2>
          <button class="btn icon-only" aria-label="Close" title="Close" onClick={onClose}>
            <Icon name="close" />
          </button>
        </div>

        <h3 class="add-section" tabIndex={-1} ref={scanHeading}>
          Scan network
        </h3>
        {error && <div class="modal-msg err">{error}</div>}
        {overview && !overview.enabled && (
          <div class="modal-msg">Scanning is disabled (scan.enable).</div>
        )}

        {overview && overview.enabled && (
          <>
            <div class="scan-bar">
              <div class="segmented scan-hosts" role="tablist" aria-label="Scan from">
                {overview.hosts.map((h) => {
                  const fresh = h.results.filter((r) => r.status === "new").length;
                  return (
                    <button
                      key={h.host}
                      role="tab"
                      class={h.host === host ? "seg-btn active" : "seg-btn"}
                      disabled={!h.online || !!progress}
                      title={h.online ? `Scan from ${h.host}` : `${h.host} is offline`}
                      onClick={() => setHost(h.host)}
                    >
                      {h.host}
                      {fresh > 0 && <span class="scan-count">{fresh}</span>}
                    </button>
                  );
                })}
              </div>
              <button class="btn primary scan-go" disabled={!current || !!progress} onClick={() => void scan()}>
                <Icon name="scan" />
                {progress ? "Scanning…" : "Scan"}
              </button>
            </div>

            {progress && (
              <div class="scan-progress">
                <div class="scan-progress-track">
                  <div
                    class={progress.total ? "scan-progress-fill" : "scan-progress-fill indeterminate"}
                    style={progress.total ? { width: `${Math.round((progress.done / progress.total) * 100)}%` } : undefined}
                  />
                </div>
                <span>
                  {phase} · {progress.found} found
                </span>
              </div>
            )}

            {notify !== null && (
              <label class="scan-switch-row">
                <span>Notify me about new devices</span>
                <span class="switch">
                  <input
                    type="checkbox"
                    checked={notify}
                    onChange={(e) => void toggleNotify(e.currentTarget.checked)}
                  />
                  <span class="switch-track" />
                </span>
              </label>
            )}

            <label class="scan-switch-row">
              <span>Show dismissed</span>
              <span class="switch">
                <input
                  type="checkbox"
                  checked={showDismissed}
                  onChange={(e) => setShowDismissed(e.currentTarget.checked)}
                />
                <span class="switch-track" />
              </span>
            </label>

            {current && !progress && (
              <div class="scan-meta">
                {current.scanned_at ? `Scanned ${ago(current.scanned_at)}` : "Not scanned yet"} · {current.results.length}{" "}
                results
              </div>
            )}

            {rows.length === 0 ? (
              <div class="scan-empty">
                <strong>No ADB devices found</strong>
                <span>Press Scan to look on {current?.host ?? "this host"}'s networks.</span>
              </div>
            ) : (
              <div class="scan-table-wrap">
                <table class="scan-table">
                  <thead>
                    <tr>
                      <th>Address</th>
                      <th>Device</th>
                      <th>Source</th>
                      <th>State</th>
                      <th />
                    </tr>
                  </thead>
                  <tbody>
                    {rows.map((r) => (
                      <tr key={target(r)} class={`scan-row ${r.status}`}>
                        <td class="scan-addr">{target(r)}</td>
                        <td>
                          {title(r)}
                          {r.status === "known" && <span class="scan-tag known">known: {r.device_id}</span>}
                          {r.status === "new" && <span class="scan-tag new">new</span>}
                          {r.status === "dismissed" && <span class="scan-tag">dismissed</span>}
                        </td>
                        <td class="scan-src">{[...new Set(r.sources.map((s) => SOURCE_TEXT[s] ?? s))].join(" + ")}</td>
                        <td class={`scan-state ${r.state}`}>{STATE_TEXT[r.state]}</td>
                        <td class="scan-actions">
                          {r.state === "connectable" && (
                            <button
                              class="btn scan-act"
                              title="adb connect"
                              disabled={busy === target(r)}
                              onClick={() => void act(r, "connect")}
                            >
                              <Icon name="connect" />
                              Connect
                            </button>
                          )}
                          {r.state !== "connectable" && (
                            <button
                              class="btn scan-act"
                              title="Pair with a code"
                              onClick={() => setPairing({ target: target(r), server: hostArg, n: (pairing?.n ?? 0) + 1 })}
                            >
                              <Icon name="pair" />
                              Pair
                            </button>
                          )}
                          <button class="btn icon-only" title="Copy the Nix snippet" aria-label="Copy the Nix snippet" onClick={() => void copy(r)}>
                            <Icon name="copy" />
                          </button>
                          {r.status === "dismissed" ? (
                            <button
                              class="btn icon-only"
                              title="Restore"
                              aria-label="Restore"
                              disabled={busy === target(r)}
                              onClick={() => void act(r, "restore")}
                            >
                              <Icon name="show" />
                            </button>
                          ) : (
                            <button
                              class="btn icon-only"
                              title="Dismiss"
                              aria-label="Dismiss"
                              disabled={busy === target(r)}
                              onClick={() => void act(r, "dismiss")}
                            >
                              <Icon name="hide" />
                            </button>
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </>
        )}

        <h3 class="add-section">Connect or pair manually</h3>
        {pairing?.server && <div class="scan-meta">Through node {pairing.server}</div>}
        <ConnectForm
          key={pairing?.n ?? 0}
          initialMode={pairing ? "code" : undefined}
          initialTarget={pairing?.target}
          server={pairing?.server}
        />
      </div>
    </div>
  );
}
