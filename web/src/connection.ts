/**
 * Connection-aware "Lite mode": on a slow, metered or flaky link the UI drops
 * animations, asks the stream for less, and polls less often.
 *
 * Everything that decides or maps a mode to settings is a pure function at
 * the top of this file (signals in, decision out), so it can be reasoned
 * about without a browser. The store below the pure part gathers the signals
 * (Network Information API, media queries, a measured round trip, stream
 * stalls) and publishes the result as the `lite` class on <html>.
 */
import { useEffect, useState } from "preact/hooks";

export type LiteMode = "auto" | "on" | "off";

export const LITE_MODES: { id: LiteMode; label: string; title: string }[] = [
  { id: "auto", label: "Auto", title: "Lite mode on a cellular, data-saving or slow connection" },
  { id: "on", label: "On", title: "Always use lite mode" },
  { id: "off", label: "Off", title: "Never use lite mode" },
];

/** What Auto reacts to. Values are deliberately conservative. */
export const THRESHOLDS = {
  /** `effectiveType` values that count as slow. */
  slowTypes: ["slow-2g", "2g", "3g"],
  /** Estimated downlink below this (Mbit/s) is slow. */
  downlinkMbit: 1.5,
  /** Median measured round trip (ms) at which the link turns poor... */
  rttEnterMs: 600,
  /** ...and below which it is good again (hysteresis: no flapping). */
  rttExitMs: 300,
  /** Round trips kept for the median; at least `rttMinSamples` are needed. */
  rttWindow: 5,
  rttMinSamples: 3,
  /** This many stream recoveries within `stallWindowMs` mean an unstable link. */
  stalls: 3,
  stallWindowMs: 120_000,
} as const;

export interface Signals {
  /** Network Information API: `type === "cellular"`. */
  cellular: boolean;
  /** Network Information API: the user's data saver is on. */
  saveData: boolean;
  /** `prefers-reduced-data: reduce`. */
  reducedData: boolean;
  /** `slow-2g` | `2g` | `3g` | `4g`, when the browser knows. */
  effectiveType: string | null;
  /** Estimated downlink in Mbit/s, when the browser knows. */
  downlink: number | null;
  /** Median measured round trip in ms, when enough samples exist. */
  measuredRtt: number | null;
  /** The measured round trip has been poor (see `nextPoorLink`). */
  poorLink: boolean;
  /** Stream recoveries in the last `stallWindowMs`. */
  stalls: number;
}

export const NO_SIGNALS: Signals = {
  cellular: false,
  saveData: false,
  reducedData: false,
  effectiveType: null,
  downlink: null,
  measuredRtt: null,
  poorLink: false,
  stalls: 0,
};

export interface Decision {
  active: boolean;
  /** Short reason ("cellular", "manual", ...), null while inactive. */
  reason: string | null;
}

/** The mode and the signals in, the decision out. */
export function decide(mode: LiteMode, s: Signals): Decision {
  if (mode === "off") return { active: false, reason: null };
  if (mode === "on") return { active: true, reason: "manual" };
  const reason =
    (s.cellular && "cellular") ||
    (s.saveData && "data saver") ||
    (s.reducedData && "reduced data preference") ||
    (s.effectiveType &&
      (THRESHOLDS.slowTypes as readonly string[]).includes(s.effectiveType) &&
      `slow network (${s.effectiveType})`) ||
    (s.downlink !== null && s.downlink > 0 && s.downlink < THRESHOLDS.downlinkMbit && `low bandwidth (${s.downlink} Mbit/s)`) ||
    (s.poorLink && `slow responses${s.measuredRtt !== null ? ` (${Math.round(s.measuredRtt)} ms)` : ""}`) ||
    (s.stalls >= THRESHOLDS.stalls && "unstable stream") ||
    null;
  return { active: reason !== null, reason };
}

export function median(values: number[]): number | null {
  if (values.length === 0) return null;
  const v = [...values].sort((a, b) => a - b);
  const mid = v.length >> 1;
  return v.length % 2 ? v[mid] : (v[mid - 1] + v[mid]) / 2;
}

/** Hysteresis over the measured round trips: enter high, leave low. */
export function nextPoorLink(prev: boolean, samples: number[]): boolean {
  if (samples.length < THRESHOLDS.rttMinSamples) return prev;
  const m = median(samples)!;
  if (prev) return m >= THRESHOLDS.rttExitMs;
  return m >= THRESHOLDS.rttEnterMs;
}

/** Stall timestamps (ms) still inside the window. */
export function recentStalls(times: number[], now: number): number[] {
  return times.filter((t) => now - t < THRESHOLDS.stallWindowMs);
}

/** What lite mode changes, in one place. */
export interface LitePolicy {
  /** Stream request defaults. */
  stream: { maxSize: number; bitrate: number; fps: number };
  /** Dashboard thumbnail size (longest side) and format; the server's default otherwise. */
  thumb: { maxSide: number; format: "jpeg" } | null;
  /** Polling periods in ms. */
  every: { shot: number; glance: number; summary: number; cluster: number; dnd: number; lock: number; ping: number };
  /** Most logcat rows kept in the browser. */
  logcatMaxRows: number;
}

const NORMAL: LitePolicy = {
  stream: { maxSize: 1920, bitrate: 8_000_000, fps: 60 },
  thumb: null,
  every: { shot: 10_000, glance: 30_000, summary: 30_000, cluster: 10_000, dnd: 20_000, lock: 10_000, ping: 20_000 },
  logcatMaxRows: 20_000,
};

