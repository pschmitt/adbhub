/**
 * "Start the stream automatically" for a device, per browser. The hub's
 * `auto_stream` is the default; a choice made here (Stream settings or the
 * switch under the Start button) beats it in both directions.
 */

const key = (deviceId: string) => `adbhub.autoStream.${deviceId}`;

/** The remembered choice for a device, or null when the hub default applies. */
export function loadAutoStream(deviceId: string): boolean | null {
  try {
    const v = localStorage.getItem(key(deviceId));
    if (v === "true") return true;
    if (v === "false") return false;
  } catch {
    /* storage unavailable: use the hub default */
  }
  return null;
}

export function saveAutoStream(deviceId: string, on: boolean) {
  try {
    localStorage.setItem(key(deviceId), on ? "true" : "false");
  } catch {
    /* storage unavailable: the choice lasts for this page only */
  }
}
