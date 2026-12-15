import { useEffect, useState } from "preact/hooks";
import { isStandalone } from "../install";
import { currentSubscription, ensureSubscription, pushCall, pushSupported, saveSubscription } from "../push";

/** Turned off by hand in this installed app: do not switch it back on. */
/** Subscriptions already sent to the hub in this page's life: the toggle
 * mounts again whenever the floating nav shows, which re-saved every time. */
const saved = new Set<string>();

const optOutKey = (deviceId: string, pkg: string) => `adbhub.notify.off.${deviceId}.${pkg}`;

/**
 * Bell toggle in a standalone remote-app PWA: subscribes this app's service
 * worker to Web Push, so adbhub forwards the notifications the app raises on
 * the device hosting it, and only those. An installed app forwards by
 * default: it subscribes on its own (asking for permission at the first tap
 * when the browser needs a gesture) unless it was switched off here.
 */
export function NotifyToggle({ deviceId, pkg }: { deviceId: string; pkg: string }) {
  const [on, setOn] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Re-register an existing subscription: heals a server that lost it.
  // In an installed app, subscribe by default unless switched off here.
  useEffect(() => {
    if (!pushSupported()) return;
    let cleanup = () => {};
    void (async () => {
      let sub = await currentSubscription();
      if (sub && Notification.permission === "granted") {
        const k = `${deviceId}\n${pkg}\n${sub.endpoint}`;
        if (!saved.has(k)) {
          // The hub drops a subscription the push service calls gone; the
          // browser keeps it and would never hear anything again. Not known
          // to the hub: start over with a fresh one (unless switched off).
          const known = await pushCall("status", deviceId, sub.endpoint)
            .then((r) => r.json() as Promise<{ subscribed?: boolean }>)
            .then((r) => r.subscribed === true)
            .catch(() => true);
          if (!known) {
            if (localStorage.getItem(optOutKey(deviceId, pkg)) === "1") return;
            await sub.unsubscribe().catch(() => false);
            sub = await ensureSubscription();
          }
          await saveSubscription(deviceId, sub, { app: pkg });
          saved.add(`${deviceId}\n${pkg}\n${sub.endpoint}`);
        }
        setOn(true);
        return;
      }
      if (!isStandalone() || localStorage.getItem(optOutKey(deviceId, pkg)) === "1") return;
      if (Notification.permission === "denied") return;
      const subscribe = async () => {
        await saveSubscription(deviceId, await ensureSubscription(), { app: pkg });
        setOn(true);
      };
      if (Notification.permission === "granted") {
        await subscribe();
        return;
      }
      // Browsers only show the permission prompt after a user gesture.
      const onTap = () => {
        cleanup();
        void subscribe().catch((err) => setError(err instanceof Error ? err.message : String(err)));
      };
      window.addEventListener("pointerup", onTap, { once: true, capture: true });
      window.addEventListener("keydown", onTap, { once: true, capture: true });
      cleanup = () => {
        window.removeEventListener("pointerup", onTap, { capture: true });
        window.removeEventListener("keydown", onTap, { capture: true });
      };
    })().catch(() => {});
    return () => cleanup();
  }, [deviceId, pkg]);

  if (!pushSupported()) return null;

  const toggle = async () => {
    setBusy(true);
    setError(null);
    try {
      if (on) {
        const sub = await currentSubscription();
        if (sub) {
          await pushCall("unsubscribe", deviceId, sub.endpoint);
          await sub.unsubscribe();
        }
        localStorage.setItem(optOutKey(deviceId, pkg), "1");
        setOn(false);
      } else {
        await saveSubscription(deviceId, await ensureSubscription(), { app: pkg });
        localStorage.removeItem(optOutKey(deviceId, pkg));
        setOn(true);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <button
      class={on ? "btn icon-only active" : "btn icon-only"}
      title={error ?? (on ? "Forwarding this app's notifications (tap to stop)" : "Forward this app's notifications")}
      disabled={busy}
      onClick={() => void toggle()}
    >
      <BellIcon on={on} />
    </button>
  );
}

export function BellIcon({ on }: { on: boolean }) {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill={on ? "currentColor" : "none"} stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
      <path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9" />
      <path d="M10.3 21a1.94 1.94 0 0 0 3.4 0" />
      {!on && <line x1="2" y1="2" x2="22" y2="22" />}
    </svg>
  );
}
