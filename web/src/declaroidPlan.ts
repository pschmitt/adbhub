/** A plan older than this is re-made before an enforce is offered for confirmation. */
export const PLAN_MAX_AGE_MS = 5 * 60 * 1000;

/** Never an enforce candidate: adbhub's own helper app (the hub refuses it too). */
const PROTECTED_PKGS = new Set(["dev.pschmitt.adbhub.helper"]);

export function isProtectedPkg(pkg: string): boolean {
  return PROTECTED_PKGS.has(pkg);
}

/** Whether a plan made at `plannedAt` (ms, null: never) is too old to confirm a removal against. */
export function planIsStale(plannedAt: number | null, now: number): boolean {
  return plannedAt === null || now - plannedAt > PLAN_MAX_AGE_MS;
}

/** Label of the enforce entry in the apply menu: the numbers match the chips. */
export function enforceLabel(pending: number, removals: number): string {
  return `Apply with enforce (${pending} + remove ${removals})`;
}

/** Subtitle of the Apps section: what its count is made of. */
export function appsBreakdown(parts: { install: number; update: number; remove: number; extra: number; keep: number; kept: number }): string {
  const list: [number, string][] = [
    [parts.install, "to install"],
    [parts.update, "to update"],
    [parts.remove, "to remove"],
    [parts.extra, "not in the config"],
    [parts.keep, "unchanged"],
    [parts.kept, "kept"],
  ];
  return list
    .filter(([n]) => n > 0)
    .map(([n, t]) => `${n} ${t}`)
    .join(" · ");
}
