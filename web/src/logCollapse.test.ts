import assert from "node:assert/strict";
import { test } from "node:test";
import { collapseKey, collapsedText } from "./logCollapse.ts";

const p = (h: string, n: string) => `/nix/store/${h.repeat(32).slice(0, 32)}-${n}`;

test("lines that differ only by store path share a key", () => {
  const a = `error: path '${p("a", "com.bunq.android-1")}' is required, but there is no substituter that can build it`;
  const b = `error: path '${p("b", "org.fdroid.fdroid.apk")}' is required, but there is no substituter that can build it`;
  assert.ok(collapseKey(a));
  assert.equal(collapseKey(a), collapseKey(b));
  const c = `copying path '${p("c", "x.apk")}' to 'ssh-ng://builder'...`;
  assert.notEqual(collapseKey(c), collapseKey(a));
});

test("lines without a store path are never collapsed", () => {
  assert.equal(collapseKey("INF Installing Foo"), null);
  assert.equal(collapseKey("INF Installing Foo"), null);
});

test("declaroid lines that name a store path are not nix noise", () => {
  assert.equal(collapseKey(`INF === Config: ${p("d", "declaroid-config")}/devices/p11.yaml ===`), null);
});

test("the count shows from the second line on", () => {
  assert.equal(collapsedText("line", 1), "line");
  assert.equal(collapsedText("line", 57), "line  (x57)");
});
