import assert from "node:assert/strict";
import test from "node:test";
import { type AppJob, dismissJob, initJobs, isDismissed, jobOk, jobProgress, takeFinished, upsertJob } from "./appJobs.ts";

const job = (id: string, done: boolean, ok = true): AppJob => ({
  id,
  device: "p11",
  action: "uninstall",
  done,
  started: 0,
  items: [
    { package: "a.b", state: done ? "done" : "running", ok: done && ok, output: "" },
    { package: "c.d", state: done ? "done" : "pending", ok: done, output: "" },
  ],
});

test("a job that ended before the page opened is old news", () => {
  initJobs([job("old", true)]);
  assert.deepEqual(takeFinished("p11", null), []);
  assert.ok(isDismissed("old"));
});

test("a running job ends once: its effect is taken a single time", () => {
  initJobs([job("run", false)]);
  assert.deepEqual(takeFinished("p11", null), []);
  upsertJob(job("run", true));
  assert.equal(takeFinished("p11", "run").length, 0, "its dialog is open: played on close");
  const got = takeFinished("p11", null);
  assert.deepEqual(got.map((j) => j.id), ["run"]);
  assert.deepEqual(takeFinished("p11", null), []);
});

test("only the selected device's jobs are taken", () => {
  upsertJob({ ...job("other", true), device: "zf10" });
  assert.deepEqual(takeFinished("p11", null), []);
  assert.equal(takeFinished("zf10", null).length, 1);
});

test("progress, outcome and dismissal", () => {
  const j = job("x", false);
  assert.equal(jobProgress(j), 0);
  assert.equal(jobProgress(job("y", true)), 2);
  assert.ok(jobOk(job("y", true)));
  assert.ok(!jobOk(job("z", true, false)));
  dismissJob("x");
  assert.ok(isDismissed("x"));
});
