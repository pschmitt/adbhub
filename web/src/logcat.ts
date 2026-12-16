/** Logcat: types, saved filters, the query string, the SSE reader and row layout. */

export type Level = "V" | "D" | "I" | "W" | "E" | "F" | "A";

export const LEVELS: Level[] = ["V", "D", "I", "W", "E", "F"];
export const LEVEL_NAMES: Record<Level, string> = {
  V: "Verbose",
  D: "Debug",
  I: "Info",
  W: "Warning",
  E: "Error",
  F: "Fatal",
  A: "Assert",
};
export const BUFFERS = ["main", "system", "crash", "events", "radio"] as const;

export interface LogEntry {
  seq: number;
  /** Device time, `YYYY-MM-DD HH:MM:SS.mmm`. */
  ts: string;
  pid: number;
  tid: number;
  uid?: number;
  level: Level;
  tag: string;
  msg: string;
  /** The app that logged it, when known. */
  pkg?: string;
  crash: boolean;
}

export interface LogSettings {
  apps: string[];
  /** Minimum level. */
  level: Level;
  text: string;
  regex: boolean;
  tags: string;
  excludeTags: string;
  since: string;
  until: string;
  buffers: string[];
  wrap: boolean;
  crashes: boolean;
}

export const DEFAULT_SETTINGS: LogSettings = {
  apps: [],
  level: "V",
  text: "",
  regex: false,
  tags: "",
  excludeTags: "",
  since: "",
  until: "",
  buffers: ["main", "system", "crash"],
  wrap: false,
  crashes: false,
};

const storageKey = (device: string) => `adbhub.logcat.${device}`;

export function loadSettings(device: string): LogSettings {
  try {
    const raw = localStorage.getItem(storageKey(device));
    if (raw) return { ...DEFAULT_SETTINGS, ...(JSON.parse(raw) as Partial<LogSettings>) };
  } catch {
    // Unreadable or blocked storage: the defaults.
  }
  return { ...DEFAULT_SETTINGS };
}

export function saveSettings(device: string, s: LogSettings) {
  try {
    localStorage.setItem(storageKey(device), JSON.stringify(s));
  } catch {
    // Storage full or blocked: the filters just are not remembered.
  }
}

/** How many filters differ from the defaults (for the badge on the filter button). */
export function activeFilters(s: LogSettings): number {
  let n = 0;
  if (s.tags.trim()) n++;
  if (s.excludeTags.trim()) n++;
  if (s.since.trim() || s.until.trim()) n++;
  if (s.buffers.join() !== DEFAULT_SETTINGS.buffers.join()) n++;
  return n;
}

/** The text filter as the server wants it: `/re/i` for a regex. */
export function serverText(s: LogSettings): string {
  const t = s.text.trim();
  if (!t) return "";
  return s.regex ? `/${t}/i` : t;
}

/** Whether the regex text compiles (the server would answer 400 otherwise). */
export function regexError(s: LogSettings): string | null {
  if (!s.regex || !s.text.trim()) return null;
  try {
    new RegExp(s.text);
    return null;
  } catch (e) {
    return e instanceof Error ? e.message : String(e);
  }
}

export function buildQuery(s: LogSettings, extra: Record<string, string> = {}): URLSearchParams {
  const p = new URLSearchParams();
  if (s.apps.length) p.set("app", s.apps.join(","));
  if (s.level !== "V") p.set("level", s.level);
  const q = serverText(s);
  if (q) p.set("q", q);
  if (s.tags.trim()) p.set("tag", s.tags.trim());
  if (s.excludeTags.trim()) p.set("exclude_tag", s.excludeTags.trim());
  if (s.since.trim()) p.set("since", s.since.trim());
  if (s.until.trim()) p.set("until", s.until.trim());
  if (s.buffers.length) p.set("buffer", s.buffers.join(","));
  if (s.crashes) p.set("crashes", "1");
  for (const [k, v] of Object.entries(extra)) p.set(k, v);
  return p;
}

