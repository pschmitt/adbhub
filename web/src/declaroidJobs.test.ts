import assert from "node:assert/strict";
import { test } from "node:test";
import {
  type DeclaroidJob,
  dismissDeclaroidJob,
  initDeclaroidJobs,
  isDeclaroidDismissed,
  jobFailed,
  jobProgress,
  jobRows,
  latestJob,
  runningItem,
  runningJob,
  upsertDeclaroidJob,
} from "./declaroidJobs.ts";

const job = (id: string, over: Partial<DeclaroidJob> = {}): DeclaroidJob => ({
  id,
  device: "d1",
  spec: { only: ["install"], packages: [], enforce_only: [] },
  items: [
    { package: "com.a", label: "A", phase: "install", state: "ok", error: "" },
    { package: "com.b", label: "B", phase: "install", state: "waiting", error: "" },
  ],
  done: false,
  ok: false,
  started: 100,
  ...over,
});

test("progress counts finished items, failures are listed", () => {
  const j = job("x", {
    items: [
      { package: "a.b", label: "", phase: "", state: "error", error: "boom" },
      { package: "c.d", label: "", phase: "", state: "ok", error: "" },
      { package: "e.f", label: "", phase: "", state: "running", error: "" },
    ],
  });
  assert.equal(jobProgress(j), 2);
  assert.deepEqual(jobFailed(j).map((i) => i.error), ["boom"]);
});

test("a running job is found per device and per package", () => {
  upsertDeclaroidJob(job("r1"));
  assert.equal(runningJob("d1")?.id, "r1");
  assert.equal(runningItem("d1", "com.b")?.state, "waiting");
  assert.equal(runningItem("d1", "com.zzz"), undefined);
  assert.equal(runningJob("other"), undefined);
  upsertDeclaroidJob(job("r1", { done: true, ok: true }));
  assert.equal(runningJob("d1"), undefined);
});

test("jobs that ended before the page opened are not toasted", () => {
  initDeclaroidJobs([job("old", { done: true, ok: true, device: "d2", started: 1 })]);
  assert.equal(isDeclaroidDismissed("old"), true);
  initDeclaroidJobs([job("live", { device: "d2", started: 2 })]);
  assert.equal(isDeclaroidDismissed("live"), false);
  assert.equal(latestJob("d2")?.id, "live");
  dismissDeclaroidJob("live");
  assert.equal(isDeclaroidDismissed("live"), true);
});

test("a run with no plan yet is shown from its own items", () => {
  const j = job("rows", {
    spec: { only: ["enforce"], packages: [], enforce_only: ["com.a"] },
    items: [
      { package: "com.a", label: "Withings", phase: "", state: "waiting", error: "" },
      { package: "com.b", label: "B", phase: "install", state: "running", error: "" },
      { package: "com.c", label: "C", phase: "uninstall", state: "ok", error: "" },
    ],
  });
  assert.deepEqual(
    jobRows(j).map((r) => [r.package, r.action]),
    [
      ["com.a", "extra"],
      ["com.b", "install"],
      ["com.c", "remove"],
    ],
  );
});
