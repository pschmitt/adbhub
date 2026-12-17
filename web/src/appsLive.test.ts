// Run with: node --test src/appsLive.test.ts
import assert from "node:assert/strict";
import { test } from "node:test";
import { affects, appIconUrl, bumpIcons, toastsFor } from "./appsLive.ts";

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
