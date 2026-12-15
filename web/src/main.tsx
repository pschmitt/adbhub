import { render } from "preact";
import { App } from "./App";
import "./styles.css";

// Register scoped service worker (root /sw.js or per-remote-app /app/<dev>/<pkg>/sw.js)
if ("serviceWorker" in navigator) {
  const swMeta = document.querySelector<HTMLMetaElement>('meta[name="adbhub-sw"]');
  const swUrl = swMeta?.content || "/sw.js";
  navigator.serviceWorker.register(swUrl).catch(() => {});
}

render(<App />, document.getElementById("app")!);
