import type { JSX, TargetedKeyboardEvent } from "preact";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { AnsiSpans } from "../AnsiText";
import { type AnsiSpan, parseAnsi, stripAnsi } from "../ansi";
import {
  type DeclaroidJob,
  type DeclaroidJobItem,
  jobRows,
  loadDeviceJobs,
  runningJob,
  submitDeclaroidApply,
  useDeclaroidJobs,
} from "../declaroidJobs";
import { appsBreakdown, enforceLabel, isProtectedPkg, planIsStale } from "../declaroidPlan";
import { collapseKey, collapsedText } from "../logCollapse";
import { Icon } from "./AppAdmin";
import { ConfirmList, type ConfirmRow, sourceName } from "./DeclaroidConfirm";
import { AppDetailDialog, ModuleDetailDialog } from "./DeclaroidDetail";
import {
  AppIcon,
  Badge,
  type AppRow,
  type GrantRow,
  type ModuleRow,
  SourceChip,
  rowIconSrc,
  useIconGeneration,
} from "./declaroidShared";
import "./DeclaroidPanel.css";

type Phase = "idle" | "planning" | "applying";

type Confirm = null | "apply" | "enforce";
/** A part of an apply a section button runs on its own, on the ticked rows. */
type Part = "install" | "update" | "remove" | "enforce";

const PART_TEXT: Record<Part, { title: string; verb: string; danger: boolean; note: string; icon: string; tail: string }> = {
  install: {
    title: "Install these apps?",
    verb: "Install",
    danger: false,
    note: "Only these are installed; nothing else changes.",
    icon: "install",
    tail: "nothing else changes",
  },
  update: {
    title: "Update these apps?",
    verb: "Update",
    danger: false,
    note: "Only these are updated; nothing else changes.",
    icon: "update",
    tail: "nothing else changes",
  },
  remove: {
    title: "Remove these apps?",
    verb: "Remove",
    danger: true,
    note: "The config marks them for removal. Nothing else changes. That cannot be undone.",
    icon: "uninstall",
    tail: "cannot be undone",
  },
  enforce: {
    title: "Remove apps that are not in the config?",
    verb: "Remove",
    danger: true,
    note: "They are not in the config. Nothing else changes. That cannot be undone.",
    icon: "uninstall",
    tail: "cannot be undone",
  },
};

/** What the hub's run says about a package; `live` while the run goes on. */
type JobStep = DeclaroidJobItem & { live: boolean };

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Ev = Record<string, any>;

interface Props {
  deviceId: string;
  deviceLabel: string;
  online: boolean;
  /** Show an app in the Apps tab. */
  onOpenApps?: (pkg: string) => void;
}

const ICONS = {
  log: <path d="M4 5h16M4 10h16M4 15h10M4 20h7" />,
  refresh: <path d="M3 12a9 9 0 0 1 15-6.7L21 8M21 3v5h-5M21 12a9 9 0 0 1-15 6.7L3 16M3 21v-5h5" />,
  play: <path d="m7 4 13 8-13 8z" />,
  caret: <path d="m6 9 6 6 6-6" />,
  shield: (
    <>
      <path d="M12 3 4 6v6c0 4.5 3.4 8 8 9 4.6-1 8-4.5 8-9V6z" />
      <path d="M12 8v5M12 16.5v.01" />
    </>
  ),
  apps: (
    <>
      <rect x="4" y="4" width="7" height="7" rx="1.5" />
      <rect x="13" y="4" width="7" height="7" rx="1.5" />
      <rect x="4" y="13" width="7" height="7" rx="1.5" />
      <rect x="13" y="13" width="7" height="7" rx="1.5" />
    </>
  ),
  chip: (
    <>
      <rect x="6" y="6" width="12" height="12" rx="2" />
      <rect x="9.5" y="9.5" width="5" height="5" rx="0.5" />
      <path d="M9 2v4M15 2v4M9 18v4M15 18v4M2 9h4M2 15h4M18 9h4M18 15h4" />
    </>
  ),
  key: (
    <>
      <circle cx="7.5" cy="15.5" r="4.5" />
      <path d="m10.7 12.3 9.3-9.3M16 7l3 3M18 5l2 2" />
    </>
  ),
} as const;

function DpIcon({ name, size = 16 }: { name: keyof typeof ICONS; size?: number }): JSX.Element {
  return (
    <svg
      class="dp-ico"
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="2"
      stroke-linecap="round"
      stroke-linejoin="round"
      aria-hidden="true"
    >
      {ICONS[name]}
    </svg>
  );
}

/** One displayed log line; progress lines are updated in place. */
interface LogLine {
  id: number;
  text: string;
  spans: AnsiSpan[];
  level?: "err" | "wrn";
}

interface Issue {
  id: number;
  level: "err" | "wrn";
  text: string;
}

const MAX_LOG_LINES = 3000;
const EXIT_LINE_RE = /^\[exit -?\d+\]$/;
const LEVEL_RE = /^\s*(?:\d{1,2}:\d{2}:\d{2}(?:[.,]\d+)?\s+)?(ERR(?:OR)?|WRN|WARN(?:ING)?)\b/i;

/** declaroid's terminal tags, in its colors (bold; blue, green, yellow, red). */
const TAG_SGR: Record<string, string> = { INF: "1;34", OK: "1;32", SKP: "1;33", WRN: "1;33", ERR: "1;31" };

/** A log line with its tag colored as declaroid colors it on a terminal. */
function tagged(tag: keyof typeof TAG_SGR, message: string): string {
  return `\x1b[${TAG_SGR[tag]}m${tag}\x1b[0m ${message}`;
}

/** Level of a text line from its (ANSI stripped) tag; structured events pass theirs explicitly. */
function detectLevel(plain: string): LogLine["level"] {
  const m = LEVEL_RE.exec(plain);
  if (!m) return undefined;
  return m[1].toUpperCase().startsWith("E") ? "err" : "wrn";
}

