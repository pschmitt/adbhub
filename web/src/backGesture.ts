/**
 * Android's native Back (gesture or button) in an installed app.
 *
 * Without help it closes the PWA. While a stream is shown, `useBackGesture`
 * swallows it and hands it to the caller (the viewer sends the device's BACK
 * key). Two mechanisms, the first one where the browser has it:
 *
 * - `CloseWatcher` (Chrome 120+): a watcher receives the Back as a `close`
 *   event. Chrome only lets a watcher created *without* a user activation
 *   join the previous one's group, so a fresh watcher is armed on every
 *   interaction (pointer, key) and again right after each Back.
 * - A history trap (everything else): after an interaction a sentinel entry
 *   is pushed; popping it is the Back, then the entry is pushed again.
 *   Chrome skips history entries added without an activation when going back,
 *   so the re-arm on the next interaction matters here too.
 *
 * Overlays that want Back for themselves (the settings dialog on a phone)
 * register with `pushBack`: the topmost one gets the Back first, the device
 * only gets it when none is open. One Back gives exactly one device key press
 * (a short debounce also covers Esc, which a CloseWatcher reports as well).
 */

import { useEffect, useRef, useState } from "preact/hooks";
import { isStandalone } from "./install";

const PREF_KEY = "adbhub.backToDevice";
const DEBOUNCE_MS = 350;
const SENTINEL = "adbhubBackTrap";

// --- setting -----------------------------------------------------------

const listeners = new Set<() => void>();

/** Forward Back to the device: on unless switched off. */
export function loadBackToDevice(): boolean {
  try {
    return localStorage.getItem(PREF_KEY) !== "false";
  } catch {
    return true;
  }
}

export function saveBackToDevice(on: boolean) {
  try {
    localStorage.setItem(PREF_KEY, on ? "true" : "false");
  } catch {
    /* storage unavailable: lasts until reload */
  }
  listeners.forEach((l) => l());
}

/** The setting as state, shared by every component that uses it. */
export function useBackToDevice(): [boolean, (on: boolean) => void] {
  const [on, setOn] = useState(loadBackToDevice);
  useEffect(() => {
    const l = () => setOn(loadBackToDevice());
    listeners.add(l);
    return () => void listeners.delete(l);
  }, []);
  return [on, saveBackToDevice];
}

// --- overlay stack -----------------------------------------------------

interface Overlay {
  close: () => void;
}
const stack: Overlay[] = [];

/** Give the topmost overlay the Back; false when there is none. */
function closeTopOverlay(): boolean {
  const top = stack[stack.length - 1];
  if (!top) return false;
  top.close();
  return true;
}

/**
 * An overlay takes Back until the returned function runs. With `history` it
 * also owns a history entry, so Back closes it even where no gesture
 * forwarding is active (the entry is dropped again when it closes another way).
 */
export function pushBack(close: () => void, history = false): () => void {
  const overlay: Overlay = { close };
  stack.push(overlay);
  const onPop = () => close();
  if (history) {
    window.history.pushState({ ...(window.history.state ?? {}), ssetOpen: true }, "");
    window.addEventListener("popstate", onPop);
  }
  return () => {
    const i = stack.indexOf(overlay);
    if (i >= 0) stack.splice(i, 1);
    if (history) {
      window.removeEventListener("popstate", onPop);
      if (window.history.state?.ssetOpen) window.history.back();
    }
  };
}

// --- gesture -----------------------------------------------------------

interface CloseWatcherLike extends EventTarget {
  onclose: ((e: Event) => void) | null;
  destroy(): void;
}
type CloseWatcherCtor = new () => CloseWatcherLike;

const closeWatcherCtor = (): CloseWatcherCtor | null =>
  (globalThis as unknown as { CloseWatcher?: CloseWatcherCtor }).CloseWatcher ?? null;

/** True where a Back would close this page (an installed app). */
export function backClosesPage(): boolean {
  return isStandalone();
}

/**
 * While `enabled`, Android Back calls `onBack` instead of leaving the page
 * (unless an overlay registered with `pushBack` takes it).
 */
export function useBackGesture(enabled: boolean, onBack: () => void) {
  const cb = useRef(onBack);
  cb.current = onBack;
  useEffect(() => {
    if (!enabled) return;
    let last = 0;
    const back = () => {
      if (closeTopOverlay()) return;
      const now = Date.now();
      if (now - last < DEBOUNCE_MS) return;
      last = now;
      cb.current();
    };

    const CW = closeWatcherCtor();
    let watcher: CloseWatcherLike | null = null;
    const armWatcher = () => {
      if (watcher || !CW) return;
      try {
        const w = new CW();
        w.onclose = () => {
          if (watcher === w) watcher = null;
          back();
          // Re-arm at once (no activation, so it joins a group), and again
          // on the next interaction.
          armWatcher();
        };
        watcher = w;
      } catch {
        /* refused: the next interaction tries again */
      }
    };

    let trapped = false;
    const armTrap = () => {
      if (CW || trapped || window.history.state?.[SENTINEL]) return;
      window.history.pushState({ ...(window.history.state ?? {}), [SENTINEL]: true }, "");
      trapped = true;
    };
    const onPop = () => {
      if (!trapped || window.history.state?.[SENTINEL]) return;
      trapped = false;
      back();
      armTrap();
    };

    const arm = () => {
      armWatcher();
      armTrap();
    };
    arm();
    const opts = { capture: true, passive: true } as const;
    window.addEventListener("pointerdown", arm, opts);
    window.addEventListener("pointerup", arm, opts);
    window.addEventListener("keydown", arm, opts);
    window.addEventListener("popstate", onPop);
    return () => {
      window.removeEventListener("pointerdown", arm, opts);
      window.removeEventListener("pointerup", arm, opts);
      window.removeEventListener("keydown", arm, opts);
      window.removeEventListener("popstate", onPop);
      watcher?.destroy();
      watcher = null;
      if (trapped && window.history.state?.[SENTINEL]) {
        trapped = false;
        window.history.back();
      }
    };
  }, [enabled]);
}

/**
 * Close the installed app's window, after the remote app it showed is gone.
 *
 * Chrome lets a script close a window only when a script opened it or when
 * its session history has fewer than two entries (textslashplain.com
 * "window.close() Restrictions", Chromium 88+). An installed app (WebAPK)
 * starts with one entry, and the CloseWatcher path adds none, so this
 * normally works; the history-trap fallback has pushed a sentinel entry,
 * which it pops first (the entry stays as a forward one, so the close may
 * still be refused). Where it is refused nothing happens: the caller shows a
 * notice, and with the interception released the next Back closes the app.
 */
export function closeInstalledApp() {
  if (window.history.state?.[SENTINEL]) window.history.back();
  window.close();
}
