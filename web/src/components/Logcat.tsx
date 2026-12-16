import { isLite, policy } from "../connection";
import { createPortal } from "preact/compat";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import type { JSX } from "preact";
import { portalRoot } from "../portal";
import { toast, withToast } from "../toast";
import {
  BUFFERS,
  LEVELS,
  LEVEL_NAMES,
  type Level,
  type LogEntry,
  type LogSettings,
  activeFilters,
  buildQuery,
  entryText,
  errorText,
  loadSettings,
  matchRanges,
  readSse,
  regexError,
  rowAt,
  rowLines,
  saveSettings,
  serverKey,
  tagHue,
  timeOf,
} from "../logcat";
import "./Logcat.css";

interface Props {
  deviceId: string;
  deviceLabel: string;
  online: boolean;
}

interface AppInfo {
  package: string;
  label: string;
  has_icon: boolean;
}

/** Row height of one text line, px (see `.lc-row` in Logcat.css). */
const LH = 18;
/** Entries dropped from the top when the browser holds too many (`logcatMaxRows` in connection.ts). */
const TRIM_BY = 4000;

const ICONS = {
  pause: "M9 5v14 M15 5v14",
  play: "M7 4l13 8-13 8z",
  clear: "M3 6h18 M8 6V4h8v2 M6 6l1 14h10l1-14",
  broom: "M4 20l7-7 M13 5l6 6-5 5-6-6z M9 15l-4 4",
  copy: "M8 8h12v12H8z M4 16V4h12",
  download: "M12 4v11 M7 11l5 5 5-5 M5 20h14",
  filter: "M3 5h18l-7 8v6l-4-2v-4z",
  apps: "M4 4h6v6H4z M14 4h6v6h-6z M4 14h6v6H4z M14 14h6v6h-6z",
  android: "M6 10h12v8a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2z M8 6l-2-3 M16 6l2-3 M7 10a5 5 0 0 1 10 0 M10 13h.01 M14 13h.01",
  bug: "M8 8h8v8a4 4 0 0 1-8 0z M9 5l1.5 2 M15 5l-1.5 2 M4 10l4 1 M20 10l-4 1 M4 17l4-1 M20 17l-4-1 M12 12v8",
  wrap: "M3 6h18 M3 12h15a3 3 0 0 1 0 6h-4 M16 15l-2 3 2 3 M3 18h6",
  search: "M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14z M21 21l-5-5",
  regex: "M5 18h.01 M12 4v9 M8 6l8 5 M16 6l-8 5",
  check: "M20 6 9 17l-5-5",
  down: "M12 5v14 M6 13l6 6 6-6",
  clock: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z M12 7v5l3 2",
  layers: "M12 3l9 5-9 5-9-5z M3 13l9 5 9-5",
  tag: "M3 12V4h8l10 10-8 8z M7.5 8h.01",
  eye: "M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12z M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6z",
  target: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8z",
  reconnect: "M3 12a9 9 0 1 0 3-6.7L3 8 M3 3v5h5",
  close: "M6 6l12 12 M18 6L6 18",
} as const;

function Ico({ name, size = 15 }: { name: keyof typeof ICONS; size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <path d={ICONS[name]} />
    </svg>
  );
}

function Toggle({ on, label, icon, title, onChange }: {
  on: boolean;
  label: string;
  icon: keyof typeof ICONS;
  title?: string;
  onChange: (v: boolean) => void;
}) {
  return (
    <button class="btn lc-toggle" role="switch" aria-checked={on} title={title} onClick={() => onChange(!on)}>
      <Ico name={icon} />
      <span>{label}</span>
      <span class={on ? "mswitch on" : "mswitch"} aria-hidden="true">
        <span class="mswitch-thumb" />
      </span>
    </button>
  );
}