/** The issues worth showing for a failed run: errors, plus warnings when there are few. */
function pickIssues(lines: LogLine[], fromId: number): Issue[] {
  const mine = lines.filter((l) => l.id >= fromId && l.level);
  const toIssue = (l: LogLine): Issue => ({ id: l.id, level: l.level!, text: stripAnsi(l.text).trim() });
  // One cause often shows up on several streams (diff and modules) and again as
  // the bare "[exit N]" line: count each distinct problem once.
  const seen = new Set<string>();
  const distinct = mine.map(toIssue).filter((i) => !seen.has(i.text) && seen.add(i.text));
  const real = distinct.filter((i) => !EXIT_LINE_RE.test(i.text));
  const issues = real.length > 0 ? real : distinct;
  const errs = issues.filter((i) => i.level === "err");
  const wrns = issues.filter((i) => i.level === "wrn");
  return errs.length === 0 || errs.length + wrns.length <= 6 ? issues : errs;
}

/** Collapsed failure banner: first problem and a count, the full list on expand. */
function IssueBanner({ issues, onJump }: { issues: Issue[]; onJump: (id: number) => void }): JSX.Element {
  const errs = issues.filter((i) => i.level === "err").length;
  const wrns = issues.length - errs;
  const count = [errs && `${errs} error${errs === 1 ? "" : "s"}`, wrns && `${wrns} warning${wrns === 1 ? "" : "s"}`]
    .filter(Boolean)
    .join(", ");
  return (
    <details class="dp-error dp-issues">
      <summary>
        <span class="dp-issues-first">{issues[0].text}</span>
        <span class="dp-issues-count">{count}</span>
      </summary>
      <ul>
        {issues.map((i) => (
          <li key={i.id}>
            <button type="button" class={`dp-issue dp-issue-${i.level}`} title="Show in log" onClick={() => onJump(i.id)}>
              {i.text}
            </button>
          </li>
        ))}
      </ul>
    </details>
  );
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
    // The hub's own helper is "extra" to declaroid but is never removed.
    action: ev.action === "extra" && isProtectedPkg(String(ev.package)) ? "keep" : (ev.action ?? "keep"),
    installed: ev.installed === true,
    current: ev.current ?? null,
    wanted: ev.wanted ?? null,
  };
}

/** The run status of a row (waiting, working, done, failed); what a row is shows in its section heading. */
function rowBadge(step: AppRow["step"]): JSX.Element | null {
  if (step === "waiting") return <Badge kind="waiting">waiting</Badge>;
  if (step === "running") {
    return (
      <Badge kind="running">
        <span class="dp-spin" /> working
      </Badge>
    );
  }
  if (step === "ok") return <Badge kind="install">done</Badge>;
  if (step === "error") return <Badge kind="remove">failed</Badge>;
  return null;
}

function versionText(row: AppRow): string {
  const cur = row.current;
  const want = row.wanted;
  if (cur != null && want != null && cur !== want) return `${cur} → ${want}`;
  if (cur != null) return `v${cur}`;
  if (row.action === "install") return "not installed → latest";
  return "";
}

interface Checks {
  off: Record<string, boolean>;
  toggle: (pkg: string) => void;
}

function AppLine({
  row,
  deviceId,
  labels,
  checks,
  job,
  onOpen,
}: {
  row: AppRow;
  deviceId: string;
  labels: Record<string, string>;
  checks?: Checks;
  /** What the hub's run says about this package. */
  job?: JobStep;
  onOpen: (key: string, opener: HTMLElement) => void;
}): JSX.Element {
  // The step events of the open stream are the freshest; the hub's job covers
  // what the stream has not reached (waiting) and what a reopened panel missed.
  const step: AppRow["step"] =
    row.step ?? (job?.live && job.state !== "ok" ? job.state : job?.state === "error" ? "error" : undefined);
  useIconGeneration(deviceId);
  const iconSrc = rowIconSrc(deviceId, row, step === "ok");
  const muted = (row.action === "keep" || row.action === "kept") && !step;
  // The config often names no label: the hub's catalog (installed) or the bundle's APK has one.
  const title = row.label !== row.package ? row.label : (labels[row.package] ?? row.label);
  return (
    <li class={`dp-row${muted ? " dp-muted" : ""}${step === "ok" ? " dp-done" : ""}`}>
      {checks && (
        <input
          type="checkbox"
          class="dp-pick"
          checked={!checks.off[row.package]}
          disabled={!!step}
          aria-label={`Select ${title}`}
          onChange={() => checks.toggle(row.package)}
        />
      )}
      <AppIcon src={iconSrc} label={title} />
      <div class="dp-main">
        <div class="dp-name">{title}</div>
        <div class="dp-sub">
          <span class="dp-pkg">{row.package}</span>
          {row.source && row.source !== "?" && <SourceChip source={row.source} />}
        </div>
        {step === "error" && <div class="dp-err">{job?.error || "failed, see the log"}</div>}
      </div>
      <div class="dp-ver">{versionText(row)}</div>
      {rowBadge(step)}
      <button
        type="button"
        class="dp-open"
        data-dp-open={row.package}
        aria-label={`Details of ${title}`}
        onClick={(e) => onOpen(row.package, e.currentTarget)}
      />
    </li>
  );
}

