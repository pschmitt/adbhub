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
