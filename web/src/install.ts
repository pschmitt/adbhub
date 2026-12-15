import { useEffect, useState } from "preact/hooks";
import { toast } from "./toast";

/**
 * Installing adbhub itself as an app. Chrome fires `beforeinstallprompt`
 * once, early, when the page is installable: keep it (this module is
 * imported by main.tsx before anything renders) so an install button can
 * use it later. Firefox and Safari never fire it.
 */
interface BeforeInstallPromptEvent extends Event {
  prompt: () => Promise<void>;
  userChoice: Promise<{ outcome: "accepted" | "dismissed" }>;
}

let deferred: BeforeInstallPromptEvent | null = null;
const listeners = new Set<(can: boolean) => void>();

function emit() {
  for (const l of listeners) l(deferred !== null);
}

/** True when the page already runs as an installed app. */
export function isStandalone(): boolean {
  return (
    window.matchMedia("(display-mode: standalone)").matches ||
    window.matchMedia("(display-mode: window-controls-overlay)").matches ||
    (navigator as Navigator & { standalone?: boolean }).standalone === true
  );
}

window.addEventListener("beforeinstallprompt", (e) => {
  e.preventDefault();
  deferred = e as BeforeInstallPromptEvent;
  emit();
});

window.addEventListener("appinstalled", () => {
  deferred = null;
  emit();
  toast("adbhub is installed", "ok");
});

/** Whether the browser currently offers to install adbhub. */
export function useInstallable(): boolean {
  const [can, setCan] = useState(deferred !== null && !isStandalone());
  useEffect(() => {
    const l = (v: boolean) => setCan(v && !isStandalone());
    listeners.add(l);
    return () => {
      listeners.delete(l);
    };
  }, []);
  return can;
}

/** Show the browser's install dialog. */
export async function promptInstall() {
  const ev = deferred;
  if (!ev) {
    toast("Use the browser menu to install adbhub (Install app / Add to Home screen)", "info");
    return;
  }
  await ev.prompt();
  const { outcome } = await ev.userChoice;
  // A prompt can only be shown once.
  deferred = null;
  emit();
  if (outcome === "dismissed") toast("Installation cancelled", "info");
}
