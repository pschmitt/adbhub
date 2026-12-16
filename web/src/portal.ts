import { useEffect, useState } from "preact/hooks";

/**
 * Where dialogs and menus are portalled: the fullscreen element while
 * something is fullscreen (only its subtree is drawn then), else <body>.
 */
export const portalRoot = (): Element => document.fullscreenElement ?? document.body;

/** `portalRoot()` that follows fullscreen changes (re-renders the caller). */
export function usePortalRoot(): Element {
  const [, setTick] = useState(0);
  useEffect(() => {
    const on = () => setTick((n) => n + 1);
    document.addEventListener("fullscreenchange", on);
    return () => document.removeEventListener("fullscreenchange", on);
  }, []);
  return portalRoot();
}