/** Highlights the search matches inside `text`. */
function Highlighted({ text, search, regex }: { text: string; search: string; regex: boolean }) {
  const ranges = search ? matchRanges(text, search, regex) : [];
  if (!ranges.length) return <>{text}</>;
  const out: JSX.Element[] = [];
  let at = 0;
  ranges.forEach(([a, b], i) => {
    if (a < at) return;
    if (a > at) out.push(<>{text.slice(at, a)}</>);
    out.push(<mark class="lc-hit" key={i}>{text.slice(a, b)}</mark>);
    at = b;
  });
  if (at < text.length) out.push(<>{text.slice(at)}</>);
  return <>{out}</>;
}

/** What the view keeps: entries with the geometry of the virtual list. */
interface Store {
  rows: LogEntry[];
  lines: number[];
  /** `offs[i]` is the top of row i, `offs[rows.length]` the total height. */
  offs: number[];
  wrap: boolean;
  cols: number;
}

function relayout(st: Store) {
  st.lines = st.rows.map((e) => rowLines(e, st.wrap, st.cols));
  st.offs = [0];
  for (const n of st.lines) st.offs.push(st.offs[st.offs.length - 1] + n * LH);
}

function appendRows(st: Store, batch: LogEntry[]) {
  for (const e of batch) {
    const n = rowLines(e, st.wrap, st.cols);
    st.rows.push(e);
    st.lines.push(n);
    st.offs.push(st.offs[st.offs.length - 1] + n * LH);
  }
}

type Gate = "open" | "ask";

