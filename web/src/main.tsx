import { render } from "preact";
import { App } from "./App";
import { LiteDialog } from "./components/LiteBadge";
import { startConnectionWatch } from "./connection";
import { ApkDropHost } from "./components/ApkDrop";
import { Toaster } from "./toast";
import "./install";
import "./styles.css";

// Register scoped service worker (root /sw.js or per-remote-app /app/<dev>/<pkg>/sw.js)
if ("serviceWorker" in navigator) {
  const swMeta = document.querySelector<HTMLMetaElement>('meta[name="adbhub-sw"]');
  const swUrl = swMeta?.content || "/sw.js";
  navigator.serviceWorker.register(swUrl).catch(() => {});
}

// When the session has expired the API answers 401 with `x-adbhub-auth: login`:
// reload, so the page navigation goes through the OIDC sign-in again.
const nativeFetch = window.fetch.bind(window);
window.fetch = async (...args: Parameters<typeof fetch>) => {
  const res = await nativeFetch(...args);
  if (res.status === 401 && res.headers.get("x-adbhub-auth") === "login") {
    window.location.reload();
  }
  return res;
};

// An installed app stays open for days; pick up a deploy when it comes back
// to the foreground (and now and then): if the page now names another build
// of the script, reload.
const ownScript = document.querySelector<HTMLScriptElement>('script[type="module"][src]')?.src;
let lastCheck = 0;
async function checkForUpdate() {
  if (!ownScript || document.hidden || Date.now() - lastCheck < 30_000) return;
  lastCheck = Date.now();
  try {
    const res = await nativeFetch(window.location.pathname, { cache: "no-store" });
    if (!res.ok) return;
    const m = (await res.text()).match(/<script[^>]+type="module"[^>]+src="([^"]+)"/);
    if (m && new URL(m[1], window.location.href).href !== ownScript) window.location.reload();
  } catch {
    // offline: try again later
  }
}
document.addEventListener("visibilitychange", () => void checkForUpdate());
window.setInterval(() => void checkForUpdate(), 10 * 60_000);

startConnectionWatch();

render(
  <>
    <App />
    <Toaster />
    <ApkDropHost />
    <LiteDialog />
  </>,
  document.getElementById("app")!,
);