function Section(props: {
  title: string;
  kind: string;
  rows: AppRow[];
  deviceId: string;
  labels: Record<string, string>;
  open?: boolean;
  hint?: string;
  /** Per-row checkboxes and the header button that acts on the ticked rows. */
  checks?: Checks;
  jobItems?: Map<string, JobStep>;
  onOpen: (key: string, opener: HTMLElement) => void;
  action?: { label: string; icon: string; danger: boolean; disabled: boolean; count: number; run: () => void };
}): JSX.Element | null {
  if (props.rows.length === 0) return null;
  const act = props.action;
  return (
    <details class="dp-section" open={props.open}>
      <summary>
        <span class={`dp-dot dp-${props.kind}`} />
        {props.title}
        <span class="dp-count">{props.rows.length}</span>
        {props.hint && <span class="dp-hint">{props.hint}</span>}
        {act && (
          <button
            type="button"
            class={`btn dp-sec-btn${act.danger ? " dp-danger-btn" : " primary"}`}
            disabled={act.disabled || act.count === 0}
            title={act.count === 0 ? "Tick at least one app" : undefined}
            onClick={(e) => {
              e.preventDefault();
              e.stopPropagation();
              act.run();
            }}
          >
            <Icon name={act.icon as never} />
            {act.label} ({act.count})
          </button>
        )}
      </summary>
      <ul class="dp-list">
        {props.rows.map((r) => (
          <AppLine
            key={r.package}
            row={r}
            deviceId={props.deviceId}
            labels={props.labels}
            checks={props.checks}
            job={props.jobItems?.get(r.package)}
            onOpen={props.onOpen}
          />
        ))}
      </ul>
    </details>
  );
}

