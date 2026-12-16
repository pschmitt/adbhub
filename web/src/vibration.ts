/**
 * The device's vibrations in the browser. The hub sends `{"type":"vibrate",
 * "on":true}` when the device starts vibrating and `on:false` when it stops
 * (timing only, not strength); this page maps them to the Vibration API.
 */

import { isStandalone } from "./install";

/** A vibration never lasts longer than this, whatever the device does. */
export const MAX_VIBRATE_MS = 5000;

/** Why this browser cannot vibrate, or null. Chrome on Android (and its PWAs) can. */
export function vibrationUnsupported(): string | null {
  return typeof navigator !== "undefined" && typeof navigator.vibrate === "function"
    ? null
    : "your browser cannot vibrate";
}

const key = (deviceId: string) => `adbhub.vibration.${deviceId}`;

/**
 * The remembered choice for a device. Without one it is off in a browser tab
 * and on in an installed app (where the browser can vibrate at all).
 */
export function loadVibration(deviceId: string): boolean {
  let stored: string | null = null;
  try {
    stored = localStorage.getItem(key(deviceId));
  } catch {
    /* storage unavailable: use the default */
  }
  if (stored === "true") return true;
  if (stored === "false") return false;
  return isStandalone() && vibrationUnsupported() === null;
}

export function saveVibration(deviceId: string, on: boolean) {
  try {
    // "false" is remembered too: it beats the installed-app default.
    localStorage.setItem(key(deviceId), on ? "true" : "false");
  } catch {
    /* storage unavailable: the choice lasts for this page only */
  }
}

/**
 * Vibrates (`on`, capped) or stops. Returns false when the browser refused:
 * it needs a tap, click or key press on the page first (sticky user activation).
 */
export function vibrate(on: boolean): boolean {
  if (vibrationUnsupported()) return false;
  return navigator.vibrate(on ? MAX_VIBRATE_MS : 0);
}
