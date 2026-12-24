import type { JSX, CSSProperties } from "preact";
import { type AnsiSpan, type AnsiStyle, parseAnsi } from "./ansi";

function cssFor(st: AnsiStyle): CSSProperties | undefined {
  let fg = st.fg;
  let bg = st.bg;
  if (st.inverse) {
    [fg, bg] = [bg ?? "#0a0c10", fg ?? "#e2e8f0"];
  }
  const css: CSSProperties = {};
  if (fg) css.color = fg;
  if (bg) css.backgroundColor = bg;
  if (st.bold) css.fontWeight = 700;
  if (st.dim) css.opacity = 0.65;
  if (st.italic) css.fontStyle = "italic";
  if (st.underline) css.textDecoration = "underline";
  return Object.keys(css).length ? css : undefined;
}

/** Renders already parsed spans (lets callers cache the parse). */
export function AnsiSpans({ spans }: { spans: AnsiSpan[] }): JSX.Element {
  return (
    <>
      {spans.map((s, i) => {
        const css = cssFor(s.style);
        return css ? (
          <span key={i} style={css}>
            {s.text}
          </span>
        ) : (
          s.text
        );
      })}
    </>
  );
}

/** Renders ANSI SGR text as styled spans; other escape sequences are stripped. */
export function AnsiText({ text }: { text: string }): JSX.Element {
  return <AnsiSpans spans={parseAnsi(text)} />;
}