export function Logcat({ deviceId, deviceLabel, online }: Props) {
  const [s, setS] = useState<LogSettings>(() => loadSettings(deviceId));
  const [applied, setApplied] = useState(() => serverKey(loadSettings(deviceId)));
  const [, bump] = useState(0);
  const [scrollTop, setScrollTop] = useState(0);
  const [paused, setPaused] = useState(false);
  const [stick, setStick] = useState(true);
  const [state, setState] = useState<"connecting" | "live" | "ended" | "error">("connecting");
  const [error, setError] = useState<string | null>(null);
  const [dropped, setDropped] = useState(0);
  const [rate, setRate] = useState(0);
  const [attempt, setAttempt] = useState(0);
  const [showFilters, setShowFilters] = useState(false);
  const [showApps, setShowApps] = useState(false);
  const [apps, setApps] = useState<AppInfo[]>([]);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [confirmClear, setConfirmClear] = useState(false);
  const [gate, setGate] = useState<Gate>("open");
  const [deviceTime, setDeviceTime] = useState("");

  const store = useRef<Store>({ rows: [], lines: [], offs: [0], wrap: s.wrap, cols: 120 });
  const pausedAt = useRef<number | null>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const received = useRef(0);
  const lastClicked = useRef<number | null>(null);
  const confirmKey = `adbhub.confirm.${deviceId}`;
  const appMap = useMemo(() => new Map(apps.map((a) => [a.package, a])), [apps]);

  const update = (patch: Partial<LogSettings>) => setS((old) => ({ ...old, ...patch }));

  // Remember the filters per device; apply the server-side ones after a pause in typing.
  useEffect(() => {
    saveSettings(deviceId, s);
    const key = serverKey(s);
    if (regexError(s)) return;
    const t = window.setTimeout(() => setApplied(key), 280);
    return () => window.clearTimeout(t);
  }, [deviceId, s]);

  // The apps, for the picker and the labels of the chips.
  useEffect(() => {
    if (!online) return;
    let live = true;
    fetch(`/api/devices/${encodeURIComponent(deviceId)}/apps`)
      .then((r) => (r.ok ? r.json() : []))
      .then((list: AppInfo[]) => live && setApps(list))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [deviceId, online]);

  const confirmed = () => sessionStorage.getItem(confirmKey) === "1";

  // The stream. A new filter, a reconnect or a confirmation starts it again.
  useEffect(() => {
    if (!online) return;
    const ctl = new AbortController();
    const st = store.current;
    st.rows = [];
    st.lines = [];
    st.offs = [0];
    pausedAt.current = paused ? 0 : null;
    setSelected(new Set());
    setDropped(0);
    setError(null);
    setState("connecting");
    bump((n) => n + 1);
    const params = new URLSearchParams(applied);
    if (confirmed()) params.set("confirmed", "1");
    (async () => {
      try {
        const res = await fetch(`/api/devices/${encodeURIComponent(deviceId)}/logcat?${params}`, {
          signal: ctl.signal,
          headers: { Accept: "text/event-stream" },
        });
        if (res.status === 409) {
          setGate("ask");
          return;
        }
        setGate("open");
        if (!res.ok) {
          setError(await errorText(res));
          setState("error");
          return;
        }
        for await (const ev of readSse(res)) {
          if (ev.event === "hello") {
            setState("live");
            try {
              setDeviceTime(JSON.parse(ev.data).device_time ?? "");
            } catch {
              // Not needed.
            }
          } else if (ev.event === "entries") {
            const batch = JSON.parse(ev.data) as LogEntry[];
            received.current += batch.length;
            appendRows(st, batch);
            const maxRows = policy(isLite()).logcatMaxRows;
            if (st.rows.length > maxRows) {
              const trim = Math.min(TRIM_BY, maxRows >> 2);
              st.rows.splice(0, trim);
              if (pausedAt.current !== null) pausedAt.current = Math.max(0, pausedAt.current - trim);
              relayout(st);
            }
            bump((n) => n + 1);
          } else if (ev.event === "dropped") {
            setDropped((d) => d + (JSON.parse(ev.data).n ?? 0));
          } else if (ev.event === "error") {
            setError(JSON.parse(ev.data).message ?? "logcat failed");
            setState("error");
          } else if (ev.event === "end") {
            setState("ended");
          }
        }
        if (!ctl.signal.aborted) {
          setState((cur) => (cur === "error" || cur === "ended" ? cur : "error"));
          setError((e) => e ?? "The stream ended");
        }
      } catch (err) {
        if (ctl.signal.aborted) return;
        setError(err instanceof Error ? err.message : String(err));
        setState("error");
      }
    })();
    return () => ctl.abort();
    // `paused` only seeds the freeze of a fresh stream; it must not restart one.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [deviceId, online, applied, attempt]);

  // Lines per second.
  useEffect(() => {
    const t = window.setInterval(() => {
      setRate(Math.round(received.current / 2));
      received.current = 0;
    }, 2000);
    return () => window.clearInterval(t);
  }, []);

  // Geometry: characters per line for wrapping.
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const measure = () => {
      const probe = document.createElement("span");
      probe.className = "lc-probe";
      probe.textContent = "0".repeat(20);
      el.appendChild(probe);
      const w = probe.getBoundingClientRect().width / 20 || 7.5;
      el.removeChild(probe);
      const cols = Math.max(20, Math.floor(((el.clientWidth - 28) / w) * 0.96));
      const st = store.current;
      if (cols !== st.cols || s.wrap !== st.wrap) {
        st.cols = cols;
        st.wrap = s.wrap;
        relayout(st);
        bump((n) => n + 1);
      }
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [s.wrap, online]);

  const st = store.current;
  const count = pausedAt.current === null ? st.rows.length : Math.min(pausedAt.current, st.rows.length);
  const total = st.offs[count] ?? 0;

  // Follow the newest line.
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el && stick && !paused) el.scrollTop = el.scrollHeight;
  });

  const onScroll = () => {
    const el = scroller.current;
    if (!el) return;
    setScrollTop(el.scrollTop);
    setStick(el.scrollTop + el.clientHeight >= el.scrollHeight - 6);
  };

  const jumpToLatest = () => {
    const el = scroller.current;
    if (el) el.scrollTop = el.scrollHeight;
    setStick(true);
  };

  const viewH = scroller.current?.clientHeight ?? 600;
  const first = Math.max(0, rowAt(st.offs, count, scrollTop) - 8);
  const last = Math.min(count, rowAt(st.offs, count, scrollTop + viewH) + 9);
  const visible: JSX.Element[] = [];
  for (let i = first; i < last; i++) {
    const e = st.rows[i];
    const top = st.offs[i];
    const height = st.lines[i] * LH;
    const info = e.pkg ? appMap.get(e.pkg) : undefined;
    const sel = selected.has(e.seq);
    visible.push(
      <div
        key={e.seq}
        class={`lc-row lc-l-${e.level}${e.crash ? " lc-crash" : ""}${sel ? " sel" : ""}${s.wrap ? " wrap" : ""}`}
        style={{ top: `${top}px`, height: `${height}px` }}
        onClick={(ev) => onRowClick(ev, i)}
      >
        <span class="lc-time">{timeOf(e.ts)}</span>
        <span class={`lc-badge lc-b-${e.level}`} title={LEVEL_NAMES[e.level]}>
          {e.level}
        </span>
        {e.pkg && (
          <span class="lc-pkg" title={e.pkg}>
            {info?.has_icon && (
              <img
                class="lc-pkg-icon"
                loading="lazy"
                alt=""
                src={`/api/devices/${encodeURIComponent(deviceId)}/apps/${encodeURIComponent(e.pkg)}/icon.png`}
              />
            )}
            {info?.label ?? e.pkg}
          </span>
        )}
        <span class="lc-tag" style={{ "--lc-hue": String(tagHue(e.tag)) } as JSX.CSSProperties}>
          {e.tag}
        </span>
        <span class="lc-sep">: </span>
        <span class="lc-msg">
          <Highlighted text={e.msg} search={s.text} regex={s.regex} />
        </span>
        <button
          class="lc-copy"
          title="Copy this line"
          aria-label="Copy this line"
          onClick={(ev) => {
            ev.stopPropagation();
            void copyText(entryText(e), "Line copied");
          }}
        >
          <Ico name="copy" size={13} />
        </button>
      </div>,
    );
  }

  const onRowClick = (ev: MouseEvent, i: number) => {
    // A text selection made with the mouse is not a row click.
    if (window.getSelection()?.toString()) return;
    const e = st.rows[i];
    setSelected((old) => {
      const next = new Set(old);
      if (ev.shiftKey && lastClicked.current !== null) {
        const [a, b] = [lastClicked.current, i].sort((x, y) => x - y);
        for (let k = a; k <= b; k++) next.add(st.rows[k].seq);
      } else if (next.has(e.seq)) next.delete(e.seq);
      else next.add(e.seq);
      return next;
    });
    lastClicked.current = i;
  };

  const copyText = async (text: string, ok: string) => {
    try {
      await navigator.clipboard.writeText(text);
      toast(ok, "ok");
    } catch {
      toast("Copy failed: the browser blocked clipboard access", "err");
    }
  };

  const copySelection = () => {
    const native = window.getSelection()?.toString();
    if (selected.size === 0 && native) {
      void copyText(native, "Selection copied");
      return;
    }
    const lines = st.rows.filter((e) => selected.has(e.seq)).map(entryText);
    if (!lines.length) {
      toast("Select lines first: click a line, shift-click for a range", "info");
      return;
    }
    void copyText(lines.join("\n"), `${lines.length} line${lines.length === 1 ? "" : "s"} copied`);
  };

  const togglePause = () => {
    if (paused) {
      pausedAt.current = null;
      setPaused(false);
      toast(`Resumed, ${st.rows.length - count} new lines`, "info");
    } else {
      pausedAt.current = st.rows.length;
      setPaused(true);
      toast("Paused: new lines keep arriving in the background", "info");
    }
  };

  const clearView = () => {
    st.rows = [];
    st.lines = [];
    st.offs = [0];
    if (pausedAt.current !== null) pausedAt.current = 0;
    setSelected(new Set());
    bump((n) => n + 1);
    toast("View cleared", "info");
  };

  const clearDevice = async () => {
    setConfirmClear(false);
    const ok = await withToast(
      "Clearing the device log…",
      async () => {
        const params = confirmed() ? "?confirmed=1" : "";
        const res = await fetch(`/api/devices/${encodeURIComponent(deviceId)}/logcat/clear${params}`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ buffer: s.buffers.join(",") }),
        });
        if (!res.ok) throw new Error(await errorText(res));
        return true;
      },
      () => ({ ok: true, text: "Device log cleared" }),
    );
    if (ok) clearView();
  };

  const download = () => {
    const params = buildQuery(s, confirmed() ? { confirmed: "1" } : {});
    const a = document.createElement("a");
    a.href = `/api/devices/${encodeURIComponent(deviceId)}/logcat/download?${params}`;
    a.download = `logcat-${deviceId}.txt`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    toast("Preparing the download…", "info");
  };

  const addFirstApp = (pkg: string) => {
    update({ apps: s.apps.includes(pkg) ? s.apps.filter((a) => a !== pkg) : [...s.apps, pkg] });
  };

  const pickForeground = async () => {
    const pkg = await withToast(
      "Looking up the foreground app…",
      async () => {
        const res = await fetch(`/api/devices/${encodeURIComponent(deviceId)}/logcat/foreground`);
        if (!res.ok) throw new Error(await errorText(res));
        return ((await res.json()) as { package: string | null }).package;
      },
      (p) => (p ? { ok: true, text: `Foreground app: ${appMap.get(p)?.label ?? p}` } : { ok: false, text: "No foreground app found" }),
    );
    if (pkg && !s.apps.includes(pkg)) update({ apps: [...s.apps, pkg] });
  };

  const reErr = regexError(s);
  const unseen = st.rows.length - count;
  const nFilters = activeFilters(s);

  if (!online) {
    return (
      <div class="lc-root">
        <div class="lc-empty">{deviceLabel} is offline: the log needs a connection.</div>
      </div>
    );
  }

  return (
    <div class="lc-root">
      <div class="lc-bar">
        <div class="lc-bar-row">
          <div class="menu-wrap lc-appwrap">
            <button
              class={s.apps.length ? "btn lc-appbtn active" : "btn lc-appbtn"}
              aria-haspopup="listbox"
              aria-expanded={showApps}
              title="Only these apps"
              onClick={() => setShowApps((v) => !v)}
            >
              <Ico name="apps" />
              <span>{s.apps.length === 0 ? "All apps" : s.apps.length === 1 ? (appMap.get(s.apps[0])?.label ?? s.apps[0]) : `${s.apps.length} apps`}</span>
            </button>
            {showApps && (
              <AppPicker
                deviceId={deviceId}
                apps={apps}
                chosen={s.apps}
                onToggle={addFirstApp}
                onClear={() => update({ apps: [] })}
                onForeground={() => void pickForeground()}
                onClose={() => setShowApps(false)}
              />
            )}
          </div>
          <div class="segmented lc-levels" role="group" aria-label="Minimum level">
            {LEVELS.map((l) => (
              <button
                key={l}
                class={`seg-btn lc-seg lc-b-${l}${s.level === l ? " active" : ""}`}
                title={`${LEVEL_NAMES[l]} and above`}
                aria-pressed={s.level === l}
                onClick={() => update({ level: l })}
              >
                {l}
              </button>
            ))}
          </div>
          <div class="lc-searchbox">
            <Ico name="search" size={14} />
            <input
              class={reErr ? "search-input lc-search invalid" : "search-input lc-search"}
              type="search"
              placeholder={s.regex ? "Regular expression…" : "Search the log…"}
              value={s.text}
              title={reErr ?? undefined}
              onInput={(e) => update({ text: (e.target as HTMLInputElement).value })}
            />
          </div>
          <Toggle on={s.regex} label="Regex" icon="regex" title="Treat the search as a regular expression" onChange={(v) => update({ regex: v })} />
          <Toggle on={s.crashes} label="Crashes only" icon="bug" title="Only crashes, ANRs and fatal signals" onChange={(v) => update({ crashes: v })} />
          <button
            class={nFilters ? "btn active" : "btn"}
            aria-expanded={showFilters}
            title="Tags, time range and buffers"
            onClick={() => setShowFilters((v) => !v)}
          >
            <Ico name="filter" />
            <span>Filters{nFilters ? ` · ${nFilters}` : ""}</span>
          </button>
        </div>

        {s.apps.length > 0 && (
          <div class="lc-chips">
            {s.apps.map((a) => {
              const info = appMap.get(a);
              return (
                <span class="lc-chip" key={a} title={a}>
                  {info?.has_icon ? (
                    <img class="lc-pkg-icon" alt="" src={`/api/devices/${encodeURIComponent(deviceId)}/apps/${encodeURIComponent(a)}/icon.png`} />
                  ) : (
                    <Ico name="android" size={13} />
                  )}
                  {info?.label ?? a}
                  <button aria-label={`Remove ${a}`} onClick={() => addFirstApp(a)}>
                    <Ico name="close" size={11} />
                  </button>
                </span>
              );
            })}
          </div>
        )}

        {showFilters && (
          <div class="lc-filters">
            <label class="lc-field">
              <span><Ico name="tag" size={13} /> Tags</span>
              <input class="search-input" placeholder="Activity*, Wifi" value={s.tags} onInput={(e) => update({ tags: (e.target as HTMLInputElement).value })} />
            </label>
            <label class="lc-field">
              <span><Ico name="eye" size={13} /> Hide tags</span>
              <input class="search-input" placeholder="chatty, *Noisy" value={s.excludeTags} onInput={(e) => update({ excludeTags: (e.target as HTMLInputElement).value })} />
            </label>
            <div class="lc-field wide">
              <span><Ico name="clock" size={13} /> Time range (device time)</span>
              <div class="lc-time-row">
                {[["5 min", "5m"], ["1 hour", "1h"], ["Today", "today"]].map(([label, v]) => (
                  <button key={v} class={s.since === v && !s.until ? "btn lc-chipbtn on" : "btn lc-chipbtn"} onClick={() => update({ since: v, until: "" })}>
                    {label}
                  </button>
                ))}
                <button class="btn lc-chipbtn" onClick={() => update({ since: "", until: "" })}>
                  All
                </button>
                <input class="search-input lc-dt" type="datetime-local" step="1" aria-label="Since" value={/^\d{4}-/.test(s.since) ? s.since : ""} onInput={(e) => update({ since: (e.target as HTMLInputElement).value })} />
                <span class="lc-dash">to</span>
                <input class="search-input lc-dt" type="datetime-local" step="1" aria-label="Until" value={/^\d{4}-/.test(s.until) ? s.until : ""} onInput={(e) => update({ until: (e.target as HTMLInputElement).value })} />
              </div>
            </div>
            <div class="lc-field wide">
              <span><Ico name="layers" size={13} /> Buffers</span>
              <div class="lc-time-row">
                {BUFFERS.map((b) => {
                  const on = s.buffers.includes(b);
                  return (
                    <button
                      key={b}
                      class={on ? "btn lc-chipbtn on" : "btn lc-chipbtn"}
                      aria-pressed={on}
                      onClick={() => {
                        const next = on ? s.buffers.filter((x) => x !== b) : [...s.buffers, b];
                        if (next.length) update({ buffers: BUFFERS.filter((x) => next.includes(x)) });
                      }}
                    >
                      {b}
                    </button>
                  );
                })}
              </div>
            </div>
          </div>
        )}

        <div class="lc-bar-row lc-actions">
          <button class="btn" onClick={togglePause} title={paused ? "Show the lines that arrived" : "Freeze the view, keep collecting"}>
            <Ico name={paused ? "play" : "pause"} />
            <span>{paused ? "Resume" : "Pause"}</span>
          </button>
          <button class="btn" onClick={clearView} title="Empty this view (the device keeps its log)">
            <Ico name="clear" />
            <span>Clear view</span>
          </button>
          <button class="btn" onClick={() => setConfirmClear(true)} title="Empty the device's log buffers">
            <Ico name="broom" />
            <span>Clear device log</span>
          </button>
          <button class="btn" onClick={copySelection} title="Copy the selected lines (click lines, shift-click for a range)">
            <Ico name="copy" />
            <span>{selected.size ? `Copy ${selected.size}` : "Copy selection"}</span>
          </button>
          <button class="btn" onClick={download} title="Download what the filters select, as a text file">
            <Ico name="download" />
            <span>Download</span>
          </button>
          <Toggle on={s.wrap} label="Wrap" icon="wrap" title="Wrap long lines" onChange={(v) => update({ wrap: v })} />
        </div>
      </div>

      <div class="lc-view">
        <div class="lc-scroll" ref={scroller} onScroll={onScroll}>
          <div class="lc-canvas" style={{ height: `${total}px` }}>
            {visible}
          </div>
        </div>
        {count === 0 && state === "live" && (
          <div class="lc-empty">{s.text || s.apps.length || s.level !== "V" || s.crashes ? "No lines match the filters (yet)." : "Waiting for log lines…"}</div>
        )}
        {state === "connecting" && gate === "open" && count === 0 && (
          <div class="lc-empty"><span class="stream-spinner small" /> Connecting…</div>
        )}
        {!stick && (
          <button class="lc-jump" onClick={jumpToLatest}>
            <Ico name="down" size={14} />
            <span>{paused && unseen > 0 ? `${unseen} new` : "Jump to latest"}</span>
          </button>
        )}
        {gate === "ask" && (
          <div class="stream-overlay">
            <div class="stream-overlay-card">
              <div class="stream-overlay-text">Connect to {deviceLabel}?</div>
              <div class="stream-overlay-actions">
                <button
                  class="btn primary stream-overlay-btn"
                  onClick={() => {
                    sessionStorage.setItem(confirmKey, "1");
                    setGate("open");
                    setAttempt((n) => n + 1);
                  }}
                >
                  <Ico name="check" />
                  <span>Connect</span>
                </button>
              </div>
            </div>
          </div>
        )}
        {state === "error" && gate === "open" && (
          <div class="stream-overlay">
            <div class="stream-overlay-card">
              <div class="stream-overlay-text">{error ?? "The log stream stopped"}</div>
              <div class="stream-overlay-actions">
                <button class="btn primary stream-overlay-btn" onClick={() => setAttempt((n) => n + 1)}>
                  <Ico name="reconnect" />
                  <span>Reconnect</span>
                </button>
              </div>
            </div>
          </div>
        )}
      </div>

      <div class="lc-status">
        <span class={`lc-dot ${state}${paused ? " paused" : ""}`} />
        <span>{paused ? "Paused" : state === "live" ? "Live" : state === "ended" ? "Ended" : state === "connecting" ? "Connecting" : "Disconnected"}</span>
        <span class="lc-dim">
          {count.toLocaleString()} lines{st.rows.length !== count ? ` (+${st.rows.length - count})` : ""} · {rate}/s
        </span>
        {dropped > 0 && <span class="lc-warn" title="The server dropped lines because this view could not keep up">{dropped.toLocaleString()} dropped</span>}
        {reErr && <span class="lc-warn">Invalid regex: {reErr}</span>}
        {selected.size > 0 && (
          <button class="lc-link" onClick={() => setSelected(new Set())}>
            {selected.size} selected · clear
          </button>
        )}
        {deviceTime && <span class="lc-dim lc-right" title="The device's clock when the stream started">device time {deviceTime.slice(0, 19)}</span>}
      </div>

      {confirmClear &&
        createPortal(
          <div class="modal-backdrop" onClick={() => setConfirmClear(false)}>
            <div class="modal-card lc-confirm" onClick={(e) => e.stopPropagation()}>
              <div class="modal-header">
                <h2>Clear the device log?</h2>
                <button class="btn icon-only" aria-label="Close" onClick={() => setConfirmClear(false)}>
                  <Ico name="close" size={14} />
                </button>
              </div>
              <p class="lc-confirm-text">
                This empties the {s.buffers.join(", ")} log {s.buffers.length === 1 ? "buffer" : "buffers"} on {deviceLabel}. The lines cannot be recovered.
              </p>
              <div class="lc-confirm-actions">
                <button class="btn" onClick={() => setConfirmClear(false)}>
                  <Ico name="close" />
                  <span>Cancel</span>
                </button>
                <button class="btn primary" onClick={() => void clearDevice()}>
                  <Ico name="broom" />
                  <span>Clear log</span>
                </button>
              </div>
            </div>
          </div>,
          portalRoot(),
        )}
    </div>
  );
}

