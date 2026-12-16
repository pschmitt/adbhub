/**
 * The device's vibrations in the browser. The hub sends `{"type":"vibrate",
 * "pulse_ms":12}` for a short vibration (a haptic tick) that is over, and
 * `"on":true` then `"on":false` around a long one; this page maps them to the
 * Vibration API (timing only, not strength).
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
 * The shortest pulse played. Chrome on Android plays `navigator.vibrate(ms)`
 * as a one-shot at the default strength and enforces only 1 ms, but a few
 * milliseconds of an actuator at default strength are hardly felt. An app's
 * haptic tick (HEAVY_CLICK, CLICK, TICK) lasts 9 to 13 ms on the device; this
 * floor makes it one crisp, feelable tick.
 */
export const MIN_PULSE_MS = 15;

/**
 * A long vibration (see `forwardVibration`) is not stopped sooner than this
 * after its start: Chrome may skip a buzz that is cancelled right away.
 */
export const MIN_HOLD_MS = 20;

/** The duration played for a pulse the device made of `ms`. */
export function pulseDuration(ms: number): number {
  return Math.min(MAX_VIBRATE_MS, Math.max(MIN_PULSE_MS, Math.round(ms)));
}

/** A `vibrate` message of the hub. */
export interface VibrateMessage {
  /** A long vibration starts (true) or stops (false). */
  on?: boolean;
  /** A short vibration that is over: play it as one pulse of this length (ms). */
  pulse_ms?: number;
}

/**
 * Applies a `vibrate` message of the hub (see `vibrate`). A short vibration
 * arrives as one `pulse_ms` (never start-then-cancel); a long one as `on`
 * and later `off`.
 */
export function forwardVibration(msg: VibrateMessage): boolean {
  if (typeof msg.pulse_ms === "number") {
    window.clearTimeout(stopTimer);
    if (vibrationUnsupported()) return false;
    return navigator.vibrate(pulseDuration(msg.pulse_ms));
  }
  if (msg.on) {
    pulseStart = performance.now();
    return vibrate(true);
  }
  const left = MIN_HOLD_MS - (performance.now() - pulseStart);
  if (left <= 0) return vibrate(false);
  window.clearTimeout(stopTimer);
  stopTimer = window.setTimeout(() => vibrate(false), left);
  return true;
}
