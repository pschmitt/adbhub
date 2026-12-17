import assert from "node:assert/strict";
import { test } from "node:test";
import {
  actionsFor,
  confirmText,
  fdroidRepoUrl,
  fmtBytes,
  githubRepo,
  safeUrl,
  statusChip,
  storeLinks,
} from "./declaroidDetail.ts";

const base = { installed: true, disabled: false, protectedPkg: false };

test("a missing app can only be installed", () => {
  assert.deepEqual(actionsFor({ ...base, action: "install", installed: false }), { primary: ["install"], more: [], danger: [] });
});

test("an outdated app updates or is uninstalled through the hub", () => {
  const a = actionsFor({ ...base, action: "update" });
  assert.deepEqual(a.primary, ["update", "launch"]);
  assert.deepEqual(a.danger, ["clear_data", "uninstall"]);
});

test("removals and apps outside the config go through declaroid", () => {
  assert.ok(actionsFor({ ...base, action: "remove" }).danger.includes("remove_cfg"));
  assert.ok(actionsFor({ ...base, action: "extra" }).danger.includes("enforce"));
  assert.ok(!actionsFor({ ...base, action: "extra" }).danger.includes("uninstall"));
});

test("a configured, unchanged app is uninstalled through the hub; a disabled one can be enabled", () => {
  const a = actionsFor({ ...base, action: "keep", disabled: true });
  assert.ok(a.danger.includes("uninstall"));
  assert.ok(a.more.includes("enable") && !a.more.includes("disable"));
  assert.ok(actionsFor({ ...base, action: "kept" }).danger.includes("uninstall"));
});

test("the helper gets no action at all", () => {
  for (const action of ["keep", "extra", "remove", "update", "install"]) {
    assert.deepEqual(actionsFor({ ...base, action, protectedPkg: true }), { primary: [], more: [], danger: [] });
  }
});

test("only web addresses become links", () => {
  assert.equal(safeUrl("javascript:alert(1)"), null);
  assert.equal(safeUrl("file:///etc/passwd"), null);
  assert.equal(safeUrl("https://f-droid.org/x"), "https://f-droid.org/x");
  assert.equal(safeUrl(42), null);
});

test("store links per source", () => {
  assert.equal(storeLinks("a.b", "gplay", null, null)[0].href, "https://play.google.com/store/apps/details?id=a.b");
  assert.equal(storeLinks("a.b", "fdroid", {}, null)[0].href, "https://f-droid.org/packages/a.b/");
  assert.equal(storeLinks("a.b", "izzyondroid", null, null)[0].href, "https://apt.izzysoft.de/fdroid/index/apk/a.b");
  const gh = storeLinks("a.b", "github", { repo: "o/r" }, { version: "v1.2" });
  assert.deepEqual(gh.map((l) => l.href), ["https://github.com/o/r", "https://github.com/o/r/releases/tag/v1.2"]);
  assert.equal(storeLinks("a.b", "url", { url: "javascript:x" }, null).length, 0);
});

test("a custom F-Droid repo links the repo, not f-droid.org", () => {
  const lock = { url: "https://app.futo.org/fdroid/repo/keyboard-1.apk" };
  assert.equal(fdroidRepoUrl("fdroid", {}, lock), "https://app.futo.org/fdroid/repo");
  assert.equal(storeLinks("a.b", "fdroid", {}, lock)[0].href, "https://app.futo.org/fdroid/repo");
  assert.equal(fdroidRepoUrl("fdroid", { fdroid_repo: { url: "https://r.example/repo/" } }, null), "https://r.example/repo");
});

test("the GitHub repo comes from the config or the locked URL", () => {
  assert.equal(githubRepo({ repo: "o/r" }, null), "o/r");
  assert.equal(githubRepo({}, { url: "https://github.com/o/r/releases/download/1/a.apk" }), "o/r");
  assert.equal(githubRepo({ repo: "bad repo" }, null), null);
});

test("status chip wording", () => {
  assert.equal(statusChip("install", "missing").text, "To install");
  assert.equal(statusChip("keep", "disabled").text, "Disabled");
  assert.equal(statusChip("kept", "kept").kind, "keep");
});

test("an uninstall of a configured app warns that apply reinstalls it", () => {
  const t = confirmText("uninstall", { label: "Foo", configured: true, device: "px5" });
  assert.match(t.body, /next Apply installs it again/);
  assert.doesNotMatch(confirmText("uninstall", { label: "Foo", configured: false, device: "px5" }).body, /Apply/);
  assert.match(confirmText("clear_data", { label: "Foo", configured: true, device: "px5" }).body, /logins/);
});

test("byte sizes", () => {
  assert.equal(fmtBytes(null), null);
  assert.equal(fmtBytes(1536), "1.5 KB");
  assert.equal(fmtBytes(50 * 1024 * 1024), "50 MB");
});