/** Every setting the server filters on, as one string (changes restart the stream). */
export function serverKey(s: LogSettings): string {
  return buildQuery(s).toString();
}

/** A stable hue (0-359) per tag. */
export function tagHue(tag: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < tag.length; i++) {
    h ^= tag.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return h % 360;
}

/** Ranges `[start, end)` of the matches of the search text in `text`. */
export function matchRanges(text: string, search: string, regex: boolean): [number, number][] {
  const q = search.trim();
  if (!q) return [];
  const out: [number, number][] = [];
  if (regex) {
    let re: RegExp;
    try {
      re = new RegExp(q, "gi");
    } catch {
      return [];
    }
    for (const m of text.matchAll(re)) {
      if (m[0].length === 0) continue;
      out.push([m.index ?? 0, (m.index ?? 0) + m[0].length]);
      if (out.length > 50) break;
    }
    return out;
  }
  const hay = text.toLowerCase();
  if (hay.length !== text.length) return out;
  const needle = q.toLowerCase();
  let at = hay.indexOf(needle);
  while (at >= 0 && out.length <= 50) {
    out.push([at, at + needle.length]);
    at = hay.indexOf(needle, at + needle.length);
  }
  return out;
}

/** `12:34:56.789` of a device timestamp. */
export function timeOf(ts: string): string {
  return ts.length >= 23 ? ts.slice(11) : ts;
}

/** An entry as plain text, one line per message line (like `adb logcat`). */
export function entryText(e: LogEntry): string {
  const head = `${e.ts} ${String(e.pid).padStart(5)} ${String(e.tid).padStart(5)} ${e.level} ${e.tag}: `;
  return e.msg
    .split("\n")
    .map((l) => head + l)
    .join("\n");
}

/** The visual lines a row needs: message lines, plus wrapping when it is on. */
export function rowLines(e: LogEntry, wrap: boolean, cols: number): number {
  const parts = e.msg.split("\n");
  if (!wrap) return parts.length;
  const headLen = 12 + 4 + (e.pkg ? Math.min(e.pkg.length, 28) + 2 : 0) + e.tag.length + 2;
  let n = 0;
  parts.forEach((p, i) => {
    const len = p.length + (i === 0 ? headLen : 0);
    n += Math.max(1, Math.ceil(len / Math.max(10, cols)));
  });
  return n;
}

/** The first index whose offset is above `y` (offsets are cumulative row tops). */
export function rowAt(offs: number[], count: number, y: number): number {
  let lo = 0;
  let hi = count;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (offs[mid + 1] <= y) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

export interface SseEvent {
  event: string;
  data: string;
}

/** Parse a Server-Sent Events body. Ends when the stream does. */
export async function* readSse(res: Response): AsyncGenerator<SseEvent> {
  if (!res.body) return;
  const reader = res.body.getReader();
  const dec = new TextDecoder();
  let buf = "";
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      buf += dec.decode(value, { stream: true }).replace(/\r\n/g, "\n");
      let at = buf.indexOf("\n\n");
      while (at >= 0) {
        const block = buf.slice(0, at);
        buf = buf.slice(at + 2);
        let event = "message";
        const data: string[] = [];
        for (const line of block.split("\n")) {
          if (line.startsWith("event:")) event = line.slice(6).trim();
          else if (line.startsWith("data:")) data.push(line.slice(5).replace(/^ /, ""));
        }
        if (data.length || event !== "message") yield { event, data: data.join("\n") };
        at = buf.indexOf("\n\n");
      }
    }
  } finally {
    reader.releaseLock();
  }
}

/** The error text of a failed API answer. */
export async function errorText(res: Response): Promise<string> {
  try {
    const j = await res.json();
    if (j && typeof j.error === "string") return j.error;
  } catch {
    // Not JSON.
  }
  return `HTTP ${res.status}`;
}
