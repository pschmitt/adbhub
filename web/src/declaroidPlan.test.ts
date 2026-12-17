// Run with: node --test src/declaroidPlan.test.ts
import assert from "node:assert/strict";
import { test } from "node:test";
import { PLAN_MAX_AGE_MS, isProtectedPkg, planIsStale } from "./declaroidPlan.ts";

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
