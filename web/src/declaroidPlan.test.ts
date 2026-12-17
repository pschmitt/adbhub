// Run with: node --test src/declaroidPlan.test.ts
import assert from "node:assert/strict";
import { test } from "node:test";
import { PLAN_MAX_AGE_MS, appsBreakdown, enforceLabel, isProtectedPkg, planIsStale } from "./declaroidPlan.ts";

test("a plan is stale when missing or older than the limit", () => {
  const now = 1_000_000_000;
  assert.equal(planIsStale(null, now), true);
  assert.equal(planIsStale(now, now), false);
  assert.equal(planIsStale(now - PLAN_MAX_AGE_MS, now), false);
  assert.equal(planIsStale(now - PLAN_MAX_AGE_MS - 1, now), true);
});

test("the adbhub helper is protected, other apps are not", () => {
  assert.equal(isProtectedPkg("dev.pschmitt.adbhub.helper"), true);
  assert.equal(isProtectedPkg("com.example.app"), false);
});

test("the enforce label and the apps breakdown use the chip numbers", () => {
  assert.equal(enforceLabel(4, 6), "Apply with enforce (4 + remove 6)");
  assert.equal(
    appsBreakdown({ install: 4, update: 0, remove: 0, extra: 6, keep: 47, kept: 1 }),
    "4 to install · 6 not in the config · 47 unchanged · 1 kept",
  );
  assert.equal(appsBreakdown({ install: 0, update: 0, remove: 0, extra: 0, keep: 0, kept: 0 }), "");
});
