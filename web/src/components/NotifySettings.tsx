import { appIconUrl } from "../appsLive";
import { useEffect, useMemo, useState } from "preact/hooks";
import { currentSubscription, ensureSubscription, pushCall, pushSupported, saveSubscription } from "../push";
import { BtnIcon } from "../icons";

interface App {
  package: string;
  label: string;
  has_icon: boolean;
}

interface Props {
  deviceId: string;
  deviceLabel: string;
  /** Preselect this app (from a notification's menu); saving still decides. */
  focusPackage?: string;
  focusLabel?: string;
  onClose: () => void;
}

/**
 * Per-device notification forwarding to this browser (the hub PWA): on or
 * off, every app or a chosen few. A remote app's own PWA has its own bell
 * instead and gets just that app's notifications.
 */
export function NotifySettings({ deviceId, deviceLabel, focusPackage, focusLabel, onClose }: Props) {
  const [enabled, setEnabled] = useState(false);
  const [all, setAll] = useState(true);
  const [chosen, setChosen] = useState<Set<string>>(new Set());
  const [apps, setApps] = useState<App[]>([]);
  const [filter, setFilter] = useState("");
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);

  useEffect(() => {
    void (async () => {
      try {
        const res = await fetch(`/api/devices/${encodeURIComponent(deviceId)}/apps`);
        if (res.ok) setApps(((await res.json()) as App[]) ?? []);
        if (!pushSupported()) return;
        const sub = await currentSubscription();
        let st: { subscribed: boolean; all?: boolean; packages?: string[] } = { subscribed: false };
        if (sub) st = await (await pushCall("status", deviceId, sub.endpoint)).json();
        if (st.subscribed) {
          setEnabled(true);
          setAll(!!st.all);
          setChosen(new Set(st.packages ?? []));
        }
        if (focusPackage && !(st.subscribed && st.all)) {
          setEnabled(true);
          setAll(false);
          setChosen((c) => new Set([...c, ...(st.subscribed ? (st.packages ?? []) : []), focusPackage]));
          setMsg({ ok: true, text: `${focusLabel ?? focusPackage} is selected: press Save to forward it` });
        } else if (focusPackage) {
          setMsg({ ok: true, text: "All apps are forwarded already, this one included" });
        }
      } catch {
        // keep defaults
      } finally {
        setLoading(false);
      }
    })();
  }, [deviceId]);

  const shown = useMemo(() => {
    const q = filter.trim().toLowerCase();
    const list = q
      ? apps.filter((a) => a.label.toLowerCase().includes(q) || a.package.toLowerCase().includes(q))
      : apps;
    // Chosen apps first, then alphabetical.
    return [...list].sort(
      (a, b) => Number(chosen.has(b.package)) - Number(chosen.has(a.package)) || a.label.localeCompare(b.label),
    );
  }, [apps, filter, chosen]);

  const save = async () => {
    setBusy(true);
    setMsg(null);
    try {
      if (enabled) {
        if (!all && chosen.size === 0) throw new Error("Choose at least one app, or forward all apps");
        await saveSubscription(deviceId, await ensureSubscription(), { all, packages: [...chosen] });
        setMsg({ ok: true, text: "Saved" });
      } else {
        const sub = await currentSubscription();
        if (sub) await pushCall("unsubscribe", deviceId, sub.endpoint);
        setMsg({ ok: true, text: "Forwarding stopped" });
      }
    } catch (err) {
      setMsg({ ok: false, text: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusy(false);
    }
  };

  const test = async () => {
    setBusy(true);
    setMsg(null);
    try {
      const sub = await currentSubscription();
      if (!sub) throw new Error("Save first");
      await pushCall("test", deviceId, sub.endpoint);
      setMsg({ ok: true, text: "Test notification sent" });
    } catch (err) {
      setMsg({ ok: false, text: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusy(false);
    }
  };

  const toggleApp = (pkg: string) => {
    const next = new Set(chosen);
    if (next.has(pkg)) next.delete(pkg);
    else next.add(pkg);
    setChosen(next);
  };

  return (
    <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && onClose()}>
      <div class="modal-card notify-card">
        <div class="modal-header">
          <h2>Notifications from {deviceLabel}</h2>
          <button class="btn icon-only" title="Close" onClick={onClose}>
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M18 6 6 18M6 6l12 12" /></svg>
          </button>
        </div>
        {!pushSupported() ? (
          <div class="modal-msg">
            This browser cannot receive push notifications. On iOS, add adbhub to the home screen first.
          </div>
        ) : loading ? (
          <div class="modal-msg">Loading…</div>
        ) : (
          <>
            <label class="notify-row">
              <input type="checkbox" checked={enabled} onChange={(e) => setEnabled(e.currentTarget.checked)} />
              <span>Forward this device's notifications to this browser</span>
            </label>
            {enabled && (
              <>
                <div class="segmented modal-tabs">
                  <button class={all ? "seg-btn active" : "seg-btn"} onClick={() => setAll(true)}>
                    <span>All apps</span>
                  </button>
                  <button class={!all ? "seg-btn active" : "seg-btn"} onClick={() => setAll(false)}>
                    <span>Chosen apps{chosen.size > 0 ? ` (${chosen.size})` : ""}</span>
                  </button>
                </div>
                {!all && (
                  <>
                    <input
                      class="search-input"
                      placeholder="Filter apps"
                      value={filter}
                      onInput={(e) => setFilter(e.currentTarget.value)}
                    />
                    <div class="notify-apps">
                      {shown.map((a) => (
                        <label key={a.package} class="notify-app">
                          <input type="checkbox" checked={chosen.has(a.package)} onChange={() => toggleApp(a.package)} />
                          {a.has_icon ? (
                            <img src={appIconUrl(deviceId, a.package)} alt="" loading="lazy" />
                          ) : (
                            <span class="notify-app-icon" />
                          )}
                          <span class="notify-app-label">{a.label}</span>
                        </label>
                      ))}
                      {shown.length === 0 && <div class="modal-msg">No apps (open the Apps tab to load them)</div>}
                    </div>
                  </>
                )}
              </>
            )}
            <p class="notify-hint">
              adbhub installs a small helper app on the device that reads its notifications (no root needed).
              Installed remote apps have their own bell for just their notifications.
            </p>
            {msg && <div class={msg.ok ? "modal-msg ok" : "modal-msg"}>{msg.text}</div>}
            <div class="notify-actions">
              {enabled && (
                <button class="btn" disabled={busy} onClick={() => void test()}>
                  <BtnIcon name="send" busy={busy} />
                  Send test
                </button>
              )}
              <button class="btn primary" disabled={busy} onClick={() => void save()}>
                <BtnIcon name="save" busy={busy} />
                Save
              </button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
