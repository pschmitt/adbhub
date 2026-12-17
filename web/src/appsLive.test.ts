// Run with: node --test src/appsLive.test.ts
import assert from "node:assert/strict";
import { test } from "node:test";
import { affects, appIconUrl, bumpIcons, noteGeneration, onIconGeneration, toastsFor } from "./appsLive.ts";

const app = (package_: string, label: string) => ({ package: package_, label });

test("toasts name installed and removed apps", () => {
  assert.deepEqual(toastsFor({ device: "p", added: [app("a", "Alpha")] }, "Pixel 5"), [
    "Installed Alpha on Pixel 5",
  ]);
  assert.deepEqual(
    toastsFor(
      { device: "p", added: [app("a", "Alpha")], removed: [app("b", "Beta"), app("c", "")] },
      "Pixel 5",
    ),
    ["Installed Alpha on Pixel 5", "Removed Beta, c on Pixel 5"],
  );
});

test("updates and bare reloads make no toast", () => {
  assert.deepEqual(toastsFor({ device: "p", updated: [app("a", "Alpha")] }, "Pixel 5"), []);
  assert.deepEqual(toastsFor({ device: null }, "Pixel 5"), []);
});

test("many apps are summed up", () => {
  const added = ["A", "B", "C", "D", "E"].map((l) => app(l.toLowerCase(), l));
  assert.deepEqual(toastsFor({ device: "p", added }, "Tab"), ["Installed A, B, C and 2 more on Tab"]);
});

test("only the selected device (or a reload for all) reloads", () => {
  assert.equal(affects({ device: "p" }, "p"), true);
  assert.equal(affects({ device: "p" }, "q"), false);
  assert.equal(affects({ device: null }, "q"), true);
  assert.equal(affects({ device: "p" }, null), false);
});

test("an updated app gets a new icon address", () => {
  const before = appIconUrl("p", "org.a");
  assert.ok(before.endsWith("icon.png?v=3"));
  bumpIcons("p", [app("org.a", "A")]);
  assert.ok(appIconUrl("p", "org.a").endsWith("icon.png?v=3&r=1"));
  assert.equal(appIconUrl("p", "org.b"), appIconUrl("p", "org.b"));
  assert.ok(!appIconUrl("q", "org.a").includes("&r="));
});

test("a new list generation changes every icon address of the device", () => {
  let calls = 0;
  const off = onIconGeneration(() => calls++);
  assert.ok(appIconUrl("wd3", "org.a").endsWith("icon.png?v=3"));
  assert.equal(noteGeneration("wd3", 2), true);
  assert.ok(appIconUrl("wd3", "org.a").endsWith("icon.png?v=3&g=2"));
  assert.ok(appIconUrl("other", "org.a").endsWith("icon.png?v=3"));
  // The same or an older generation (a replayed event) changes nothing.
  assert.equal(noteGeneration("wd3", 2), false);
  assert.equal(noteGeneration("wd3", 1), false);
  assert.equal(noteGeneration(null, 5), false);
  assert.equal(calls, 1);
  off();
});