const LITE: LitePolicy = {
  stream: { maxSize: 1024, bitrate: 2_000_000, fps: 30 },
  thumb: { maxSide: 240, format: "jpeg" },
  every: { shot: 60_000, glance: 120_000, summary: 120_000, cluster: 30_000, dnd: 60_000, lock: 30_000, ping: 60_000 },
  logcatMaxRows: 5_000,
};

export function policy(lite: boolean): LitePolicy {
  return lite ? LITE : NORMAL;
}

/** Query string for a dashboard thumbnail request. */
export function thumbQuery(lite: boolean): string {
  const t = policy(lite).thumb;
  return t ? `&max_side=${t.maxSide}&format=${t.format}` : "";
}

// ---------------------------------------------------------------------------
// The store.

const MODE_KEY = "adbhub.liteMode";

interface NetworkInformation extends EventTarget {
  type?: string;
  effectiveType?: string;
  saveData?: boolean;
  downlink?: number;
  rtt?: number;
}

export interface ConnectionState {
  mode: LiteMode;
  signals: Signals;
  decision: Decision;
  /** The settings dialog is open. */
  dialog: boolean;
}

export function loadLiteMode(): LiteMode {
  const v = localStorage.getItem(MODE_KEY);
  return v === "on" || v === "off" ? v : "auto";
}

let rtts: number[] = [];
let stallTimes: number[] = [];
let state: ConnectionState = {
  mode: loadLiteMode(),
  signals: NO_SIGNALS,
  decision: { active: false, reason: null },
  dialog: false,
};
const listeners = new Set<(s: ConnectionState) => void>();
let started = false;

function nav(): NetworkInformation | undefined {
  return (navigator as Navigator & { connection?: NetworkInformation }).connection;
}

function matches(q: string): boolean {
  return typeof matchMedia === "function" && matchMedia(q).matches;
}

function gather(): Signals {
  const c = nav();
  return {
    cellular: c?.type === "cellular",
    saveData: c?.saveData === true,
    reducedData: matches("(prefers-reduced-data: reduce)"),
    effectiveType: c?.effectiveType ?? null,
    downlink: typeof c?.downlink === "number" && c.downlink > 0 ? c.downlink : null,
    measuredRtt: median(rtts),
    poorLink: state.signals.poorLink,
    stalls: recentStalls(stallTimes, Date.now()).length,
  };
}

function refresh(patch: Partial<ConnectionState> = {}) {
  const signals = gather();
  signals.poorLink = nextPoorLink(state.signals.poorLink, rtts);
  const mode = patch.mode ?? state.mode;
  state = { ...state, ...patch, signals, decision: decide(mode, signals) };
  document.documentElement.classList.toggle("lite", state.decision.active);
  for (const l of listeners) l(state);
}

export function getConnection(): ConnectionState {
  return state;
}

/** Lite mode right now (for code outside components, e.g. the stream setup). */
export function isLite(): boolean {
  return state.decision.active;
}

export function setLiteMode(mode: LiteMode) {
  if (mode === "auto") localStorage.removeItem(MODE_KEY);
  else localStorage.setItem(MODE_KEY, mode);
  refresh({ mode });
}

export function openLiteSettings(open = true) {
  refresh({ dialog: open });
}

/** The stream had to recover (no picture, decoder broke): a sign of a poor link. */
export function noteStreamStall() {
  const now = Date.now();
  stallTimes = [...recentStalls(stallTimes, now), now];
  refresh();
}

/** The first request pays for the connection setup: its time is not a sample. */
let pinged = false;

async function ping() {
  if (document.hidden) return;
  const ctl = new AbortController();
  const timeout = window.setTimeout(() => ctl.abort(), 5000);
  const t0 = performance.now();
  try {
    const res = await fetch("/api/health", { cache: "no-store", signal: ctl.signal });
    await res.text();
    if (pinged) rtts = [...rtts, performance.now() - t0].slice(-THRESHOLDS.rttWindow);
  } catch {
    // Offline or timed out: as bad as it gets (the events socket shows the outage itself).
    rtts = [...rtts, 5000].slice(-THRESHOLDS.rttWindow);
  } finally {
    window.clearTimeout(timeout);
    pinged = true;
  }
  refresh();
}
/** Start collecting signals (once, from main.tsx). */
export function startConnectionWatch() {
  if (started) return;
  started = true;
  nav()?.addEventListener("change", () => {
    rtts = [];
    refresh();
    void ping();
  });
  if (typeof matchMedia === "function") {
    matchMedia("(prefers-reduced-data: reduce)").addEventListener?.("change", () => refresh());
  }
  window.addEventListener("online", () => void ping());
  document.addEventListener("visibilitychange", () => !document.hidden && void ping());
  const loop = () => {
    void ping();
    window.setTimeout(loop, policy(state.decision.active).every.ping);
  };
  refresh();
  loop();
}

export function useConnection(): ConnectionState {
  const [s, setS] = useState(state);
  useEffect(() => {
    listeners.add(setS);
    setS(state);
    return () => void listeners.delete(setS);
  }, []);
  return s;
}

/** Whether lite mode is on; re-renders when it flips. */
export function useLite(): boolean {
  return useConnection().decision.active;
}
