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

let stopTimer: number | undefined;
let pulseStart = 0;

/**
 * Vibrates (`on`, capped) or stops. Returns false when the browser refused:
 * it needs a tap, click or key press on the page first (sticky user activation).
 */
export function vibrate(on: boolean): boolean {
  window.clearTimeout(stopTimer);
  if (vibrationUnsupported()) return false;
  return navigator.vibrate(on ? MAX_VIBRATE_MS : 0);
}

/**
 * A haptic tick of an app lasts 10 to 20 ms; start and stop reach this page
 * within a millisecond or two of each other, and Chrome's vibrator service
 * hardly spins up for a cancel that follows that fast. So a stop that comes
 * sooner than this after its start is held back until the pulse has lasted
 * this long.
 */
export const MIN_PULSE_MS = 40;

/** Applies a `vibrate` message of the hub (see `vibrate`). */
export function forwardVibration(on: boolean): boolean {
  if (on) {
    pulseStart = performance.now();
    return vibrate(true);
  }
  const left = MIN_PULSE_MS - (performance.now() - pulseStart);
  if (left <= 0) return vibrate(false);
  window.clearTimeout(stopTimer);
  stopTimer = window.setTimeout(() => vibrate(false), left);
  return true;
}
