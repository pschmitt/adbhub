import { useEffect, useState } from "preact/hooks";
import { currentSubscription, ensureSubscription, pushCall, pushSupported, saveSubscription } from "../push";

/**
 * Bell toggle in a standalone remote-app PWA: subscribes this app's service
 * worker to Web Push, so adbhub forwards the notifications the app raises on
 * the device hosting it, and only those.
 */
export function NotifyToggle({ deviceId, pkg }: { deviceId: string; pkg: string }) {
  const [on, setOn] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Re-register an existing subscription: heals a server that lost it.
  useEffect(() => {
    if (!pushSupported()) return;
    void (async () => {
      const sub = await currentSubscription();
      if (sub && Notification.permission === "granted") {
        await saveSubscription(deviceId, sub, { app: pkg });
        setOn(true);
      }
    })().catch(() => {});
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
        setOn(false);
      } else {
        await saveSubscription(deviceId, await ensureSubscription(), { app: pkg });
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
