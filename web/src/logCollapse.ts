/**
 * A key for log lines that name a Nix store path, with the path blanked out,
 * so a flood of "copying path ..." / "path ... is required, but there is no
 * substituter ..." lines (one per APK, hundreds in a row) can be shown as one
 * line with a count. Null for lines that name no store path: those are never
 * collapsed (a repeated ordinary line is information).
 */
export function collapseKey(plain: string): string | null {
  const key = plain.replace(/\/nix\/store\/[0-9a-z]{32}-[^\s'"]*/g, "<path>");
  return key === plain ? null : key;
}

/** The shown text of a collapsed run: the first line and how often its pattern came. */
export function collapsedText(first: string, count: number): string {
  return count > 1 ? `${first}  (x${count})` : first;
}
