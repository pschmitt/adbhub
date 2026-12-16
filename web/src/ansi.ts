/** Style state of one run of text. Colors are CSS values (theme vars or hex). */
export interface AnsiStyle {
  fg?: string;
  bg?: string;
  bold?: boolean;
  dim?: boolean;
  italic?: boolean;
  underline?: boolean;
  inverse?: boolean;
}

export interface AnsiSpan {
  text: string;
  style: AnsiStyle;
}

/** The basic 16 colors come from the theme (`--ansi-N` in styles.css). */
const basic = (n: number): string => `var(--ansi-${n})`;

const hex2 = (n: number): string => Math.max(0, Math.min(255, n)).toString(16).padStart(2, "0");
const rgb = (r: number, g: number, b: number): string => `#${hex2(r)}${hex2(g)}${hex2(b)}`;

/** xterm 256-color palette: 0-15 theme, 16-231 6x6x6 cube, 232-255 grays. */
export function color256(n: number): string | undefined {
  if (!Number.isInteger(n) || n < 0 || n > 255) return undefined;
  if (n < 16) return basic(n);
  if (n < 232) {
    const i = n - 16;
    const lv = (v: number) => (v === 0 ? 0 : 55 + v * 40);
    return rgb(lv(Math.floor(i / 36)), lv(Math.floor(i / 6) % 6), lv(i % 6));
  }
  const g = 8 + (n - 232) * 10;
  return rgb(g, g, g);
}

// CSI (with optional private/intermediate bytes), OSC (BEL or ST terminated),
// two-byte escapes. Only SGR (CSI ... m) is interpreted; the rest is dropped.
// eslint-disable-next-line no-control-regex
const ESC_RE = /\x1b(?:\[([0-?]*)[ -/]*([@-~])|\][\s\S]*?(?:\x07|\x1b\\|$)|[@-Z\\-_])/g;
// Remaining C0 controls (bell, stray CR, backspace, ...) except tab.
// eslint-disable-next-line no-control-regex
const CTRL_RE = /[\x00-\x08\x0b-\x1f\x7f]/g;

/** Applies one SGR parameter list to `s` (mutates). */
export function applySgr(s: AnsiStyle, params: string): void {
  const codes = params === "" ? [0] : params.replace(/:/g, ";").split(";").map((p) => Number.parseInt(p, 10) || 0);
  for (let i = 0; i < codes.length; i++) {
    const c = codes[i];
    if (c === 0) {
      for (const k of Object.keys(s)) delete s[k as keyof AnsiStyle];
    } else if (c === 1) s.bold = true;
    else if (c === 2) s.dim = true;
    else if (c === 3) s.italic = true;
    else if (c === 4) s.underline = true;
    else if (c === 7) s.inverse = true;
    else if (c === 22) {
      s.bold = false;
      s.dim = false;
    } else if (c === 23) s.italic = false;
    else if (c === 24) s.underline = false;
    else if (c === 27) s.inverse = false;
    else if (c >= 30 && c <= 37) s.fg = basic(c - 30);
    else if (c >= 90 && c <= 97) s.fg = basic(c - 90 + 8);
    else if (c >= 40 && c <= 47) s.bg = basic(c - 40);
    else if (c >= 100 && c <= 107) s.bg = basic(c - 100 + 8);
    else if (c === 39) s.fg = undefined;
    else if (c === 49) s.bg = undefined;
    else if (c === 38 || c === 48) {
      let col: string | undefined;
      if (codes[i + 1] === 5) {
        col = color256(codes[i + 2]);
        i += 2;
      } else if (codes[i + 1] === 2) {
        // The colon form may carry a colorspace slot (38:2::r:g:b, 38:2:cs:r:g:b).
        const off = params.includes(":") && codes.length - i - 2 >= 4 ? 1 : 0;
        const [r, g, b] = codes.slice(i + 2 + off, i + 5 + off);
        if (r !== undefined && g !== undefined && b !== undefined) col = rgb(r, g, b);
        i += 4 + off;
      }
      if (c === 38) s.fg = col;
      else s.bg = col;
    }
  }
}

/** Splits `text` into styled runs. Escape sequences are consumed, never shown. */
export function parseAnsi(text: string): AnsiSpan[] {
  const spans: AnsiSpan[] = [];
  const style: AnsiStyle = {};
  let last = 0;
  const push = (raw: string) => {
    const t = raw.replace(CTRL_RE, "");
    if (t) spans.push({ text: t, style: { ...style } });
  };
  ESC_RE.lastIndex = 0;
  let m: RegExpExecArray | null;
  while ((m = ESC_RE.exec(text)) !== null) {
    push(text.slice(last, m.index));
    if (m[2] === "m") applySgr(style, m[1] ?? "");
    last = ESC_RE.lastIndex;
    if (m[0].length === 0) ESC_RE.lastIndex++;
  }
  push(text.slice(last));
  return spans;
}

/** Text with every escape sequence and control character removed. */
export function stripAnsi(text: string): string {
  return parseAnsi(text)
    .map((s) => s.text)
    .join("");
}

