// Run with: node --test src/apkDrop.test.ts
import assert from "node:assert/strict";
import { test } from "node:test";
import {
  classify,
  contentsText,
  dropTarget,
  fmtSize,
  installQuery,
  isBlocked,
  issuesOf,
  kindOf,
  relationText,
  tokensFor,
  versionText,
  type PackageInfo,
} from "./apkDrop.ts";

test("kinds by extension", () => {
  assert.equal(kindOf("a.APK"), "apk");
  assert.equal(kindOf("a.xapk"), "bundle");
  assert.equal(kindOf("a.apks"), "bundle");
  assert.equal(kindOf("a.txt"), "other");
  assert.equal(kindOf("apk"), "other");
});

test("classify keeps APKs and bundles and explains the rest", () => {
  const r = classify([
    { name: "a.apk", size: 1 },
    { name: "b.txt", size: 1 },
    { name: "c.xapk", size: 1 },
  ]);
  assert.deepEqual(r.apks.map((f) => f.name), ["a.apk", "c.xapk"]);
  assert.equal(r.skipped, "b.txt is not an APK or a split bundle (.apk, .apks, .xapk, .apkm)");
  assert.equal(r.allSkipped, false);
  assert.equal(classify([{ name: "x.apkm", size: 1 }]).allSkipped, false);
  const many = classify([
    { name: "a", size: 0, dir: true },
    { name: "b.zip", size: 1 },
  ]);
  assert.match(many.skipped ?? "", /2 dropped items/);
  assert.equal(classify([{ name: "d.apk", size: 0, dir: true }]).allSkipped, true);
  assert.match(classify([{ name: "d", size: 0, dir: true }]).skipped ?? "", /folder/);
});

const pkg = (over: Partial<PackageInfo> = {}): PackageInfo => ({
  package: "com.x.app",
  label: "X",
  version_name: "1.2",
  version_code: 42,
  min_sdk: 21,
  target_sdk: 34,
  abis: [],
  permissions: [],
  kind: "apks",
  icon: null,
  parts: [
    { name: "base.apk", size: 1024 * 1024, split: null },
    { name: "split_de.apk", size: 1024, split: "config.de" },
    { name: "split_fr.apk", size: 1024, split: "config.fr" },
  ],
  obbs: [{ name: "m.obb", size: 1024 }],
  notes: [],
  ...over,
});

const device = (relation: "new" | "update" | "same" | "downgrade", over = {}) => ({
  id: "p11",
  sdk: 34,
  abis: [],
  installed: relation === "new" ? null : { version_code: 40, version_name: "1.1" },
  relation,
  warnings: ["w"],
  problems: [],
  plan: { parts: ["base.apk", "split_de.apk"], skipped: [], bytes: 1024 * 1024 + 1024 },
  ...over,
});

test("what an upload says about itself and the device", () => {
  assert.equal(versionText(pkg()), "1.2 (42)");
  assert.equal(versionText(pkg({ version_name: null, version_code: null })), "unknown version");
  assert.equal(relationText(pkg()), "");
  assert.equal(relationText(pkg({ device: device("new") })), "New install of 1.2 (42)");
  assert.equal(relationText(pkg({ device: device("update") })), "Update 1.1 (40) → 1.2 (42)");
  assert.match(relationText(pkg({ device: device("downgrade") })), /^Downgrade 1\.1 \(40\)/);
  assert.match(relationText(pkg({ device: device("same") })), /^Same version/);
  assert.equal(contentsText(pkg()), "3 APKs, 1 expansion file (1.0 MB)");
  assert.equal(contentsText(pkg({ device: device("new") })), "2 APKs of 3, 1 expansion file (1.0 MB)");
});

test("problems come before warnings and block the install", () => {
  const p = pkg({ device: device("new", { problems: ["no base"], warnings: ["old API"] }) });
  assert.deepEqual(issuesOf(p), [
    { level: "problem", text: "no base" },
    { level: "warning", text: "old API" },
  ]);
  assert.ok(isBlocked(p));
  assert.ok(!isBlocked(pkg({ device: device("new") })));
  assert.deepEqual(issuesOf(pkg()), []);
});

test("a retry keeps the uploads of the failed apps only", () => {
  const uploads = [
    { token: "a", packages: [pkg({ package: "one" })] },
    { token: "b", packages: [pkg({ package: "two" })] },
    { packages: [pkg({ package: "three" })] },
  ];
  assert.deepEqual(tokensFor(uploads, new Set(["two"])), { keep: ["b"], drop: ["a"] });
  assert.equal(installQuery(["a", "b"], { downgrade: true, grant: false }), "stage=a&stage=b&downgrade=1");
  assert.equal(installQuery(["a"], { downgrade: false, grant: true }), "stage=a&grant=1");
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
