import type { JSX } from "preact";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";

export interface PaletteEntry {
  /** Stable key. */
  id: string;
  section: string;
  label: string;
  /** Extra words to match (package names, synonyms). */
  keywords?: string;
  /** Right-hand hint: a shortcut, a state, a package name. */
  hint?: string;
  icon?: JSX.Element;
  run: () => void;
}

/** Every word of the query must occur in the label or the keywords. */
function matches(entry: PaletteEntry, words: string[]): number {
  const label = entry.label.toLowerCase();
  const hay = `${label} ${entry.section.toLowerCase()} ${(entry.keywords ?? "").toLowerCase()}`;
  let score = 0;
  for (const w of words) {
    const i = hay.indexOf(w);
    if (i < 0) return -1;
    // Prefer hits in the label, and at its start.
    score += label.startsWith(w) ? 3 : label.includes(w) ? 2 : 1;
  }
  return score;
}

/** Ctrl-K command palette: search actions, devices, apps and views. */
export function CommandPalette({ entries, onClose }: { entries: PaletteEntry[]; onClose: () => void }) {
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  useEffect(() => inputRef.current?.focus(), []);

  const shown = useMemo(() => {
    const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
    if (!words.length) return entries;
    return entries
      .map((e, i) => ({ e, i, s: matches(e, words) }))
      .filter((x) => x.s >= 0)
      .sort((a, b) => b.s - a.s || a.i - b.i)
      .map((x) => x.e);
  }, [entries, query]);

  useEffect(() => setActive(0), [query]);
  useEffect(() => {
    listRef.current
      ?.querySelector(`[data-index="${active}"]`)
      ?.scrollIntoView({ block: "nearest" });
  }, [active]);

  const run = (entry: PaletteEntry | undefined) => {
    if (!entry) return;
    onClose();
    entry.run();
  };

  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === "ArrowDown" || (e.ctrlKey && e.key === "n")) {
      e.preventDefault();
      setActive((a) => Math.min(a + 1, shown.length - 1));
    } else if (e.key === "ArrowUp" || (e.ctrlKey && e.key === "p")) {
      e.preventDefault();
      setActive((a) => Math.max(a - 1, 0));
    } else if (e.key === "Enter") {
      e.preventDefault();
      run(shown[active]);
    } else if (e.key === "Escape") {
      e.preventDefault();
      onClose();
    }
    e.stopPropagation();
  };

  // Section headers only where the section changes.
  let lastSection = "";
  return (
    <div class="modal-backdrop palette-backdrop" onPointerDown={(e) => e.target === e.currentTarget && onClose()}>
      <div class="palette" role="dialog" aria-label="Command palette">
        <div class="palette-input">
          <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="7" /><path d="m20 20-3.5-3.5" /></svg>
          <input
            ref={inputRef}
            type="text"
            placeholder="Search actions, devices, apps…"
            value={query}
            onInput={(e) => setQuery((e.target as HTMLInputElement).value)}
            onKeyDown={onKeyDown}
            spellcheck={false}
            autocomplete="off"
          />
          <kbd>Esc</kbd>
        </div>
        <div class="palette-list" ref={listRef} role="listbox">
          {shown.length === 0 && <div class="palette-empty">Nothing matches “{query}”</div>}
          {shown.map((entry, i) => {
            const header = !query.trim() && entry.section !== lastSection;
            lastSection = entry.section;
            return (
              <>
                {header && <div class="palette-section">{entry.section}</div>}
                <button
                  key={entry.id}
                  data-index={i}
                  role="option"
                  aria-selected={i === active}
                  class="palette-item"
                  onMouseMove={() => i !== active && setActive(i)}
                  onClick={() => run(entry)}
                >
                  <span class="palette-icon">{entry.icon}</span>
                  <span class="palette-label">{entry.label}</span>
                  <span class="palette-hint">{query.trim() ? entry.section : entry.hint}</span>
                </button>
              </>
            );
          })}
        </div>
        <div class="palette-foot">
          <span><kbd>↑</kbd><kbd>↓</kbd> navigate</span>
          <span><kbd>Enter</kbd> run</span>
          <span><kbd>Ctrl</kbd><kbd>K</kbd> toggle</span>
        </div>
      </div>
    </div>
  );
}
