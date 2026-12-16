import { useEffect, useState } from "preact/hooks";
import { policy, useLite } from "../connection";
import { appIconUrl, loadFilters, packageLabel, timeAgo } from "../notifications";
import "./NotificationSummary.css";

interface Latest {
  key: string;
  pkg: string;
  title: string;
  text: string;
  post_time: number;
}

interface DeviceSummary {
  device: string;
  available: boolean;
  summary?: { count: number; ongoing: number; latest: Latest[] };
}

interface Props {
  devices: { id: string; label: string; online: boolean }[];
  /** Whether the dashboard is on screen: no polling in a hidden tab. */
  visible: boolean;
  onOpen: (device: string) => void;
}

const SHOWN = 5;

/**
 * Dashboard card: notifications per device and the latest few across all of
 * them. Devices whose helper app is not installed yet are left out (opening
 * a device's Notifications tab installs it).
 */
export function NotificationSummary({ devices, visible, onOpen }: Props) {
  const [data, setData] = useState<DeviceSummary[] | null>(null);
  const [now, setNow] = useState(Date.now());
  const refreshMs = policy(useLite()).every.summary;
  const onlineKey = devices
    .filter((d) => d.online)
    .map((d) => d.id)
    .join(",");

  useEffect(() => {
    if (!onlineKey) setData([]);
    if (!visible || !onlineKey) return;
    let live = true;
    const load = () =>
      // The counts follow the notification manager's filters (hidden ones never count).
      fetch(`/api/notifications/summary?hide_silent=${loadFilters().hideSilent}&hide_system=${loadFilters().hideSystem}`)
        .then((r) => (r.ok ? (r.json() as Promise<DeviceSummary[]>) : Promise.reject(new Error(String(r.status)))))
        .then((d) => {
          if (live) {
            setData(d);
            setNow(Date.now());
          }
        })
        .catch(() => {});
    void load();
    const t = window.setInterval(load, refreshMs);
    return () => {
      live = false;
      window.clearInterval(t);
    };
  }, [visible, onlineKey, refreshMs]);

  const label = (id: string) => devices.find((d) => d.id === id)?.label ?? id;
  const rows = (data ?? []).filter((d) => d.available && d.summary);
  if (rows.length === 0) return null;
  const latest = rows
    .flatMap((d) => (d.summary?.latest ?? []).map((n) => ({ ...n, device: d.device })))
    .sort((a, b) => b.post_time - a.post_time)
    .slice(0, SHOWN);

  return (
    <section class="dash-notif" aria-label="Notifications">
      <div class="dash-notif-head">
        <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9" />
          <path d="M10.3 21a1.94 1.94 0 0 0 3.4 0" />
        </svg>
        <h2>Notifications</h2>
        <div class="dash-notif-devices">
          {rows.map((d) => (
            <button
              key={d.device}
              class="dash-chip dash-chip-btn"
              title={`Open the notifications of ${label(d.device)}`}
              onClick={() => onOpen(d.device)}
            >
              {label(d.device)}
              <strong>{d.summary?.count ?? 0}</strong>
            </button>
          ))}
        </div>
      </div>
      {latest.length === 0 ? (
        <div class="dash-notif-none">Nothing new on any device.</div>
      ) : (
        <ul class="dash-notif-list">
          {latest.map((n) => (
            <li key={`${n.device}/${n.key}`}>
              <button class="dash-notif-row" onClick={() => onOpen(n.device)}>
                <img src={appIconUrl(n.device, n.pkg)} alt="" loading="lazy" onError={(e) => ((e.currentTarget as HTMLImageElement).style.visibility = "hidden")} />
                <span class="dash-notif-text">
                  <span class="dash-notif-title">{n.title || packageLabel(n.pkg)}</span>
                  {n.text && <span class="dash-notif-body">{n.text}</span>}
                </span>
                <span class="dash-notif-meta">
                  {label(n.device)} · {timeAgo(n.post_time, now)}
                </span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
