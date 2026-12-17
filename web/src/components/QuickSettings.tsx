import { useEffect, useRef, useState } from "preact/hooks";
import { settingsCall, settingsUrl } from "./settingsApi";
import { BtnIcon } from "../icons";

interface Option {
  value: string;
  label: string;
}

interface Item {
  key: string;
  label: string;
  group: string;
  hint: string;
  kind: "toggle" | "range" | "select" | "readonly";
  value: string | null;
  error?: string;
  min?: number;
  max?: number;
  options?: Option[];
}

interface Props {
  deviceId: string;
  transports?: string[];
}

/** Turning these off can cut adbhub's own connection: confirm first. */
const CONFIRM_OFF: Record<string, (tcpOnly: boolean) => string> = {
  adb_wifi: (tcpOnly) =>
    tcpOnly
      ? "This device is only reachable over the network. Turning off ADB over Wi-Fi will most likely disconnect it from adbhub, and you will need USB or the device itself to turn it back on."
      : "Wireless ADB stops; adbhub keeps the device over USB. Network connections to this device will drop.",
};

const sameNumber = (a: string, b: string) => a === b || (a !== "" && b !== "" && Number(a) === Number(b));

export function QuickSettings({ deviceId, transports = [] }: Props) {
  const tcpOnly = transports.length > 0 && !transports.includes("usb");
  const [confirmOff, setConfirmOff] = useState<string | null>(null);
  const [items, setItems] = useState<Item[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [busy, setBusy] = useState<Set<string>>(new Set());
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [drafts, setDrafts] = useState<Record<string, number>>({});
  const timer = useRef<number | undefined>(undefined);

  const load = async (quiet = false) => {
    if (!quiet) setLoading(true);
    try {
      setItems(await settingsCall<Item[]>(settingsUrl(deviceId, "quick")));
      setLoadError(null);
    } catch (err) {
      setLoadError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    setItems([]);
    void load();
    return () => window.clearTimeout(timer.current);
  }, [deviceId]);

  const apply = async (item: Item, value: string) => {
    setBusy((b) => new Set(b).add(item.key));
    setErrors((e) => {
      const { [item.key]: _drop, ...rest } = e;
      return rest;
    });
    try {
      const res = await settingsCall<{ item: Item }>(settingsUrl(deviceId, "quick"), "POST", {
        key: item.key,
        value,
      });
      setItems((list) => list.map((i) => (i.key === item.key ? res.item : i)));
      // Radios and services settle a moment after the command returns.
      if (item.kind !== "range") {
        window.clearTimeout(timer.current);
        timer.current = window.setTimeout(() => void load(true), 1500);
      }
    } catch (err) {
      setErrors((e) => ({ ...e, [item.key]: err instanceof Error ? err.message : String(err) }));
    } finally {
      setBusy((b) => {
        const next = new Set(b);
        next.delete(item.key);
        return next;
      });
      setDrafts((d) => {
        const { [item.key]: _drop, ...rest } = d;
        return rest;
      });
    }
  };

  const control = (item: Item) => {
    const working = busy.has(item.key);
    switch (item.kind) {
      case "toggle":
        return (
          <label class="switch">
            <input
              type="checkbox"
              checked={item.value === "1"}
              disabled={working || !!item.error}
              onChange={(e) => {
                const on = e.currentTarget.checked;
                if (!on && CONFIRM_OFF[item.key]) {
                  e.currentTarget.checked = true;
                  setConfirmOff(item.key);
                  return;
                }
                void apply(item, on ? "1" : "0");
              }}
            />
            <span class="switch-track" />
          </label>
        );
      case "range": {
        const shown = drafts[item.key] ?? Number(item.value ?? item.min ?? 0);
        return (
          <div class="range-ctl">
            <input
              type="range"
              min={item.min}
              max={item.max}
              value={shown}
              disabled={working || !!item.error}
              onInput={(e) => setDrafts((d) => ({ ...d, [item.key]: Number(e.currentTarget.value) }))}
              onChange={(e) => void apply(item, e.currentTarget.value)}
            />
            <span class="range-val">{shown}</span>
          </div>
        );
      }
      case "select": {
        const opts = item.options ?? [];
        const known = item.value !== null && opts.some((o) => sameNumber(o.value, item.value as string));
        return (
          <select
            class="settings-select"
            disabled={working || !!item.error}
            value={item.value ?? ""}
            onChange={(e) => void apply(item, e.currentTarget.value)}
          >
            {item.value === null && <option value="">Not set</option>}
            {item.value !== null && !known && <option value={item.value}>{item.value} (custom)</option>}
            {opts.map((o) => (
              <option key={o.value} value={sameNumber(o.value, item.value ?? "") ? (item.value as string) : o.value}>
                {o.label}
              </option>
            ))}
          </select>
        );
      }
      default:
        return <span class="settings-ro">{item.value === "1" ? "On" : "Off"}</span>;
    }
  };

  const groups = [...new Set(items.map((i) => i.group))];

  return (
    <div class="settings-section">
      <div class="settings-toolbar">
        <span class="settings-note">Applied directly on the device as the ADB shell user.</span>
        <button class="btn" disabled={loading} onClick={() => void load()}>
          <BtnIcon name="rotate" busy={loading} />
          Refresh
        </button>
      </div>
      {loadError && <div class="modal-msg err">{loadError}</div>}
      {loading && items.length === 0 && <div class="modal-msg">Loading…</div>}
      {groups.map((g) => (
        <div key={g} class="settings-group">
          <h3>{g}</h3>
          <div class="settings-card">
            {items
              .filter((i) => i.group === g)
              .map((item) => (
                <div key={item.key} class="setting-row">
                  <div class="setting-main">
                    <div class="setting-text">
                      <div class="setting-label">{item.label}</div>
                      {item.hint && <div class="setting-hint">{item.hint}</div>}
                    </div>
                    <div class="setting-ctl">{control(item)}</div>
                  </div>
                  {confirmOff === item.key && (
                    <div class={tcpOnly ? "setting-confirm danger" : "setting-confirm"} role="alert">
                      <span>{CONFIRM_OFF[item.key](tcpOnly)}</span>
                      <div class="setting-confirm-actions">
                        <button class="btn" onClick={() => setConfirmOff(null)}>
                          <BtnIcon name="x" />
                          Keep on
                        </button>
                        <button
                          class="btn danger"
                          onClick={() => {
                            setConfirmOff(null);
                            void apply(item, "0");
                          }}
                        >
                          <BtnIcon name="power" />
                          Turn off anyway
                        </button>
                      </div>
                    </div>
                  )}
                  {item.error && <div class="setting-err">Cannot read: {item.error}</div>}
                  {errors[item.key] && <div class="setting-err">{errors[item.key]}</div>}
                </div>
              ))}
          </div>
        </div>
      ))}
    </div>
  );
}
