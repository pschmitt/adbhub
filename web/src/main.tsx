import { render } from "preact";
import { App } from "./App";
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

render(<App />, document.getElementById("app")!);
