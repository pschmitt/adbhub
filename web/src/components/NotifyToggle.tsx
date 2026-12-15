import { useEffect, useState } from "preact/hooks";
import { isStandalone } from "../install";
import { toast } from "../toast";
import { currentSubscription, ensureSubscription, pushCall, pushSupported, saveSubscription } from "../push";

/** Turned off by hand in this installed app: do not switch it back on. */
/** Subscriptions already sent to the hub in this page's life: the toggle
 * mounts again whenever the floating nav shows, which re-saved every time. */
const saved = new Set<string>();

const optOutKey = (deviceId: string, pkg: string) => `adbhub.notify.off.${deviceId}.${pkg}`;

/**
 * Bell toggle in a standalone remote-app PWA: subscribes this app's service
 * worker to Web Push, so adbhub forwards the notifications the app raises on
 * the device hosting it, and only those. In a browser tab it is opt-in. An
 * installed app always forwards: it subscribes on its own (asking for
 * permission at the first tap when the browser needs a gesture), re-checks
 * whenever it comes back to the foreground, and its service worker renews a
 * subscription the browser replaced.
 */
export function NotifyToggle({ deviceId, pkg }: { deviceId: string; pkg: string }) {
  const [on, setOn] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // An installed app always forwards its app's notifications: no opt-out,
  // and the subscription is checked again whenever the window comes back.
  const enforced = isStandalone();

  /** Makes sure the hub has a working subscription for this app. */
  const sync = async (force: boolean) => {
    if (!enforced && localStorage.getItem(optOutKey(deviceId, pkg)) === "1") return;
    let sub = await currentSubscription();
    if (sub && Notification.permission === "granted") {
      const k = `${deviceId}\n${pkg}\n${sub.endpoint}`;
      if (force || !saved.has(k)) {
        // The hub drops a subscription the push service calls gone; the
        // browser keeps it and would never hear anything again: start over.
        const known = await pushCall("status", deviceId, sub.endpoint)
          .then((r) => r.json() as Promise<{ subscribed?: boolean }>)
          .then((r) => r.subscribed === true)
          .catch(() => true);
        if (!known) {
          await sub.unsubscribe().catch(() => false);
          sub = await ensureSubscription();
          await saveSubscription(deviceId, sub, { app: pkg });
        } else if (!saved.has(k)) {
          await saveSubscription(deviceId, sub, { app: pkg });
        }
        saved.add(`${deviceId}\n${pkg}\n${sub.endpoint}`);
      }
      setOn(true);
      setError(null);
      return;
    }
    if (!enforced && !sub) return; // opt-in in a browser tab
    if (Notification.permission === "denied") {
      setOn(false);
      setError("Notifications are blocked for this app: allow them in the app's settings");
      return;
    }
    if (Notification.permission === "granted") {
      await saveSubscription(deviceId, await ensureSubscription(), { app: pkg });
      setOn(true);
      setError(null);
      return;
    }
    throw new Error("needs-gesture");
  };

  useEffect(() => {
    if (!pushSupported()) return;
    if (enforced) localStorage.removeItem(optOutKey(deviceId, pkg));
    let cleanup = () => {};
    const run = (force: boolean) =>
      sync(force).catch((err) => {
        if (err instanceof Error && err.message === "needs-gesture") {
          // Browsers only show the permission prompt after a user gesture.
          const onTap = () => {
            cleanup();
            void sync(false).catch((e) => setError(e instanceof Error ? e.message : String(e)));
          };
          cleanup();
          window.addEventListener("pointerup", onTap, { once: true, capture: true });
          window.addEventListener("keydown", onTap, { once: true, capture: true });
          cleanup = () => {
            window.removeEventListener("pointerup", onTap, { capture: true });
            window.removeEventListener("keydown", onTap, { capture: true });
          };
        } else {
          setError(err instanceof Error ? err.message : String(err));
        }
      });
    void run(false);
    const onVisible = () => {
      if (enforced && document.visibilityState === "visible") void run(true);
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      cleanup();
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [deviceId, pkg]);

  if (!pushSupported()) return null;

  const toggle = async () => {
    setBusy(true);
    setError(null);
    try {
      if (enforced) {
        // Always on here: a tap checks (and repairs) the subscription.
        await sync(true);
        toast("Notification forwarding is working", "ok");
      } else if (on) {
        const sub = await currentSubscription();
        if (sub) {
          await pushCall("unsubscribe", deviceId, sub.endpoint);
          await sub.unsubscribe();
        }
        localStorage.setItem(optOutKey(deviceId, pkg), "1");
        setOn(false);
      } else {
        localStorage.removeItem(optOutKey(deviceId, pkg));
        await saveSubscription(deviceId, await ensureSubscription(), { app: pkg });
        setOn(true);
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setError(msg);
      toast(msg, "err");
    } finally {
      setBusy(false);
    }
  };

  const title =
    error ??
    (enforced
      ? on
        ? "This app's notifications are forwarded (installed app; tap to check)"
        : "Setting up notification forwarding…"
      : on
        ? "Forwarding this app's notifications (tap to stop)"
        : "Forward this app's notifications");

  return (
    <button class={on ? "btn icon-only active" : "btn icon-only"} title={title} disabled={busy} onClick={() => void toggle()}>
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
