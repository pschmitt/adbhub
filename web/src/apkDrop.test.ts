// Run with: node --test src/apkDrop.test.ts
import assert from "node:assert/strict";
import { test } from "node:test";
import { classify, dropTarget, fmtSize, kindOf } from "./apkDrop.ts";

test("kinds by extension", () => {
  assert.equal(kindOf("a.APK"), "apk");
  assert.equal(kindOf("a.xapk"), "bundle");
  assert.equal(kindOf("a.apks"), "bundle");
  assert.equal(kindOf("a.txt"), "other");
  assert.equal(kindOf("apk"), "other");
});

test("classify keeps APKs and explains the rest", () => {
  const r = classify([
    { name: "a.apk", size: 1 },
    { name: "b.txt", size: 1 },
  ]);
  assert.equal(r.apks.length, 1);
  assert.equal(r.skipped, "b.txt is not an APK");
  assert.equal(r.allSkipped, false);
  const none = classify([{ name: "x.xapk", size: 1 }]);
  assert.ok(none.allSkipped && none.skipped?.includes("split bundle"));
  const many = classify([
    { name: "a", size: 0, dir: true },
    { name: "b.zip", size: 1 },
  ]);
  assert.match(many.skipped ?? "", /2 dropped items/);
  assert.equal(classify([{ name: "d.apk", size: 0, dir: true }]).allSkipped, true);
});

test("sizes and target attributes", () => {
  assert.equal(fmtSize(512), "512 B");
  assert.equal(fmtSize(5 * 1024 * 1024), "5.0 MB");
  assert.deepEqual(dropTarget({ id: "p11", label: "Pixel", online: false }), {
    "data-drop-device": "p11",
    "data-drop-label": "Pixel",
    "data-drop-online": "0",
  });
});
