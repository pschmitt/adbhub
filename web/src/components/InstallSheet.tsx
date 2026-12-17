import { useEffect, useState } from "preact/hooks";
import "./InstallSheet.css";
import { BtnIcon } from "../icons";

interface BeforeInstallPromptEvent extends Event {
  prompt(): Promise<void>;
  userChoice: Promise<{ outcome: "accepted" | "dismissed" }>;
}

type State = "waiting" | "ready" | "manual" | "installing" | "installed";

/** Where the install option lives when the browser offers no prompt. */
function manualSteps(): string {
  const ua = navigator.userAgent;
  if (/iPhone|iPad|iPod/.test(ua)) return "Tap Share, then “Add to Home Screen”.";
  if (/Firefox/.test(ua)) {
    return /Android/.test(ua)
      ? "Open the ⋮ menu and choose “Add to home screen”."
      : "Firefox on the desktop cannot install web apps; use Chrome or Edge.";
  }
  if (/Android/.test(ua)) return "Open Chrome's ⋮ menu and choose “Add to home screen” → Install.";
  return "Use the install icon at the right end of the address bar, or the browser menu → “Install page as app”.";
}

/**
 * Shown on a remote app's (or a whole device's, with no `pkg`) page opened
 * with `?install=1` ("Install as app"):
 * the browser only offers to install the page it shows, so this page asks
 * for the tap Chrome's install dialog needs, before any stream starts.
 */
export function InstallSheet({ device, pkg, onOpen }: { device: string; pkg?: string; onOpen: () => void }) {
  const [event, setEvent] = useState<BeforeInstallPromptEvent | null>(null);
  const [state, setState] = useState<State>("waiting");
  // A remote app's title is "Label (device)"; a device's is its own name.
  const label = pkg ? document.title.replace(/\s*\([^)]*\)\s*$/, "") || pkg : document.title || device;
  const icon = pkg
    ? `/app/${encodeURIComponent(device)}/${encodeURIComponent(pkg)}/icon.png?v=3`
    : `/dev/${encodeURIComponent(device)}/icon.png?v=1`;

  useEffect(() => {
    const onPrompt = (e: Event) => {
      e.preventDefault();
      setEvent(e as BeforeInstallPromptEvent);
      setState((s) => (s === "installed" ? s : "ready"));
    };
    const onInstalled = () => setState("installed");
    window.addEventListener("beforeinstallprompt", onPrompt);
    window.addEventListener("appinstalled", onInstalled);
    // Chrome fires the event shortly after load, or not at all (already
    // installed, or a browser without it).
    const timer = window.setTimeout(() => setState((s) => (s === "waiting" ? "manual" : s)), 2500);
    return () => {
      window.removeEventListener("beforeinstallprompt", onPrompt);
      window.removeEventListener("appinstalled", onInstalled);
      window.clearTimeout(timer);
    };
  }, []);

  const install = async () => {
    if (!event) return;
    setState("installing");
    await event.prompt();
    const { outcome } = await event.userChoice;
    setEvent(null);
    setState(outcome === "accepted" ? "installed" : "manual");
  };

  return (
    <div class="install-sheet">
      <div class="install-card">
        <img class="install-icon" src={icon} alt="" />
        <h1>{label}</h1>
        <p class="install-sub">
          {pkg ? `${device} · ${pkg}` : device}
        </p>
        {state === "installed" ? (
          <p class="install-done">Installed. Open it from your home screen or app list.</p>
        ) : (
          <>
            <p class="install-text">
              {pkg
                ? `Install it as an app: it opens straight into ${label} on ${device}, in its own window and with its own icon.`
                : `Install it as an app: it opens straight into the screen of ${label}, in its own window and with its own icon.`}
            </p>
            <button
              class="btn primary install-btn"
              disabled={state !== "ready"}
              onClick={() => void install()}
            >
              <BtnIcon name="download" busy={state === "waiting" || state === "installing"} />
              {state === "waiting" || state === "installing" ? "Preparing…" : "Install"}
            </button>
            {state === "manual" && (
              <p class="install-manual">
                The browser did not offer an install prompt (already installed?). {manualSteps()}
              </p>
            )}
          </>
        )}
        <button class="install-link" onClick={onOpen}>
          <BtnIcon name="external" />
          {state === "installed" ? "Open it here" : "Open without installing"}
        </button>
      </div>
    </div>
  );
}
