/**
 * The device's vibrations in the browser. The hub sends `{"type":"vibrate",
 * "on":true}` when the device starts vibrating and `on:false` when it stops
 * (timing only, not strength); this page maps them to the Vibration API.
 */

/** A vibration never lasts longer than this, whatever the device does. */
export const MAX_VIBRATE_MS = 5000;

/** Why this browser cannot vibrate, or null. Chrome on Android (and its PWAs) can. */
export function vibrationUnsupported(): string | null {
  return typeof navigator !== "undefined" && typeof navigator.vibrate === "function"
    ? null
    : "your browser cannot vibrate";
}

const key = (deviceId: string) => `adbhub.vibration.${deviceId}`;

/** The remembered choice for a device (off by default). */
export function loadVibration(deviceId: string): boolean {
  try {
    return localStorage.getItem(key(deviceId)) === "true";
  } catch {
    return false;
  }
}

export function saveVibration(deviceId: string, on: boolean) {
  try {
    if (on) localStorage.setItem(key(deviceId), "true");
    else localStorage.removeItem(key(deviceId));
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
