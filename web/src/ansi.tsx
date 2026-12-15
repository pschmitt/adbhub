import type { JSX } from "preact";

const ANSI_COLORS: Record<number, string> = {
  30: "#475569",
  31: "#f87171",
  32: "#34d399",
  33: "#fbbf24",
  34: "#60a5fa",
  35: "#c084fc",
  36: "#22d3ee",
  37: "#e2e8f0",
  90: "#64748b",
  91: "#fca5a5",
  92: "#6ee7b7",
  93: "#fde68a",
  94: "#93c5fd",
  95: "#d8b4fe",
  96: "#67e8f9",
  97: "#f8fafc",
};

/** Render ANSI SGR color/bold/dim sequences cleanly as styled <span> nodes. */
export function AnsiText({ text }: { text: string }): JSX.Element {
  // Strip non-SGR escape sequences (like OSC 8 hyperlinks) while keeping SGR (\x1b[...m)
  // eslint-disable-next-line no-control-regex
  const cleaned = text.replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, "");
  // eslint-disable-next-line no-control-regex
  const re = /\x1b\[([0-9;]*)m/g;

  const nodes: Array<string | JSX.Element> = [];
  let lastIdx = 0;
  let fg: string | undefined;
  let bold = false;
  let dim = false;
  let key = 0;

  let match: RegExpExecArray | null;
  while ((match = re.exec(cleaned)) !== null) {
    if (match.index > lastIdx) {
      const chunk = cleaned.slice(lastIdx, match.index);
      if (fg || bold || dim) {
        nodes.push(
          <span
            key={key++}
            style={{
              color: fg,
              fontWeight: bold ? 600 : undefined,
              opacity: dim ? 0.65 : undefined,
            }}
          >
            {chunk}
          </span>,
        );
      } else {
        nodes.push(chunk);
      }
    }

    const codes = (match[1] || "0").split(";").map((s) => Number.parseInt(s, 10) || 0);
    for (let i = 0; i < codes.length; i++) {
      const c = codes[i];
      if (c === 0) {
        fg = undefined;
        bold = false;
        dim = false;
      } else if (c === 1) {
        bold = true;
      } else if (c === 2) {
        dim = true;
      } else if (c === 22) {
        bold = false;
        dim = false;
      } else if (c === 39) {
        fg = undefined;
      } else if (c in ANSI_COLORS) {
        fg = ANSI_COLORS[c];
      } else if (c === 38 && codes[i + 1] === 5 && codes[i + 2] !== undefined) {
        // 256-color basic approximation
        const idx = codes[i + 2];
        if (idx < 8) fg = ANSI_COLORS[30 + idx];
        else if (idx < 16) fg = ANSI_COLORS[90 + (idx - 8)];
        i += 2;
      }
    }
    lastIdx = re.lastIndex;
  }

  if (lastIdx < cleaned.length) {
    const tail = cleaned.slice(lastIdx);
    if (fg || bold || dim) {
      nodes.push(
        <span
          key={key++}
          style={{
            color: fg,
            fontWeight: bold ? 600 : undefined,
            opacity: dim ? 0.65 : undefined,
          }}
        >
          {tail}
        </span>,
      );
    } else {
      nodes.push(tail);
    }
  }

  return <>{nodes}</>;
}
