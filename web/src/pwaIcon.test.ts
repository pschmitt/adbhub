import assert from "node:assert/strict";
import { test } from "node:test";
import { MAX_ICON_BYTES, baseVersion, iconUrl, rejectIcon, settingsUrl } from "./pwaIcon.ts";

test("urls follow the device or the app, and carry the version", () => {
  assert.equal(settingsUrl("pixel 7:5555"), "/api/devices/pixel%207%3A5555/pwa-icon");
  assert.equal(settingsUrl("p11", "a.b", "/image"), "/api/devices/p11/apps/a.b/pwa-icon/image");
  assert.equal(iconUrl("p11", undefined, "2.3"), "/dev/p11/icon.png?v=2.3");
  assert.equal(iconUrl("p11", "a.b", "3.1"), "/app/p11/a.b/icon.png?v=3.1");
  assert.equal(baseVersion(), "2");
  assert.equal(baseVersion("a.b"), "3");
});

test("only decodable images up to 2 MB are accepted", () => {
  assert.equal(rejectIcon({ type: "image/png", size: 1000 }), null);
  assert.equal(rejectIcon({ type: "image/webp", size: MAX_ICON_BYTES }), null);
  assert.match(rejectIcon({ type: "image/png", size: MAX_ICON_BYTES + 1 }) ?? "", /2 MB/);
  assert.match(rejectIcon({ type: "image/svg+xml", size: 10 }) ?? "", /SVG/);
  assert.match(rejectIcon({ type: "text/plain", size: 10 }) ?? "", /not an image/);
});