export function DeclaroidPanel({ deviceId, deviceLabel, online, onOpenApps }: Props): JSX.Element {
  const [apps, setApps] = useState<Record<string, AppRow>>({});
  const [modules, setModules] = useState<Record<string, ModuleRow>>({});
  const [grants, setGrants] = useState<Record<string, GrantRow>>({});
  const [phase, setPhase] = useState<Phase>("idle");
  const [confirm, setConfirm] = useState<Confirm>(null);
  const [logOpen, setLogOpen] = useState(false);
  const [, setRev] = useState(0);
  const [issues, setIssues] = useState<Issue[]>([]);
  const [highlight, setHighlight] = useState<number | null>(null);
  const [stick, setStick] = useState(true);
  const [textMode, setTextMode] = useState(false);
  const [planned, setPlanned] = useState(false);
  const [off, setOff] = useState<Record<string, boolean>>({});
  /** The row, module or grant whose detail dialog is open; `opener` gets the focus back. */
  const [detail, setDetail] = useState<{ kind: "app" | "module" | "grant"; key: string; opener: HTMLElement | null } | null>(null);
  const allJobs = useDeclaroidJobs();
  const attachedRef = useRef<string | null>(null);
  const collapseRef = useRef<{ key: string | null; line: LogLine | null; first: string; count: number }>({
    key: null,
    line: null,
    first: "",
    count: 0,
  });
  const [part, setPart] = useState<Part | null>(null);
  const [labels, setLabels] = useState<Record<string, string>>({});
  const [noConfig, setNoConfig] = useState<string | null>(null);
  const noConfigRef = useRef(false);
  const [planFailed, setPlanFailed] = useState(false);
  const [plannedAt, setPlannedAt] = useState<number | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const splitRef = useRef<HTMLDivElement | null>(null);
  const caretRef = useRef<HTMLButtonElement | null>(null);
  const [error, setError] = useState<string | null>(null);
  const abortRef = useRef<AbortController | null>(null);
  const logRef = useRef<HTMLDivElement | null>(null);
  const linesRef = useRef<LogLine[]>([]);
  const nextId = useRef(0);
  const runStart = useRef(0);
  const stickRef = useRef(true);
  const bumpTimer = useRef<number | null>(null);

  const id = encodeURIComponent(deviceId);
  const busy = phase !== "idle";
  // The hub's run on this device: its newest one, so a failure keeps its reason.
  const hubJob: DeclaroidJob | undefined = allJobs
    .filter((j) => j.device === deviceId)
    .sort((a, b) => b.started - a.started)[0];
  const jobItems = useMemo(
    () => new Map((hubJob?.items ?? []).map((i) => [i.package, { ...i, live: !hubJob!.done }] as const)),
    [hubJob],
  );

  /** Re-render the log at most every 40 ms, however fast progress lines come in. */
  const bump = () => {
    if (bumpTimer.current !== null) return;
    bumpTimer.current = window.setTimeout(() => {
      bumpTimer.current = null;
      setRev((r) => r + 1);
    }, 40);
  };

  const setLine = (line: LogLine, text: string, level?: LogLine["level"]) => {
    line.text = text;
    line.spans = parseAnsi(text);
    line.level = level ?? detectLevel(stripAnsi(text));
  };

  const appendLog = (text: string, level?: LogLine["level"]): LogLine => {
    // A flood of lines that differ only by the store path they name (nix
    // copying or failing hundreds of APKs) is one line with a count.
    const key = collapseKey(stripAnsi(text));
    const last = linesRef.current[linesRef.current.length - 1];
    if (key && last && collapseRef.current.key === key && collapseRef.current.line === last) {
      collapseRef.current.count++;
      setLine(last, collapsedText(collapseRef.current.first, collapseRef.current.count), level);
      bump();
      return last;
    }
    const line = { id: nextId.current++, text: "", spans: [] } as LogLine;
    setLine(line, text, level);
    const lines = linesRef.current;
    lines.push(line);
    collapseRef.current = key ? { key, line, first: text, count: 1 } : { key: null, line: null, first: "", count: 0 };
    if (lines.length > MAX_LOG_LINES) lines.splice(0, lines.length - MAX_LOG_LINES);
    bump();
    return line;
  };

  const clearLog = () => {
    linesRef.current = [];
    stickRef.current = true;
    setStick(true);
    bump();
  };

  const jumpTo = (lineId: number) => {
    setLogOpen(true);
    stickRef.current = false;
    setStick(false);
    setHighlight(lineId);
    window.setTimeout(() => {
      logRef.current?.querySelector(`[data-lid="${lineId}"]`)?.scrollIntoView({ block: "center" });
    }, 30);
    window.setTimeout(() => setHighlight((h) => (h === lineId ? null : h)), 3000);
  };

  const toLatest = () => {
    stickRef.current = true;
    setStick(true);
    const el = logRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  };

  const onLogScroll = () => {
    const el = logRef.current;
    if (!el) return;
    const at = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
    stickRef.current = at;
    setStick(at);
  };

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
          if (ev.status === "error") appendLog(tagged("ERR", `${ev.label ?? ev.package}: ${ev.message || "failed"}`), "err");
        }
        break;
      case "error":
        if (ev.code === "no_config_for_device") {
          noConfigRef.current = true;
          setNoConfig(String(ev.message ?? ""));
        } else {
          appendLog(tagged("ERR", String(ev.message ?? ev.code ?? "error")), "err");
        }
        break;
      case "log": {
        const tag =
          ev.level === "error" ? "ERR" : ev.level === "warn" ? "WRN" : ev.tag === "OK" || ev.tag === "SKP" ? ev.tag : "INF";
        appendLog(tagged(tag, String(ev.message ?? "")), ev.level === "error" ? "err" : ev.level === "warn" ? "wrn" : undefined);
        break;
      }
      default:
        break;
    }
  };

  /** One declaroid SSE run. Resolves true if it exited with status 0. */
  const stream = async (url: string, method: string, signal: AbortSignal, body?: unknown): Promise<boolean> => {
    let ok = true;
    // The in-place updating progress line of this stream, if one is showing.
    let prog: LogLine | null = null;
    const plain = (payload: string) => {
      prog = null;
      if (payload.startsWith("{")) {
        try {
          onEvent(JSON.parse(payload) as Ev);
          return;
        } catch {
          /* not an event: fall through to the raw log */
        }
      }
      appendLog(payload);
    };
    const res = await fetch(
      url,
      body === undefined
        ? { method, signal }
        : { method, signal, headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) },
    );
    await readSse(res, signal, (payload) => {
      if (payload.startsWith("__MODE__:")) {
        if (payload === "__MODE__:text") setTextMode(true);
        return;
      }
      if (payload.startsWith("__EXIT__:")) {
        const code = payload.slice(9);
        if (code !== "0") ok = false;
        prog = null;
        appendLog(`[exit ${code}]`, code !== "0" ? "err" : undefined);
        return;
      }
      if (payload.startsWith("__ERROR__:")) {
        ok = false;
        prog = null;
        appendLog(payload.slice(10), "err");
        return;
      }
      if (payload.startsWith("__PROGRESS__:")) {
        const text = payload.slice(13);
        if (prog) {
          setLine(prog, text);
          bump();
        } else prog = appendLog(text);
        return;
      }
      if (payload.startsWith("__FINAL__:")) {
        const text = payload.slice(10);
        if (prog && !text.startsWith("{")) {
          setLine(prog, text);
          bump();
          prog = null;
          return;
        }
        if (prog) linesRef.current = linesRef.current.filter((l) => l !== prog);
        plain(text);
        return;
      }
      plain(payload);
    });
    return ok;
  };

  const begin = (next: Phase): AbortSignal => {
    abortRef.current?.abort();
    const ctl = new AbortController();
    abortRef.current = ctl;
    setPhase(next);
    setError(null);
    setIssues([]);
    runStart.current = nextId.current;
    return ctl.signal;
  };

  /** Shows the errors of the run that just ended (structured events first, tagged text lines too). */
  const reportFailure = (what: string) => {
    const found = pickIssues(linesRef.current, runStart.current);
    setIssues(found);
    if (found.length === 0) setError(`${what} reported errors, see the log`);
  };

  /** Re-plans; resolves true when the plan completed without errors. */
  const refreshPlan = async (keepLog = false, force = false): Promise<boolean> => {
    // Nothing is planned while a run goes on this device: the panel shows the
    // run, and plans again when it is over.
    if (!force && runningJob(deviceId)) return false;
    const signal = begin("planning");
    if (!keepLog) clearLog();
    setTextMode(false);
    setApps({});
    setModules({});
    setGrants({});
    noConfigRef.current = false;
    setNoConfig(null);
    setPlanFailed(false);
    let good = false;
    try {
      // full=true: the plan always lists the apps that enforce would remove.
      const q = "json=true&full=true";
      const oks = await Promise.all([
        stream(`/api/devices/${id}/declaroid/diff?${q}`, "GET", signal),
        stream(`/api/devices/${id}/declaroid/modules?json=true`, "GET", signal),
      ]);
      setPlanned(true);
      good = !signal.aborted && !oks.includes(false);
      if (good) setPlannedAt(Date.now());
      if (!signal.aborted && oks.includes(false)) {
        setPlanFailed(true);
        // No config for this device is an info state, not an error.
        if (!noConfigRef.current) reportFailure("declaroid diff");
      }
    } catch (err) {
      if (!signal.aborted) setError(String(err instanceof Error ? err.message : err));
    } finally {
      if (!signal.aborted) setPhase("idle");
    }
    return good;
  };

  /** Applies; `removals` are the confirmed packages enforce may uninstall (none: remove nothing). */
  const applyNow = (removals: string[]) => applyBody({ enforce_only: removals });

  /** Starts an apply (the whole one or one part) as a hub job and follows it. `gone`: rows to drop once it worked. */
  const applyBody = async (body: Record<string, unknown>, gone: string[] = []) => {
    setConfirm(null);
    setPart(null);
    // The packages the run will touch show as waiting until their turn.
    const asked = [...((body.packages as string[]) ?? []), ...((body.enforce_only as string[]) ?? [])];
    const expected =
      asked.length > 0
        ? asked
        : Object.values(apps)
            .filter((r) => ["install", "update", "remove"].includes(r.action))
            .map((r) => r.package);
    const res = await submitDeclaroidApply(deviceId, { ...body, expected });
    const run = res.job ?? res.busy;
    if (!run) {
      setError(res.error ?? "declaroid apply failed");
      return;
    }
    await attach(run.id, res.job ? gone : [], res.busy ? `${res.error}; showing it` : undefined);
  };

  /** Follows a hub job: the stored output first, then the rest. Re-plans when it worked. */
  const attach = async (jobId: string, gone: string[] = [], note?: string) => {
    attachedRef.current = jobId;
    const signal = begin("applying");
    clearLog();
    if (note) appendLog(tagged("INF", note));
    setLogOpen(true);
    setTextMode(false);
    // Rows keep their diff state; steps then update them live. With no plan
    // yet, the run's own items are the rows.
    const hub = runningJob(deviceId);
    setApps((prev) => {
      const base = Object.keys(prev).length > 0 ? prev : fromJob(hub);
      return Object.fromEntries(Object.entries(base).map(([k, r]) => [k, { ...r, step: undefined }]));
    });
    let ok = false;
    try {
      ok = await stream(`/api/declaroid/jobs/${encodeURIComponent(jobId)}/stream`, "GET", signal);
    } catch (err) {
      if (!signal.aborted) setError(String(err instanceof Error ? err.message : err));
    }
    if (signal.aborted) return;
    setPhase("idle");
    if (!ok) {
      // The rows show what failed (the run's items keep their reasons). With no
      // plan at all yet, plan now so there is something besides the log.
      if (planned) reportFailure("declaroid apply");
      else await refreshPlan(true, true);
    } else {
      // The removed rows go at once; the re-plan then confirms what is really left.
      if (gone.length > 0) setApps((prev) => Object.fromEntries(Object.entries(prev).filter(([k]) => !gone.includes(k))));
      await refreshPlan(true, true);
    }
  };

  /** Rows for the items of a run, for a panel that has no plan to show. */
  const fromJob = (job: DeclaroidJob | undefined): Record<string, AppRow> =>
    Object.fromEntries(
      (job ? jobRows(job) : []).map((r) => [
        r.package,
        {
          package: r.package,
          label: r.label,
          source: "",
          status: "",
          action: r.action,
          installed: r.action !== "install",
          current: null,
          wanted: null,
        } as AppRow,
      ]),
    );

  // A run that is going on the hub (started before this panel opened, or from
  // another browser) is followed as soon as the panel is free.
  const liveId = runningJob(deviceId)?.id ?? null;
  useEffect(() => {
    if (liveId && phase === "idle" && planned && attachedRef.current !== liveId) {
      void attach(liveId, [], "a declaroid run is going on this device; following it");
    }
  }, [liveId, phase, planned]);

  /** Opens the enforce confirmation; a stale plan is re-made first so the list is current. */
  const askEnforce = async () => {
    setMenuOpen(false);
    if (planIsStale(plannedAt, Date.now())) {
      if (!(await refreshPlan())) return;
    }
    setConfirm("enforce");
  };

  /** Opens the confirmation of one section's action; removals need a fresh plan, like enforce. */
  const askPart = async (p: Part) => {
    if (p !== "install" && p !== "update" && planIsStale(plannedAt, Date.now())) {
      if (!(await refreshPlan())) return;
    }
    setPart(p);
  };

  const togglePick = (pkg: string) => setOff((o) => ({ ...o, [pkg]: !o[pkg] }));
  const openDetail = (key: string, opener: HTMLElement) => setDetail({ kind: "app", key, opener });
  const closeDetail = () => setDetail(null);

  /** The device changed under a dialog action: show it at once, then confirm with a new plan. */
  const deviceChanged = (key: string, action: string) => {
    if (action === "uninstall") {
      setApps((prev) => {
        const r = prev[key];
        if (!r) return prev;
        if (r.action === "extra" || r.action === "kept" || r.action === "remove") return Object.fromEntries(Object.entries(prev).filter(([k]) => k !== key));
        return { ...prev, [key]: { ...r, action: "install", status: "missing", installed: false, current: null } };
      });
    } else if (action === "disable" || action === "enable") {
      setApps((prev) => (prev[key] ? { ...prev, [key]: { ...prev[key], status: action === "disable" ? "disabled" : "installed" } } : prev));
    }
    if (!runningJob(deviceId)) void refreshPlan(true, true);
  };

  // Close the apply menu on an outside press or Escape.
  useEffect(() => {
    if (!menuOpen) return;
    const away = (e: Event) => {
      if (!splitRef.current?.contains(e.target as Node)) setMenuOpen(false);
    };
    document.addEventListener("pointerdown", away);
    return () => document.removeEventListener("pointerdown", away);
  }, [menuOpen]);

  const onMenuKey = (e: TargetedKeyboardEvent<HTMLElement>) => {
    if (e.key === "Escape") {
      e.preventDefault();
      setMenuOpen(false);
      caretRef.current?.focus();
      return;
    }
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp" && e.key !== "Home" && e.key !== "End") return;
    const items = Array.from(splitRef.current?.querySelectorAll<HTMLElement>('[role="menuitem"]') ?? []);
    if (items.length === 0) return;
    e.preventDefault();
    const at = items.indexOf(document.activeElement as HTMLElement);
    const next =
      e.key === "Home" ? 0 : e.key === "End" ? items.length - 1 : (at + (e.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
    items[next].focus();
  };

  // Labels for rows the config gave none: the device's app catalog (installed apps,
  // i.e. the ones enforce would remove) and the APK bundle (apps still to install).
  useEffect(() => {
    if (plannedAt === null) return;
    const bare = Object.values(apps)
      .filter((r) => r.label === r.package)
      .map((r) => r.package);
    if (bare.length === 0) return;
    let live = true;
    void (async () => {
      const found: Record<string, string> = {};
      try {
        const res = await fetch(`/api/devices/${id}/apps`);
        if (res.ok) {
          const list = (await res.json()) as { package: string; label: string }[];
          for (const a of list) if (a.label && a.label !== a.package) found[a.package] = a.label;
        }
      } catch {
        /* silent: the package name stays */
      }
      try {
        const res = await fetch(`/api/devices/${id}/declaroid/meta?pkgs=${encodeURIComponent(bare.join(","))}`);
        if (res.ok) {
          const meta = (await res.json()) as Record<string, { label?: string | null }>;
          for (const [pkg, m] of Object.entries(meta)) if (m.label && !found[pkg]) found[pkg] = m.label;
        }
      } catch {
        /* silent */
      }
      if (live) setLabels((prev) => ({ ...prev, ...found }));
    })();
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [plannedAt]);

  // First view (the parent keys us by device): a run going on the hub comes
  // first -- its log and row status show at once and nothing is planned until
  // it is over. Otherwise plan.
  useEffect(() => {
    void (async () => {
      const live = (await loadDeviceJobs(deviceId)).find((j) => !j.done);
      if (live) {
        await attach(live.id, [], "a declaroid run is going on this device; following it");
      } else if (online) {
        await refreshPlan();
      }
    })();
    return () => abortRef.current?.abort();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [deviceId]);

  useEffect(() => {
    const el = logRef.current;
    if (el && logOpen && stickRef.current) el.scrollTop = el.scrollHeight;
  });

  const groups = useMemo(() => {
    const rows = Object.values(apps).sort((a, b) => a.label.localeCompare(b.label, undefined, { sensitivity: "base" }));
    return {
      install: rows.filter((r) => r.action === "install"),
      update: rows.filter((r) => r.action === "update"),
      remove: rows.filter((r) => r.action === "remove"),
      extra: rows.filter((r) => r.action === "extra" && !isProtectedPkg(r.package)),
      keep: rows.filter((r) => r.action === "keep"),
      kept: rows.filter((r) => r.action === "kept"),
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
  const enforceCount = groups.extra.length;
  /** The rows of a section that are ticked (all, until the user unticks some). */
  const picked = (rows: AppRow[]) => rows.filter((r) => !off[r.package]);
  const partRows: Record<Part, AppRow[]> = {
    install: picked(groups.install),
    update: picked(groups.update),
    remove: picked(groups.remove),
    enforce: picked(groups.extra),
  };
  /** Every row of a section's confirmation, ticked or not. */
  const partAll: Record<Part, AppRow[]> = {
    install: groups.install,
    update: groups.update,
    remove: groups.remove,
    enforce: groups.extra,
  };
  /** The rows an Apply lists: what is pending, and with enforce the apps it would remove. */
  const applyRows = [...groups.install, ...groups.update, ...groups.remove, ...(confirm === "enforce" ? groups.extra : [])];
  const detailTitle = (key: string): string => {
    const r = apps[key];
    return !r ? key : r.label !== r.package ? r.label : (labels[r.package] ?? r.label);
  };
  const confirmRow = (r: AppRow, kind: Part): ConfirmRow => ({
    package: r.package,
    label: detailTitle(r.package),
    iconSrc: rowIconSrc(deviceId, r),
    side:
      kind === "install"
        ? sourceName(r.source)
        : kind === "update"
          ? versionText(r)
          : r.current != null
            ? `installed v${r.current}`
            : "",
  });
  const checks: Checks = { off, toggle: togglePick };
  const counts = {
    install: groups.install.length,
    update: groups.update.length,
    remove: groups.remove.length,
    extra: enforceCount,
  };
  const unmanaged = noConfig !== null;
  const canAct = !busy && online && !unmanaged && !textMode;
  const enforceBlocked = busy || !online || textMode || unmanaged || enforceCount === 0;
  const enforceWhy = textMode
    ? "The installed declaroid cannot preview what enforce removes; update declaroid"
    : enforceCount === 0
      ? "Nothing to remove: every app on the device is in the config"
      : undefined;

  return (
    <div class="dp">
      <div class="dp-toolbar">
        <div class="dp-actions">
          <button
            class="btn icon-only"
            title="Refresh plan"
            aria-label="Refresh plan"
            disabled={busy || !online || liveId !== null}
            onClick={() => void refreshPlan()}
          >
            {phase === "planning" ? <span class="dp-spin" /> : <DpIcon name="refresh" />}
          </button>
          <div class="dp-split" ref={splitRef} onKeyDown={onMenuKey}>
            <div class={`dp-split-box${busy || !online || unmanaged ? " dp-off" : ""}`}>
              <button class="dp-half dp-split-main" disabled={busy || !online || unmanaged} onClick={() => setConfirm("apply")}>
                {phase === "applying" ? <span class="dp-spin" /> : <DpIcon name="play" />}
                Apply{pending > 0 ? ` (${pending})` : ""}
              </button>
              <button
                ref={caretRef}
                class="dp-half dp-split-caret"
                aria-haspopup="menu"
                aria-expanded={menuOpen}
                aria-label="More apply options"
                title="More apply options"
                disabled={busy || !online || unmanaged}
                onClick={() => setMenuOpen((o) => !o)}
              >
                <DpIcon name="caret" size={14} />
              </button>
            </div>
            {menuOpen && (
              <div class="dp-split-menu" role="menu" aria-label="Apply options">
                <button
                  type="button"
                  role="menuitem"
                  class="menu-item dp-danger-item"
                  aria-disabled={enforceBlocked}
                  title={enforceWhy}
                  ref={(el) => {
                    if (el && !enforceBlocked) el.focus();
                  }}
                  onClick={() => {
                    if (!enforceBlocked) void askEnforce();
                  }}
                >
                  <span class="menu-item-icon">
                    <DpIcon name="shield" />
                    <span class="dp-menu-text">
                      {enforceLabel(pending, enforceCount)}
                      <small>
                        {enforceCount > 0
                          ? `also removes ${enforceCount} app${enforceCount === 1 ? "" : "s"} not in the config`
                          : "nothing outside the config to remove"}
                      </small>
                    </span>
                  </span>
                </button>
              </div>
            )}
          </div>
        </div>
      </div>

      {unmanaged && (
        <div class="dp-info" role="status">
          <b>No declaroid config for {deviceLabel}</b>
          <p>
            Nothing in the declaroid config targets this device, so there is nothing to plan or apply. To manage it, add a{" "}
            <code>devices/&lt;name&gt;.yaml</code> leaf whose <code>device:</code> matches it and list it under{" "}
            <code>configs:</code> of the meta config.
          </p>
        </div>
      )}

      <div class={`dp-chips${unmanaged ? " dp-hide" : ""}`}>
        <span class="dp-chip dp-install">Install <b>{groups.install.length}</b></span>
        <span class="dp-chip dp-update">Update <b>{groups.update.length}</b></span>
        <span
          class="dp-chip dp-remove"
          title="Apps the config marks for removal, plus (amber) the apps not in the config that only Apply with enforce removes"
        >
          Remove <b>{groups.remove.length}</b>
          {enforceCount > 0 && <span class="dp-chip-enf"> · +{enforceCount} enforce</span>}
        </span>
        <span class="dp-chip dp-keep">Unchanged <b>{groups.keep.length}</b></span>
        {groups.kept.length > 0 && (
          <span class="dp-chip dp-keep" title="On the device on purpose, listed under keep: in the config; never touched">
            Kept (not managed) <b>{groups.kept.length}</b>
          </span>
        )}
        {groups.failed > 0 && <span class="dp-chip dp-remove">Failed <b>{groups.failed}</b></span>}
        {moduleRows.length > 0 && (
          <span class={`dp-chip ${moduleDrift > 0 ? "dp-extra" : "dp-keep"}`}>
            Modules <b>{moduleRows.length}</b>
          </span>
        )}
        {busy && <span class="dp-chip dp-running"><span class="dp-spin" /> {phase === "applying" ? "Applying" : "Planning"} {deviceLabel}</span>}
      </div>

      {issues.length > 0 && <IssueBanner issues={issues} onJump={jumpTo} />}
      {error && <div class="dp-error">{error}</div>}
      {textMode && (
        <div class="dp-note">
          The installed declaroid has no structured output yet; showing its plain log instead. Update declaroid for the
          native view.
        </div>
      )}
      {!online && <div class="dp-note">This device is offline.</div>}

      <div class="dp-body">
        {!hasRows && !busy && planned && !textMode && !unmanaged && !planFailed && (
          <div class="dp-empty">Nothing to show: the device matches its config.</div>
        )}
        {!hasRows && !busy && planned && !textMode && !unmanaged && planFailed && (
          <div class="dp-empty">The plan failed, so nothing is known about this device yet. See the errors above.</div>
        )}
        {!hasRows && !busy && !planned && online && !unmanaged && <div class="dp-empty">No plan yet. Press Refresh plan.</div>}

        {groups.total > 0 && (
          <details class="dp-section dp-apps" open>
            <summary>
              <DpIcon name="apps" />
              Apps<span class="dp-count">{groups.total}</span>
              <span class="dp-hint">{appsBreakdown({ ...counts, keep: groups.keep.length, kept: groups.kept.length })}</span>
            </summary>
            <div class="dp-apps-inner">
              <Section
                title="To install"
                kind="install"
                rows={groups.install}
                deviceId={deviceId}
                onOpen={openDetail}
                labels={labels}
                open
                checks={checks}
                jobItems={jobItems}
                action={{ label: "Install", icon: "install", danger: false, disabled: !canAct, count: partRows.install.length, run: () => void askPart("install") }}
              />
              <Section
                title="To update"
                kind="update"
                rows={groups.update}
                deviceId={deviceId}
                onOpen={openDetail}
                labels={labels}
                open
                checks={checks}
                jobItems={jobItems}
                action={{ label: "Update", icon: "update", danger: false, disabled: !canAct, count: partRows.update.length, run: () => void askPart("update") }}
              />
              <Section
                title="To remove"
                kind="remove"
                rows={groups.remove}
                deviceId={deviceId}
                onOpen={openDetail}
                labels={labels}
                open
                checks={checks}
                jobItems={jobItems}
                action={{ label: "Remove", icon: "uninstall", danger: true, disabled: !canAct, count: partRows.remove.length, run: () => void askPart("remove") }}
              />
              <Section
                title="Not in config"
                kind="extra"
                rows={groups.extra}
                deviceId={deviceId}
                onOpen={openDetail}
                labels={labels}
                open
                hint="removed only with enforce"
                checks={checks}
                jobItems={jobItems}
                action={{ label: "Remove", icon: "uninstall", danger: true, disabled: !canAct, count: partRows.enforce.length, run: () => void askPart("enforce") }}
              />
              <Section
                title="Unchanged"
                kind="keep"
                rows={groups.keep}
                deviceId={deviceId}
                onOpen={openDetail}
                labels={labels}
                open={pending === 0 && groups.total < 12}
              />
              <Section
                title="Kept (not managed)"
                kind="keep"
                rows={groups.kept}
                deviceId={deviceId}
                onOpen={openDetail}
                labels={labels}
                hint="keep: in the config, never touched"
              />
            </div>
          </details>
        )}

        {moduleRows.length > 0 && (
          <details class="dp-section" open={moduleDrift > 0}>
            <summary>
              <DpIcon name="chip" />
              Root modules<span class="dp-count">{moduleRows.length}</span>
            </summary>
            <ul class="dp-list">
              {moduleRows.map((m) => (
                <li key={m.id} class={`dp-row${m.state === "installed" ? " dp-muted" : ""}`}>
                  <button
                    type="button"
                    class="dp-open"
                    data-dp-open={`module:${m.id}`}
                    aria-label={`Details of ${m.name}`}
                    onClick={(e) => setDetail({ kind: "module", key: m.id, opener: e.currentTarget })}
                  />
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
              <DpIcon name="key" />
              Root grants<span class="dp-count">{grantRows.length}</span>
            </summary>
            <ul class="dp-list">
              {grantRows.map((g) => (
                <li key={g.package} class={`dp-row${g.state === "granted" ? " dp-muted" : ""}`}>
                  <button
                    type="button"
                    class="dp-open"
                    data-dp-open={`grant:${g.package}`}
                    aria-label={`Details of the root grant of ${g.package}`}
                    onClick={(e) => setDetail({ kind: "grant", key: g.package, opener: e.currentTarget })}
                  />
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
        <summary>
          <DpIcon name="log" />
          Log
        </summary>
        <div class="dp-logwrap">
          <div class="term-box dp-logbox" ref={logRef} onScroll={onLogScroll}>
            {linesRef.current.length === 0
              ? "No output yet."
              : linesRef.current.map((l) => (
                  <div
                    key={l.id}
                    data-lid={l.id}
                    class={`dp-ll${l.level ? ` dp-ll-${l.level}` : ""}${highlight === l.id ? " dp-ll-hl" : ""}`}
                  >
                    <AnsiSpans spans={l.spans} />
                  </div>
                ))}
          </div>
          {!stick && (
            <button type="button" class="dp-jump" onClick={toLatest}>
              Jump to latest
            </button>
          )}
        </div>
      </details>

      {part && (
        <ConfirmList
          deviceId={deviceId}
          deviceLabel={deviceLabel}
          title={PART_TEXT[part].title}
          icon={PART_TEXT[part].icon}
          verb={PART_TEXT[part].verb}
          danger={PART_TEXT[part].danger}
          tail={PART_TEXT[part].tail}
          note={PART_TEXT[part].note}
          rows={partAll[part].map((r) => confirmRow(r, part))}
          off={off}
          onToggle={togglePick}
          busy={busy}
          onCancel={() => setPart(null)}
          onConfirm={() => {
            const pkgs = partRows[part].map((r) => r.package);
            if (part === "enforce") void applyBody({ only: ["enforce"], enforce_only: pkgs }, pkgs);
            else void applyBody({ only: [part], packages: pkgs }, part === "remove" ? pkgs : []);
          }}
        />
      )}

      {confirm && (
        <ConfirmList
          deviceId={deviceId}
          deviceLabel={deviceLabel}
          title={confirm === "enforce" ? "Apply with enforce?" : "Apply declaroid config?"}
          icon={confirm === "enforce" ? "uninstall" : "play"}
          verb={confirm === "enforce" ? "Apply and remove" : "Apply"}
          danger={confirm === "enforce"}
          tail={confirm === "enforce" ? "cannot be undone" : "removes no app that is not in the config"}
          note={
            confirm === "enforce" ? (
              <>
                Installs and updates what the config asks for and <b>uninstalls the apps that are not in the config</b>. Nothing else is
                removed.
              </>
            ) : pending === 0 ? (
              "Nothing is pending: Apply converges the configured settings, modules and grants."
            ) : undefined
          }
          allowEmpty={confirm === "apply"}
          rows={applyRows.map((r) => confirmRow(r, r.action === "extra" ? "enforce" : (r.action as Part)))}
          off={off}
          onToggle={togglePick}
          busy={busy}
          onCancel={() => setConfirm(null)}
          onConfirm={() => {
            const extras = applyRows.filter((r) => r.action === "extra" && !off[r.package]).map((r) => r.package);
            const pend = applyRows.filter((r) => r.action !== "extra" && !off[r.package]).map((r) => r.package);
            if (applyRows.every((r) => !off[r.package])) void applyNow(extras);
            else void applyBody({ enforce_only: extras, packages: [...pend, ...extras] });
          }}
        />
      )}

      {detail?.kind === "app" && (
        <AppDetailDialog
          key={detail.key}
          deviceId={deviceId}
          deviceLabel={deviceLabel}
          online={online}
          row={apps[detail.key]}
          title={detailTitle(detail.key)}
          iconSrc={apps[detail.key] ? rowIconSrc(deviceId, apps[detail.key], apps[detail.key].step === "ok") : null}
          settled={planned && phase === "idle"}
          stepError={jobItems.get(detail.key)?.error}
          panelBusy={busy || liveId !== null}
          opener={detail.opener}
          onClose={closeDetail}
          onDeclaroid={(a) => {
            const pkg = detail.key;
            if (a === "install") void applyBody({ only: ["install"], packages: [pkg] });
            else if (a === "update") void applyBody({ only: ["update"], packages: [pkg] });
            else if (a === "remove_cfg") void applyBody({ only: ["remove"], packages: [pkg] }, [pkg]);
            else void applyBody({ only: ["enforce"], enforce_only: [pkg] }, [pkg]);
          }}
          onChanged={(action) => deviceChanged(detail.key, action)}
          onOpenApps={() => {
            onOpenApps?.(detail.key);
            closeDetail();
          }}
        />
      )}
      {detail?.kind === "module" && modules[detail.key] && (
        <ModuleDetailDialog
          kind="module"
          id={detail.key}
          title={modules[detail.key].name}
          version={modules[detail.key].version}
          enabled={modules[detail.key].enabled}
          state={modules[detail.key].state}
          deviceId={deviceId}
          opener={detail.opener}
          onClose={closeDetail}
        />
      )}
      {detail?.kind === "grant" && grants[detail.key] && (
        <ModuleDetailDialog
          kind="grant"
          id={detail.key}
          title={detail.key}
          state={grants[detail.key].state}
          uid={grants[detail.key].uid}
          deviceId={deviceId}
          opener={detail.opener}
          onClose={closeDetail}
          onOpenApps={() => {
            onOpenApps?.(detail.key);
            closeDetail();
          }}
        />
      )}
    </div>
  );
}
