import { getConnection, setLiteMode, type ConnectionState, type LiteMode } from "./connection";
import { toast } from "./toast";

/** Lite mode in one line ("Auto · on: cellular"). */
export function liteSummary(conn: ConnectionState): string {
  return conn.mode === "auto"
    ? `Auto · ${conn.decision.active ? `on: ${conn.decision.reason}` : "off"}`
    : conn.mode === "on"
      ? "On"
      : "Off";
}

/** Auto, On, Off, Auto...: the quick cycle behind the menu and floating-button rows. */
export function cycleLite(conn: ConnectionState) {
  const order: LiteMode[] = ["auto", "on", "off"];
  setLiteMode(order[(order.indexOf(conn.mode) + 1) % order.length]);
  const c = getConnection();
  toast(
    `Lite mode: ${c.mode === "auto" ? `Auto (${c.decision.active ? `on, ${c.decision.reason}` : "off for now"})` : c.mode === "on" ? "On" : "Off"}`,
    "ok",
    "screen",
  );
}