/** A searchable, multi-select list of the device's apps. */
function AppPicker({ deviceId, apps, chosen, onToggle, onClear, onForeground, onClose }: {
  deviceId: string;
  apps: AppInfo[];
  chosen: string[];
  onToggle: (pkg: string) => void;
  onClear: () => void;
  onForeground: () => void;
  onClose: () => void;
}) {
  const [q, setQ] = useState("");
  const ref = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    input.current?.focus();
    const onDown = (e: PointerEvent) => {
      const t = e.target as Element;
      if (!ref.current?.contains(t) && !t.closest(".lc-appbtn")) onClose();
    };
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    document.addEventListener("pointerdown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, []);
  const needle = q.trim().toLowerCase();
  const list = useMemo(() => {
    const known = apps.filter((a) => !needle || a.label.toLowerCase().includes(needle) || a.package.toLowerCase().includes(needle));
    // A package that is not in the launchable list (a service, a system app) can be typed in.
    const typed = needle.includes(".") && !apps.some((a) => a.package === needle) ? [{ package: q.trim(), label: q.trim(), has_icon: false }] : [];
    return [...typed, ...known].slice(0, 120);
  }, [apps, needle]);
  return (
    <div class="menu-dropdown lc-appmenu" role="listbox" aria-multiselectable="true" ref={ref}>
      <input
        ref={input}
        class="search-input lc-appsearch"
        type="search"
        placeholder="Search apps or type a package…"
        value={q}
        onInput={(e) => setQ((e.target as HTMLInputElement).value)}
      />
      <button class="menu-item" onClick={onForeground}>
        <span class="menu-item-icon">
          <Ico name="target" />
          Foreground app
        </span>
      </button>
      {chosen.length > 0 && (
        <button class="menu-item" onClick={onClear}>
          <span class="menu-item-icon">
            <Ico name="close" />
            All apps (clear the choice)
          </span>
        </button>
      )}
      <div class="menu-sep" />
      <div class="lc-applist">
        {list.map((a) => {
          const on = chosen.includes(a.package);
          return (
            <button key={a.package} role="option" aria-selected={on} class={on ? "menu-item active" : "menu-item"} onClick={() => onToggle(a.package)}>
              <span class="menu-item-icon">
                {a.has_icon ? (
                  <img class="lc-pkg-icon big" alt="" loading="lazy" src={`/api/devices/${encodeURIComponent(deviceId)}/apps/${encodeURIComponent(a.package)}/icon.png`} />
                ) : (
                  <Ico name="android" size={18} />
                )}
                <span class="lc-appname">
                  <span>{a.label}</span>
                  <small>{a.package}</small>
                </span>
              </span>
              {on && <Ico name="check" />}
            </button>
          );
        })}
        {list.length === 0 && <div class="lc-appnone">No app matches</div>}
      </div>
    </div>
  );
}
