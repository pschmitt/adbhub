import { useEffect, useRef, useState } from "preact/hooks";
import { isStandalone } from "./install";
import { toast } from "./toast";
import { currentSubscription, ensureSubscription, pushCall, pushSupported, saveSubscription } from "./push";

/** Subscriptions already sent to the hub in this page's life (re-saving every check is noise). */
const saved = new Set<string>();

const optOutKey = (deviceId: string, pkg: string) => `adbhub.notify.off.${deviceId}.${pkg}`;

/** Thrown by a sync that would have to ask for permission without a user gesture. */
class NeedsGesture extends Error {}

export type NotifyStatus = "on" | "off" | "tap" | "blocked" | "error";

export interface NotifyState {
  supported: boolean;
  /** An installed app always forwards: no opt-out, a tap only checks. */
  enforced: boolean;
  status: NotifyStatus;
  busy: boolean;
  /** One calm line for the dialog. */
  text: string;
  /** "Check / repair" in an installed app, "Enable" otherwise. Runs from a tap. */
  check: () => void;
  /** Opt in or out (browser tabs). */
  setOn: (on: boolean) => void;
}

/**
 * Web Push forwarding of one remote app's notifications, for the page's whole
 * life: it subscribes this app's service worker, re-checks when the window
 * comes back, and renews a subscription the browser replaced. In a browser
 * tab it is opt-in; an installed app always forwards.
 *
 * Asking for permission needs a user gesture, and the activation is lost
 * after an await in some browsers: every gesture path therefore calls
 * `Notification.requestPermission()` before anything else. Without a gesture
 * the state is "tap" (a calm hint), never an error.
 */
export function useNotify(deviceId: string, pkg: string): NotifyState {
  const supported = pushSupported();
  const enforced = isStandalone();
  const [on, setOn] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [needsTap, setNeedsTap] = useState(false);
  const [denied, setDenied] = useState(false);
  const [optedOut, setOptedOut] = useState(() => !enforced && localStorage.getItem(optOutKey(deviceId, pkg)) === "1");

  /** Makes sure the hub has a working subscription for this app. */
  const sync = async (force: boolean, gesture: boolean) => {
    if (!enforced && localStorage.getItem(optOutKey(deviceId, pkg)) === "1") return;
    // Before any other await: the gesture's activation is still alive here.
    if (gesture && Notification.permission === "default") await Notification.requestPermission();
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
      setNeedsTap(false);
      setDenied(false);
      setError(null);
      return;
    }
    if (!enforced && !sub) return; // opt-in in a browser tab
    if (Notification.permission === "denied") {
      setOn(false);
      setNeedsTap(false);
      setDenied(true);
      return;
    }
    if (Notification.permission === "granted") {
      await saveSubscription(deviceId, await ensureSubscription(), { app: pkg });
      setOn(true);
      setNeedsTap(false);
      setError(null);
      return;
    }
    throw new NeedsGesture();
  };
  const syncRef = useRef(sync);
  syncRef.current = sync;

  useEffect(() => {
    if (!pushSupported()) return;
    if (enforced) localStorage.removeItem(optOutKey(deviceId, pkg));
    let cleanup = () => {};
    const run = (force: boolean) =>
      syncRef.current(force, false).catch((err) => {
        if (err instanceof NeedsGesture) {
          setNeedsTap(true);
          // The next tap anywhere is the gesture the permission prompt needs.
          const onTap = () => {
            cleanup();
            void syncRef.current(false, true).catch((e) => {
              if (!(e instanceof NeedsGesture)) setError(e instanceof Error ? e.message : String(e));
            });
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

  const guard = async (fn: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await fn();
    } catch (err) {
      if (!(err instanceof NeedsGesture)) {
        const msg = err instanceof Error ? err.message : String(err);
        setError(msg);
        toast(msg, "err");
      }
    } finally {
      setBusy(false);
    }
  };

  const check = () => {
    // Called straight from a tap: permission is requested first thing inside sync.
    void guard(async () => {
      await sync(true, true);
      if (Notification.permission === "granted") toast("Notification forwarding is working", "ok", "screen");
    });
  };

  const setOnManual = (next: boolean) => {
    if (next) {
      localStorage.removeItem(optOutKey(deviceId, pkg));
      setOptedOut(false);
      void guard(async () => {
        if (Notification.permission === "default") await Notification.requestPermission();
        await saveSubscription(deviceId, await ensureSubscription(), { app: pkg });
        setOn(true);
      });
    } else {
      localStorage.setItem(optOutKey(deviceId, pkg), "1");
      setOptedOut(true);
      void guard(async () => {
        const sub = await currentSubscription();
        if (sub) {
          await pushCall("unsubscribe", deviceId, sub.endpoint);
          await sub.unsubscribe();
        }
        setOn(false);
      });
    }
  };

  let status: NotifyStatus;
  let text: string;
  if (denied) {
    status = "blocked";
    text = "Blocked — allow notifications in the app's settings";
  } else if (error) {
    status = "error";
    text = error;
  } else if (on && !optedOut) {
    status = "on";
    text = "Forwarded to this device";
  } else if (needsTap) {
    status = "tap";
    text = "Tap to enable notifications";
  } else {
    status = "off";
    text = enforced ? "Not set up" : "Off";
  }
  return { supported, enforced, status, busy, text, check, setOn: setOnManual };
}
