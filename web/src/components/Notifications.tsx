import type { ComponentChildren } from "preact";
import { createPortal } from "preact/compat";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import {
  type Command,
  type HiddenBy,
  type HiddenView,
  type NmFilters,
  type Notif,
  type NotifAction,
  HIDDEN_LABEL,
  appIconUrl,
  byNewest,
  channelRule,
  dismissBeacon,
  displayTitle,
  hiddenBy,
  hideNotification,
  hideRule,
  isSilent,
  isSystem,
  listable,
  loadFilters,
  matches,
  packageLabel,
  saveFilters,
  timeAgo,
  useNotificationStream,
} from "../notifications";
import { policy, useLite } from "../connection";
import { withToast } from "../toast";
import { NotifySettings } from "./NotifySettings";
import "./Notifications.css";
import { portalRoot } from "../portal";
import { BtnIcon } from "../icons";

interface Props {
  deviceId: string;
  deviceLabel: string;
  online: boolean;
}

interface MenuState {
  x: number;
  y: number;
  n: Notif;
  /** Muted state of the app, null while it is being read. */
  mute: { muted: boolean; supported: boolean } | null;
}

const SNOOZES: [string, number][] = [
  ["15 minutes", 15 * 60_000],
  ["1 hour", 60 * 60_000],
  ["4 hours", 4 * 60 * 60_000],
];

const SVG = {
  width: 16,
  height: 16,
  viewBox: "0 0 24 24",
  fill: "none",
  stroke: "currentColor",
  "stroke-width": 2,
  "stroke-linecap": "round" as const,
  "stroke-linejoin": "round" as const,
};

const ICONS = {
  open: (
    <>
      <path d="M15 3h6v6" />
      <path d="M10 14 21 3" />
      <path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6" />
    </>
  ),
  dismiss: <path d="M18 6 6 18M6 6l12 12" />,
  trash: (
    <>
      <path d="M3 6h18" />
      <path d="M8 6V4a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v2" />
      <path d="M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6" />
    </>
  ),
  snooze: (
    <>
      <circle cx="12" cy="13" r="8" />
      <path d="M12 9v4l2 2M5 3 2 6M22 6l-3-3" />
    </>
  ),
  more: (
    <>
      <circle cx="12" cy="5" r="1.5" fill="currentColor" />
      <circle cx="12" cy="12" r="1.5" fill="currentColor" />
      <circle cx="12" cy="19" r="1.5" fill="currentColor" />
    </>
  ),
  bell: (
    <>
      <path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9" />
      <path d="M10.3 21a1.94 1.94 0 0 0 3.4 0" />
    </>
  ),
  bellOff: (
    <>
      <path d="M8.7 3A6 6 0 0 1 18 8c0 2.9.5 5 1.1 6.4M17 17H3s3-2 3-9c0-.7.1-1.4.3-2" />
      <path d="M10.3 21a1.94 1.94 0 0 0 3.4 0M2 2l20 20" />
    </>
  ),
  moon: <path d="M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8z" />,
  send: (
    <>
      <path d="m22 2-11 11" />
      <path d="M22 2 15 22l-4-9-9-4z" />
    </>
  ),
  chevron: <path d="m9 18 6-6-6-6" />,
  eye: (
    <>
      <path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12z" />
      <circle cx="12" cy="12" r="3" />
    </>
  ),
  eyeOff: (
    <>
      <path d="M10.7 5.1A10 10 0 0 1 12 5c6.5 0 10 7 10 7a17 17 0 0 1-2.7 3.6M6.6 6.6A17 17 0 0 0 2 12s3.5 7 10 7a10 10 0 0 0 5.4-1.6" />
      <path d="M9.9 9.9a3 3 0 0 0 4.2 4.2M2 2l20 20" />
    </>
  ),
  filter: (
    <>
      <path d="M4 6h10M18 6h2M4 12h4M12 12h8M4 18h12M20 18h0" />
      <circle cx="16" cy="6" r="2" />
      <circle cx="10" cy="12" r="2" />
      <circle cx="18" cy="18" r="2" />
    </>
  ),
};

function Icon({ name, size = 16 }: { name: keyof typeof ICONS; size?: number }) {
  return (
    <svg {...SVG} width={size} height={size} aria-hidden="true">
      {ICONS[name]}
    </svg>
  );
}

const api = (id: string, path: string) => `/api/devices/${encodeURIComponent(id)}${path}`;

async function json<T>(res: Response): Promise<T> {
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error((body as { error?: string }).error ?? `HTTP ${res.status}`);
  return body as T;
}

/** A snackbar message (one at a time, like Material). */
interface Snack {
  id: number;
  text: string;
  error?: boolean;
  action?: { label: string; run: () => void };
  /** Runs when it goes away without the action being used. */
  onClose?: () => void;
}

const SNACK_MS = 5000;
const UNDO_DISMISS_MS = 5000;

const readFilters = () => loadFilters();

/** The Notifications tab: the device's active notifications, live, with actions. */
export function Notifications({ deviceId, deviceLabel, online }: Props) {
  const { items, view, phase, status, error, send } = useNotificationStream(deviceId, online);
  const [filter, setFilter] = useState("");
  const [filters, setFilters] = useState<NmFilters>(readFilters);
  const [filterMenu, setFilterMenu] = useState<{ x: number; y: number } | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [labels, setLabels] = useState<Map<string, string>>(new Map());
  const [now, setNow] = useState(Date.now());
  const [menu, setMenu] = useState<MenuState | null>(null);
  const [appMenu, setAppMenu] = useState<{ x: number; y: number; pkg: string } | null>(null);
  const [confirm, setConfirm] = useState<"all" | { mute: string } | null>(null);
  const [forward, setForward] = useState<string | null>(null);
  const [dnd, setDnd] = useState<{ on: boolean; mode: number } | null>(null);
  const [snack, setSnack] = useState<Snack | null>(null);
  // Dismissals wait for the snackbar to time out (Undo restores them without
  // the device ever being told); `dismissed` keeps them out of the list.
  const [dismissed, setDismissed] = useState<Set<string>>(new Set());
  const pending = useRef<Notif[]>([]);
  const snackTimer = useRef(0);
  const snackSeq = useRef(0);

  const changeFilters = (patch: Partial<NmFilters>) =>
    setFilters((f) => {
      const next = { ...f, ...patch };
      saveFilters(next);
      return next;
    });

  // Relative times tick along.
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(t);
  }, []);

  // App labels (the catalog is cached by the server).
  useEffect(() => {
    setLabels(new Map());
    if (!online) return;
    let live = true;
    fetch(api(deviceId, "/apps"))
      .then((r) => (r.ok ? r.json() : []))
      .then((apps: { package: string; label: string }[]) => {
        if (live) setLabels(new Map(apps.map((a) => [a.package, a.label])));
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [deviceId, online]);

  // Do not disturb can change on the device: re-read now and then.
  const dndEvery = policy(useLite()).every.dnd;
  useEffect(() => {
    setDnd(null);
    if (!online) return;
    let live = true;
    const read = () =>
      fetch(api(deviceId, "/dnd"))
        .then((r) => json<{ on: boolean; mode: number }>(r))
        .then((s) => live && setDnd(s))
        .catch(() => {});
    void read();
    const t = window.setInterval(read, dndEvery);
    return () => {
      live = false;
      window.clearInterval(t);
    };
  }, [deviceId, online, dndEvery]);

  const label = (pkg: string) => labels.get(pkg) ?? packageLabel(pkg);

  /** Shown now: the filters and the pending dismissals applied. */
  const shown = (n: Notif) => {
    if (dismissed.has(n.key)) return false;
    if (hiddenBy(n, view) && !filters.showHidden) return false;
    if (filters.hideSilent && isSilent(n)) return false;
    if (filters.hideSystem && isSystem(n, view)) return false;
    return true;
  };

  const groups = useMemo(() => {
    const byApp = new Map<string, Notif[]>();
    for (const n of listable(items.values())) {
      if (!shown(n) || !matches(n, label(n.pkg), filter)) continue;
      byApp.set(n.pkg, [...(byApp.get(n.pkg) ?? []), n]);
    }
    return [...byApp.entries()]
      .map(([pkg, list]) => ({ pkg, list: list.sort(byNewest) }))
      .sort((a, b) => byNewest(a.list[0], b.list[0]));
  }, [items, filter, labels, view, filters, dismissed]);

  const total = groups.reduce((s, g) => s + g.list.length, 0);
  // Hidden by a rule or a hide, and not shown (they are not counted above).
  const hiddenCount = useMemo(
    () => listable(items.values()).filter((n) => hiddenBy(n, view) && !dismissed.has(n.key)).length,
    [items, view, dismissed],
  );
  const clearables = [...items.values()].filter(
    (n) => n.clearable !== false && !n.ongoing && shown(n) && !n.group_summary,
  );
  const clearable = clearables.length;

  // --- Snackbar ---------------------------------------------------------------

  const snackRef = useRef<Snack | null>(null);
  const setCurrentSnack = (next: Snack | null) => {
    snackRef.current = next;
    setSnack(next);
  };

  const closeSnack = (id: number, ran: boolean) => {
    window.clearTimeout(snackTimer.current);
    const cur = snackRef.current;
    if (!cur || cur.id !== id) return;
    setCurrentSnack(null);
    if (!ran) cur.onClose?.();
  };

  const showSnack = (s: Omit<Snack, "id">, ms = SNACK_MS) => {
    window.clearTimeout(snackTimer.current);
    // Replaced by something else: what was waiting for its end goes ahead.
    const cur = snackRef.current;
    if (cur?.onClose && cur.onClose !== s.onClose) cur.onClose();
    const id = ++snackSeq.current;
    setCurrentSnack({ ...s, id });
    snackTimer.current = window.setTimeout(() => closeSnack(id, false), ms);
  };

  /** Sends the waiting dismissals to the device (`unload`: from a closing page). */
  const flushDismissals = (unload = false) => {
    const list = pending.current.splice(0);
    if (list.length === 0) return;
    if (unload) {
      for (const n of list) dismissBeacon(deviceId, n.key);
      return;
    }
    void Promise.allSettled(
      list.map(async (n) => {
        const r = await send({ cmd: "dismiss", key: n.key });
        if (!r.ok) throw new Error(r.error ?? "failed");
      }),
    ).then((results) => {
      const failed = list.filter((_, i) => results[i].status === "rejected");
      setDismissed((d) => {
        const next = new Set(d);
        for (const n of list) next.delete(n.key);
        return next;
      });
      if (failed.length > 0) {
        const why = (results[list.indexOf(failed[0])] as PromiseRejectedResult).reason as Error;
        showSnack({
          error: true,
          text:
            failed.length === 1
              ? `Could not dismiss ${displayTitle(failed[0], label(failed[0].pkg))}: ${why.message}`
              : `Could not dismiss ${failed.length} notifications: ${why.message}`,
        });
      }
    });
  };
  const flushRef = useRef(flushDismissals);
  flushRef.current = flushDismissals;
  // One function, so a second dismissal joins the open snackbar instead of ending it.
  const flushLater = useRef(() => flushRef.current(false)).current;

  // A closing or hidden page cannot wait for the snackbar: send what is pending.
  useEffect(() => {
    const onHide = () => flushRef.current(true);
    const onVisibility = () => document.visibilityState === "hidden" && onHide();
    window.addEventListener("pagehide", onHide);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      window.removeEventListener("pagehide", onHide);
      document.removeEventListener("visibilitychange", onVisibility);
      window.clearTimeout(snackTimer.current);
      flushRef.current(true);
    };
  }, []);

  /** Dismisses notifications: out of the list now, on the device after the snackbar. */
  const queueDismiss = (list: Notif[]) => {
    const fresh = list.filter((n) => !pending.current.some((p) => p.key === n.key));
    if (fresh.length === 0) return;
    pending.current.push(...fresh);
    setDismissed((d) => new Set([...d, ...fresh.map((n) => n.key)]));
    const all = pending.current;
    const apps = new Set(all.map((n) => n.pkg));
    const text =
      all.length === 1
        ? `Dismissed ${displayTitle(all[0], label(all[0].pkg))}`
        : apps.size === 1
          ? `Dismissed ${all.length} notifications from ${label(all[0].pkg)}`
          : `Dismissed ${all.length} notifications`;
    showSnack(
      {
        text,
        action: {
          label: "Undo",
          run: () => {
            pending.current = [];
            setDismissed(new Set());
          },
        },
        onClose: flushLater,
      },
      UNDO_DISMISS_MS,
    );
  };

  const run = (busy: string, command: Command, ok: (count?: number) => string) =>
    withToast(
      busy,
      async () => {
        const r = await send(command);
        if (!r.ok) throw new Error(r.error ?? "failed");
        return r;
      },
      (r) => ({ ok: true, text: ok(r.count) }),
    );

  const open = (n: Notif) => void run("Opening…", { cmd: "open", key: n.key }, () => `Sent to ${deviceLabel}`);
  const snooze = (n: Notif, name: string, ms: number) =>
    void run("Snoozing…", { cmd: "snooze", key: n.key, ms }, () => `Snoozed for ${name}`);
  const dismiss = (n: Notif) => queueDismiss([n]);
  const dismissAll = () => queueDismiss(clearables);

  // --- Hiding (a view setting: the phone keeps the notifications) ----------------

  /** Applies a hide or unhide and offers the opposite as Undo. */
  const setHidden = (what: HideTarget, hide: boolean) => {
    const apply = (h: boolean) =>
      what.kind === "key"
        ? hideNotification(deviceId, what.key, h)
        : what.kind === "app"
          ? hideRule(deviceId, { app: what.pkg }, h)
          : hideRule(deviceId, { channel: channelRule(what.pkg, what.channel) }, h);
    apply(hide)
      .then(() =>
        showSnack({
          text: hideText(what, hide, label),
          action: {
            label: "Undo",
            run: () => void apply(!hide).catch((e: Error) => showSnack({ error: true, text: e.message })),
          },
        }),
      )
      .catch((e: Error) => showSnack({ error: true, text: e.message }));
  };

  /** Show a hidden notification again: what hides it (a rule or the notification) goes. */
  const unhide = (n: Notif) => {
    const by = hiddenBy(n, view);
    if (by === "app") setHidden({ kind: "app", pkg: n.pkg, title: label(n.pkg) }, false);
    else if (by === "channel" && n.channel)
      setHidden({ kind: "channel", pkg: n.pkg, channel: n.channel, title: label(n.pkg) }, false);
    else setHidden({ kind: "key", key: n.key, title: displayTitle(n, label(n.pkg)) }, false);
  };
  const hide = (n: Notif) => setHidden({ kind: "key", key: n.key, title: displayTitle(n, label(n.pkg)) }, true);

  /** A swipe on a notification Android will not clear. */
  const blocked = (n: Notif) =>
    showSnack({
      text: `${displayTitle(n, label(n.pkg))} can't be dismissed (${n.ongoing ? "ongoing" : "not clearable"})`,
      action: { label: "Hide instead", run: () => hide(n) },
    });

  const toggleDnd = (on: boolean) =>
    void withToast(
      on ? "Turning Do not disturb on…" : "Turning Do not disturb off…",
      async () => {
        const res = await fetch(api(deviceId, "/dnd"), {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ on }),
        });
        return json<{ on: boolean; mode: number }>(res);
      },
      (s) => {
        setDnd(s);
        return { ok: true, text: `Do not disturb is ${s.on ? "on (priority only)" : "off"} on ${deviceLabel}` };
      },
    );

  const setMuted = (pkg: string, muted: boolean) =>
    void withToast(
      muted ? `Muting ${label(pkg)}…` : `Allowing ${label(pkg)}…`,
      async () => {
        const res = await fetch(api(deviceId, `/apps/${encodeURIComponent(pkg)}/notifications`), {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ muted }),
        });
        return json<{ muted: boolean }>(res);
      },
      (s) => ({
        ok: true,
        text: s.muted ? `${label(pkg)} can no longer notify on ${deviceLabel}` : `${label(pkg)} may notify again`,
      }),
    );

  const openMenu = (n: Notif, x: number, y: number) => {
    setMenu({ x, y, n, mute: null });
    fetch(api(deviceId, `/apps/${encodeURIComponent(n.pkg)}/notifications`))
      .then((r) => json<{ muted: boolean; supported: boolean }>(r))
      .then((mute) => setMenu((m) => (m && m.n.key === n.key ? { ...m, mute } : m)))
      .catch(() => setMenu((m) => (m && m.n.key === n.key ? { ...m, mute: { muted: false, supported: false } } : m)));
  };

  const toggleGroup = (pkg: string) =>
    setCollapsed((c) => {
      const next = new Set(c);
      if (next.has(pkg)) next.delete(pkg);
      else next.add(pkg);
      return next;
    });

  if (!online) {
    return (
      <div class="stage-scroll">
        <div class="nm-empty">
          <strong>{deviceLabel} is offline</strong>
          <span>Notifications show up here once the device is connected.</span>
        </div>
      </div>
    );
  }

  const activeFilters = Number(filters.showHidden) + Number(filters.hideSilent) + Number(filters.hideSystem);
  const ruleCount = view.apps.size + view.channels.size;

  return (
    <div class="stage-scroll">
      <div class="nm-wrap">
        <div class="nm-toolbar">
          <input
            class="search-input nm-filter"
            type="search"
            placeholder="Filter notifications..."
            value={filter}
            onInput={(e) => setFilter((e.target as HTMLInputElement).value)}
          />
          <button
            class={activeFilters > 0 ? "btn nm-filter-btn active" : "btn nm-filter-btn"}
            title="Show hidden, hide silent or system notifications"
            aria-haspopup="menu"
            aria-expanded={filterMenu !== null}
            onClick={(e) => {
              const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
              setFilterMenu(filterMenu ? null : { x: r.right, y: r.bottom + 4 });
            }}
          >
            <Icon name="filter" size={14} />
            <span>Filter{activeFilters > 0 ? ` · ${activeFilters}` : ""}</span>
          </button>
          <div class="nm-dnd" title="Silences the device except for priority interruptions">
            <Icon name="moon" />
            <span>Do not disturb</span>
            <label class="switch">
              <input
                type="checkbox"
                aria-label="Do not disturb"
                checked={dnd?.on ?? false}
                disabled={dnd === null}
                onChange={(e) => toggleDnd(e.currentTarget.checked)}
              />
              <span class="switch-track" />
            </label>
          </div>
          <button class="btn" title="Forward notifications to this browser" onClick={() => setForward("")}>
            <Icon name="send" size={14} />
            <span>Forward</span>
          </button>
          <button class="btn danger" disabled={clearable === 0} onClick={() => setConfirm("all")}>
            <Icon name="trash" size={14} />
            <span>Dismiss all</span>
          </button>
        </div>
        <div class="nm-status" role="status">
          <span class={phase === "live" ? "status-dot online" : "status-dot"} />
          {phase === "live" ? (
            <span>
              {total} notification{total === 1 ? "" : "s"} in {groups.length} app{groups.length === 1 ? "" : "s"}
              {hiddenCount > 0 && !filters.showHidden && (
                <>
                  {" · "}
                  <button class="nm-link nm-inline" onClick={() => changeFilters({ showHidden: true })}>
                    {hiddenCount} hidden
                  </button>
                </>
              )}
            </span>
          ) : phase === "error" ? (
            <span class="nm-error">{error ?? "Cannot reach the helper app"} (retrying…)</span>
          ) : (
            <span>{status || "Connecting…"}</span>
          )}
        </div>
        {phase === "live" && groups.length === 0 && (
          <div class="nm-empty">
            <strong>{filter.trim() ? "Nothing matches" : "No notifications"}</strong>
            <span>
              {filter.trim()
                ? "Try another filter."
                : hiddenCount > 0 || activeFilters > 0
                  ? "Everything left is hidden by a filter."
                  : `${deviceLabel} has nothing to show right now.`}
            </span>
          </div>
        )}
        {groups.map(({ pkg, list }) => {
          const closed = collapsed.has(pkg);
          const appHidden = view.apps.has(pkg);
          return (
            <section class="nm-group" key={pkg}>
              <div class="nm-group-bar">
                <button class="nm-group-head" aria-expanded={!closed} onClick={() => toggleGroup(pkg)}>
                  <span class={closed ? "nm-chevron" : "nm-chevron open"}>
                    <Icon name="chevron" size={14} />
                  </span>
                  <AppIcon device={deviceId} pkg={pkg} />
                  <span class="nm-group-name">{label(pkg)}</span>
                  {appHidden && <span class="nm-badge nm-badge-quiet">App hidden</span>}
                  <span class="nm-count">{list.length}</span>
                </button>
                <button
                  class="btn icon-only"
                  title={`More for ${label(pkg)}`}
                  aria-label={`More for ${label(pkg)}`}
                  onClick={(e) => {
                    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
                    setAppMenu({ x: r.right - 4, y: r.bottom + 4, pkg });
                  }}
                >
                  <Icon name="more" />
                </button>
              </div>
              {!closed &&
                list.map((n) => (
                  <Card
                    key={n.key}
                    n={n}
                    title={displayTitle(n, label(n.pkg))}
                    hidden={hiddenBy(n, view)}
                    now={now}
                    deviceId={deviceId}
                    onOpen={() => open(n)}
                    onDismiss={() => dismiss(n)}
                    onBlocked={() => blocked(n)}
                    onHide={() => hide(n)}
                    onUnhide={() => unhide(n)}
                    onMenu={(x, y) => openMenu(n, x, y)}
                    onAction={(index) => void run("Sending…", { cmd: "action", key: n.key, index }, () => "Sent")}
                    onReply={(index, text) =>
                      run("Sending reply…", { cmd: "reply", key: n.key, index, text }, () => "Reply sent").then(
                        (r) => !!r,
                      )
                    }
                  />
                ))}
            </section>
          );
        })}
      </div>
      {filterMenu && (
        <FilterMenu
          at={filterMenu}
          filters={filters}
          view={view}
          ruleCount={ruleCount}
          label={label}
          onChange={changeFilters}
          onUnhide={(what) => setHidden(what, false)}
          onClose={() => setFilterMenu(null)}
        />
      )}
      {appMenu && (
        <AppMenu
          at={appMenu}
          label={label(appMenu.pkg)}
          hidden={view.apps.has(appMenu.pkg)}
          onClose={() => setAppMenu(null)}
          onToggle={() =>
            setHidden({ kind: "app", pkg: appMenu.pkg, title: label(appMenu.pkg) }, !view.apps.has(appMenu.pkg))
          }
          onForward={() => setForward(appMenu.pkg)}
        />
      )}
      {menu && (
        <CardMenu
          menu={menu}
          label={label(menu.n.pkg)}
          hidden={hiddenBy(menu.n, view)}
          appHidden={view.apps.has(menu.n.pkg)}
          channelHidden={!!menu.n.channel && view.channels.has(channelRule(menu.n.pkg, menu.n.channel))}
          onClose={() => setMenu(null)}
          onOpen={() => open(menu.n)}
          onDismiss={() => dismiss(menu.n)}
          onSnooze={(name, ms) => snooze(menu.n, name, ms)}
          onMute={() => setConfirm({ mute: menu.n.pkg })}
          onAllow={() => setMuted(menu.n.pkg, false)}
          onForward={() => setForward(menu.n.pkg)}
          onHide={() => hide(menu.n)}
          onUnhide={() => unhide(menu.n)}
          onHideApp={() =>
            setHidden({ kind: "app", pkg: menu.n.pkg, title: label(menu.n.pkg) }, !view.apps.has(menu.n.pkg))
          }
          onHideChannel={() => {
            const ch = menu.n.channel;
            if (!ch) return;
            const on = !view.channels.has(channelRule(menu.n.pkg, ch));
            setHidden({ kind: "channel", pkg: menu.n.pkg, channel: ch, title: label(menu.n.pkg) }, on);
          }}
        />
      )}
      {confirm === "all" && (
        <Confirm
          title={`Dismiss ${clearable} notification${clearable === 1 ? "" : "s"}?`}
          action="Dismiss all"
          onCancel={() => setConfirm(null)}
          onConfirm={() => {
            setConfirm(null);
            dismissAll();
          }}
        >
          The {clearable} notification{clearable === 1 ? "" : "s"} listed here that can be cleared on{" "}
          <strong>{deviceLabel}</strong> are dismissed (hidden ones and ongoing ones like media and downloads stay).
          You can undo for a few seconds.
        </Confirm>
      )}
      {confirm && confirm !== "all" && (
        <Confirm
          title={`Mute ${label(confirm.mute)}?`}
          action="Mute"
          onCancel={() => setConfirm(null)}
          onConfirm={() => {
            const pkg = confirm.mute;
            setConfirm(null);
            setMuted(pkg, true);
          }}
        >
          <strong>{label(confirm.mute)}</strong> on <strong>{deviceLabel}</strong> loses its notification permission
          and may restart. Allow it again from the notification menu, or in the device's app settings. (Muting changes
          the phone; "Hide" only changes this view.)
        </Confirm>
      )}
      {forward !== null && (
        <NotifySettings
          deviceId={deviceId}
          deviceLabel={deviceLabel}
          focusPackage={forward || undefined}
          focusLabel={forward ? label(forward) : undefined}
          onClose={() => setForward(null)}
        />
      )}
      {snack &&
        createPortal(
          <div class={snack.error ? "nm-snackbar error" : "nm-snackbar"} role="status" aria-live="polite" key={snack.id}>
            <span class="nm-snackbar-text">{snack.text}</span>
            {snack.action && (
              <button
                class="nm-snackbar-action"
                onClick={() => {
                  const run = snack.action?.run;
                  closeSnack(snack.id, true);
                  run?.();
                }}
              >
                <BtnIcon name="undo" />
                {snack.action.label}
              </button>
            )}
          </div>,
          portalRoot(),
        )}
    </div>
  );
}

/** What a hide acts on. */
type HideTarget =
  | { kind: "key"; key: string; title: string }
  | { kind: "app"; pkg: string; title: string }
  | { kind: "channel"; pkg: string; channel: string; title: string };

function hideText(what: HideTarget, hide: boolean, label: (pkg: string) => string): string {
  switch (what.kind) {
    case "key":
      return hide ? `Hid ${what.title}` : `Showing ${what.title} again`;
    case "app":
      return hide ? `Hid all from ${label(what.pkg)}` : `Showing ${label(what.pkg)} again`;
    case "channel":
      return hide
        ? `Hid channel ${channelTitle(what.channel)} of ${label(what.pkg)}`
        : `Showing channel ${channelTitle(what.channel)} of ${label(what.pkg)} again`;
  }
}

/** A channel id as a name: `usb_debugging` is "Usb debugging". */
function channelTitle(id: string): string {
  const spaced = id.replace(/[_.-]+/g, " ").trim();
  return /[a-z]/i.test(spaced) ? spaced.charAt(0).toUpperCase() + spaced.slice(1) : id;
}

function MSwitch({ on }: { on: boolean }) {
  return (
    <span class={on ? "mswitch on" : "mswitch"} aria-hidden="true">
      <span class="mswitch-thumb" />
    </span>
  );
}

/** A menu at a point, in <body>: closes on an outside press, Escape or scroll. */
function useMenuBehavior(ref: { current: HTMLElement | null }, onClose: () => void, ignore?: string) {
  useEffect(() => {
    const onDown = (e: Event) => {
      const t = e.target as HTMLElement;
      // The button that opened the menu toggles it itself.
      if (ignore && t.closest?.(ignore)) return;
      if (!ref.current?.contains(t)) onClose();
    };
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    document.addEventListener("pointerdown", onDown);
    document.addEventListener("keydown", onKey);
    window.addEventListener("scroll", onClose, true);
    return () => {
      document.removeEventListener("pointerdown", onDown);
      document.removeEventListener("keydown", onKey);
      window.removeEventListener("scroll", onClose, true);
    };
  }, []);
}

/** Keeps a menu opened at (x, y) on screen; `right` aligns its right edge to x. */
function usePlacement(ref: { current: HTMLElement | null }, x: number, y: number, right: boolean, dep: unknown) {
  const [pos, setPos] = useState({ left: x, top: y });
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    const left = right ? x - r.width : x;
    setPos({
      left: Math.max(8, Math.min(left, window.innerWidth - r.width - 8)),
      top: Math.max(8, Math.min(y, window.innerHeight - r.height - 8)),
    });
  }, [x, y, dep]);
  return pos;
}

interface FilterMenuProps {
  at: { x: number; y: number };
  filters: NmFilters;
  view: HiddenView;
  ruleCount: number;
  label: (pkg: string) => string;
  onChange: (patch: Partial<NmFilters>) => void;
  onUnhide: (what: HideTarget) => void;
  onClose: () => void;
}

/** The filter menu: what the list shows, and the hidden apps and channels to manage. */
function FilterMenu({ at, filters, view, ruleCount, label, onChange, onUnhide, onClose }: FilterMenuProps) {
  const ref = useRef<HTMLDivElement>(null);
  useMenuBehavior(ref, onClose, ".nm-filter-btn");
  const pos = usePlacement(ref, at.x, at.y, true, ruleCount);
  const row = (icon: keyof typeof ICONS, text: string, title: string, on: boolean, set: (v: boolean) => void) => (
    <button class="menu-item" role="menuitemcheckbox" aria-checked={on} title={title} onClick={() => set(!on)}>
      <span class="menu-item-icon">
        <Icon name={icon} />
        {text}
      </span>
      <MSwitch on={on} />
    </button>
  );
  const apps = [...view.apps].sort();
  const channels = [...view.channels].sort();
  return createPortal(
    <div
      ref={ref}
      class="menu-dropdown pointer-menu nm-menu nm-filter-menu"
      style={{ top: `${pos.top}px`, left: `${pos.left}px` }}
    >
      <div class="menu-label nm-menu-title">Show in this list</div>
      {row("eye", "Show hidden", "List what you hid, dimmed, with an Unhide action", filters.showHidden, (v) =>
        onChange({ showHidden: v }),
      )}
      {row(
        "bellOff",
        "Hide silent notifications",
        "Notifications Android ranks low or minimum importance (the shade's Silent section)",
        filters.hideSilent,
        (v) => onChange({ hideSilent: v }),
      )}
      {row(
        "filter",
        "Hide system notifications",
        "Android and its settings, permission and USB status messages (the hub's system package list)",
        filters.hideSystem,
        (v) => onChange({ hideSystem: v }),
      )}
      <div class="menu-sep" />
      <div class="menu-label nm-menu-title">Hidden apps and channels{ruleCount ? ` (${ruleCount})` : ""}</div>
      {ruleCount === 0 && (
        <div class="menu-hint">None. Hide an app or channel from a notification's menu. Only this view changes.</div>
      )}
      {apps.map((pkg) => (
        <button
          key={`a:${pkg}`}
          class="menu-item"
          title="Show this app's notifications again"
          onClick={() => onUnhide({ kind: "app", pkg, title: label(pkg) })}
        >
          <span class="menu-item-icon">
            <Icon name="eye" />
            {label(pkg)} · unhide
          </span>
        </button>
      ))}
      {channels.map((rule) => {
        const i = rule.indexOf(":");
        const pkg = rule.slice(0, i);
        const channel = rule.slice(i + 1);
        return (
          <button
            key={`c:${rule}`}
            class="menu-item"
            title="Show this channel's notifications again"
            onClick={() => onUnhide({ kind: "channel", pkg, channel, title: label(pkg) })}
          >
            <span class="menu-item-icon">
              <Icon name="eye" />
              {label(pkg)}: {channelTitle(channel)} · unhide
            </span>
          </button>
        );
      })}
    </div>,
    portalRoot(),
  );
}

interface AppMenuProps {
  at: { x: number; y: number };
  label: string;
  hidden: boolean;
  onClose: () => void;
  onToggle: () => void;
  onForward: () => void;
}

/** The overflow of an app's group header. */
function AppMenu({ at, label, hidden, onClose, onToggle, onForward }: AppMenuProps) {
  const ref = useRef<HTMLDivElement>(null);
  useMenuBehavior(ref, onClose);
  const pos = usePlacement(ref, at.x, at.y, true, hidden);
  const item = (icon: keyof typeof ICONS, text: string, run: () => void, title?: string) => (
    <button
      class="menu-item"
      title={title}
      onClick={() => {
        onClose();
        run();
      }}
    >
      <span class="menu-item-icon">
        <Icon name={icon} />
        {text}
      </span>
    </button>
  );
  return createPortal(
    <div ref={ref} class="menu-dropdown pointer-menu nm-menu" style={{ top: `${pos.top}px`, left: `${pos.left}px` }}>
      <div class="menu-label nm-menu-title">{label}</div>
      {hidden
        ? item("eye", "Show app again", onToggle, "Removes the hide rule; only adbhub's view changes")
        : item("eyeOff", "Hide app", onToggle, "Hides all its notifications in adbhub; the phone keeps them")}
      {item("send", "Forward to this browser…", onForward)}
    </div>,
    portalRoot(),
  );
}

function AppIcon({ device, pkg }: { device: string; pkg: string }) {
  const [missing, setMissing] = useState(false);
  useEffect(() => setMissing(false), [pkg]);
  return missing ? (
    <span class="nm-icon nm-icon-blank" aria-hidden="true" />
  ) : (
    <img class="nm-icon" src={appIconUrl(device, pkg)} alt="" loading="lazy" onError={() => setMissing(true)} />
  );
}

interface CardProps {
  n: Notif;
  /** The title to show (a stand-in when the notification has none). */
  title: string;
  /** Why the notification is hidden, when the list shows hidden ones. */
  hidden: HiddenBy | null;
  now: number;
  deviceId: string;
  onOpen: () => void;
  onDismiss: () => void;
  /** A swipe on a notification that cannot be dismissed. */
  onBlocked: () => void;
  onHide: () => void;
  onUnhide: () => void;
  onMenu: (x: number, y: number) => void;
  onAction: (index: number) => void;
  onReply: (index: number, text: string) => Promise<boolean>;
}

function Card({ n, title, hidden, now, onOpen, onDismiss, onBlocked, onHide, onUnhide, onMenu, onAction, onReply }: CardProps) {
  const [expanded, setExpanded] = useState(false);
  const [replying, setReplying] = useState<number | null>(null);
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);
  const press = useRef<{ timer: number; fired: boolean } | null>(null);
  // Swipe to dismiss, like the Android shade: drag sideways past ~35% of
  // the width (or flick) and let go.
  const [dx, setDx] = useState(0);
  const [gone, setGone] = useState<0 | 1 | -1>(0);
  const [folded, setFolded] = useState(false);
  const swipe = useRef<{ id: number; x: number; y: number; t: number; axis: "x" | "y" | null; w: number } | null>(null);

  const body = n.text ?? "";
  const full = n.big_text && n.big_text.length > body.length ? n.big_text : body;
  const expandable = full.length > 140 || full.includes("\n") || full !== body;
  const canDismiss = n.clearable !== false && !n.ongoing;

  useEffect(() => {
    if (!gone) return;
    // Slide out first, then fold the gap. The dismissal itself is queued
    // (and can be undone) by the list: the card is dropped there.
    const fold = window.setTimeout(() => setFolded(true), 160);
    const queue = window.setTimeout(onDismiss, 200);
    return () => {
      window.clearTimeout(fold);
      window.clearTimeout(queue);
    };
  }, [gone]);

  const startSwipe = (e: PointerEvent) => {
    if (e.button !== 0 || gone) return;
    const t = e.target as HTMLElement;
    if (t.closest("button, a, input, textarea, select, form")) return;
    const w = (e.currentTarget as HTMLElement).offsetWidth || 1;
    swipe.current = { id: e.pointerId, x: e.clientX, y: e.clientY, t: performance.now(), axis: null, w };
  };
  const moveSwipe = (e: PointerEvent) => {
    const s = swipe.current;
    if (!s || s.id !== e.pointerId) return;
    const mx = e.clientX - s.x;
    const my = e.clientY - s.y;
    if (!s.axis) {
      if (Math.abs(mx) < 8 && Math.abs(my) < 8) return;
      s.axis = Math.abs(mx) > Math.abs(my) ? "x" : "y";
      if (s.axis === "x") (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    }
    if (s.axis !== "x") return;
    cancelPress();
    // Ongoing ones only give a little: they cannot be swiped away.
    setDx(canDismiss ? mx : mx * 0.15);
  };
  const endSwipe = (e: PointerEvent) => {
    const s = swipe.current;
    if (!s || s.id !== e.pointerId) return;
    swipe.current = null;
    if (s.axis !== "x") return;
    const mx = e.clientX - s.x;
    const speed = Math.abs(mx) / Math.max(1, performance.now() - s.t);
    const far = Math.abs(mx) > s.w * 0.35 || (speed > 0.6 && Math.abs(mx) > 40);
    if (canDismiss && far) {
      setGone(mx > 0 ? 1 : -1);
    } else {
      // Springs back; for one Android will not clear, say why.
      setDx(0);
      if (!canDismiss && (far || Math.abs(mx) > 24)) onBlocked();
    }
  };

  // Long press (touch) opens the menu, like a right click.
  const onPointerDown = (e: PointerEvent) => {
    startSwipe(e);
    if (e.pointerType !== "touch") return;
    const { clientX, clientY } = e;
    const state = { timer: 0, fired: false };
    state.timer = window.setTimeout(() => {
      state.fired = true;
      onMenu(clientX, clientY);
    }, 550);
    press.current = state;
  };
  const cancelPress = () => {
    if (press.current) window.clearTimeout(press.current.timer);
  };

  const submit = async (index: number) => {
    const value = text.trim();
    if (!value) return;
    setSending(true);
    const ok = await onReply(index, value);
    setSending(false);
    if (ok) {
      setText("");
      setReplying(null);
    }
  };

  const actions: [NotifAction, number][] = (n.actions ?? []).map((a, i) => [a, i]);

  return (
    <article
      class={`nm-card${swipe.current?.axis === "x" ? " swiping" : ""}${gone ? " gone" : ""}${folded ? " folded" : ""}${hidden ? " is-hidden" : ""}`}
      style={{
        transform: gone ? `translateX(${gone * 110}%)` : dx ? `translateX(${dx}px)` : undefined,
        opacity: gone ? 0 : dx ? Math.max(0.25, 1 - Math.abs(dx) / 400) : undefined,
      }}
      onContextMenu={(e) => {
        e.preventDefault();
        if (swipe.current?.axis === "x") return;
        onMenu(e.clientX, e.clientY);
      }}
      onPointerDown={onPointerDown}
      onPointerUp={(e) => {
        cancelPress();
        endSwipe(e);
      }}
      onPointerMove={(e) => {
        if (press.current && swipe.current && (Math.abs(e.clientX - swipe.current.x) > 8 || Math.abs(e.clientY - swipe.current.y) > 8)) cancelPress();
        moveSwipe(e);
      }}
      onPointerCancel={(e) => {
        cancelPress();
        swipe.current = null;
        setDx(0);
        void e;
      }}
    >
      <div class="nm-card-main">
        <div class="nm-card-head">
          <span class="nm-title">{title}</span>
          {hidden && <span class="nm-badge nm-badge-quiet">{HIDDEN_LABEL[hidden]}</span>}
          {n.ongoing && <span class="nm-badge">Ongoing</span>}
          {isSilent(n) && <span class="nm-badge nm-badge-quiet">Silent</span>}
          <time class="nm-time" dateTime={new Date(n.post_time).toISOString()} title={new Date(n.post_time).toLocaleString()}>
            {timeAgo(n.post_time, now)}
          </time>
        </div>
        {full && (
          <div class={expanded ? "nm-text expanded" : "nm-text"}>{expanded ? full : body || full}</div>
        )}
        {expandable && (
          <button class="nm-link" onClick={() => setExpanded(!expanded)}>
            <BtnIcon name={expanded ? "chevronUp" : "chevronDown"} />
            {expanded ? "Show less" : "Show more"}
          </button>
        )}
        {actions.length > 0 && (
          <div class="nm-actions">
            {actions.map(([a, i]) =>
              a.has_intent === false ? null : a.reply ? (
                <button
                  key={i}
                  class={replying === i ? "btn primary nm-action" : "btn nm-action"}
                  onClick={() => setReplying(replying === i ? null : i)}
                >
                  <BtnIcon name="reply" />
                  {a.title || "Reply"}
                </button>
              ) : (
                <button key={i} class="btn nm-action" onClick={() => onAction(i)}>
                  <BtnIcon name="arrowRight" />
                  {a.title || `Action ${i + 1}`}
                </button>
              ),
            )}
          </div>
        )}
        {replying !== null && (
          <form
            class="nm-reply"
            onSubmit={(e) => {
              e.preventDefault();
              void submit(replying);
            }}
          >
            <input
              class="search-input"
              autoFocus
              placeholder={n.actions?.[replying]?.reply_label || "Reply…"}
              value={text}
              disabled={sending}
              onInput={(e) => setText((e.target as HTMLInputElement).value)}
            />
            <button class="btn primary" type="submit" disabled={sending || !text.trim()}>
              <Icon name="send" size={14} />
              <span>Send</span>
            </button>
          </form>
        )}
      </div>
      <div class="nm-card-tools">
        {n.has_intent !== false && (
          <button class="btn icon-only" title="Open on the device" aria-label="Open on the device" onClick={onOpen}>
            <Icon name="open" />
          </button>
        )}
        {canDismiss && (
          <button class="btn icon-only" title="Dismiss on the phone" aria-label="Dismiss" onClick={onDismiss}>
            <Icon name="dismiss" />
          </button>
        )}
        {hidden ? (
          <button class="btn icon-only" title="Show again" aria-label="Unhide" onClick={onUnhide}>
            <Icon name="eye" />
          </button>
        ) : (
          <button class="btn icon-only" title="Hide in adbhub (the phone keeps it)" aria-label="Hide" onClick={onHide}>
            <Icon name="eyeOff" />
          </button>
        )}
        <button
          class="btn icon-only"
          title="More"
          aria-label="More actions"
          onClick={(e) => {
            const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
            onMenu(r.right - 4, r.bottom + 4);
          }}
        >
          <Icon name="more" />
        </button>
      </div>
    </article>
  );
}

interface MenuProps {
  menu: MenuState;
  label: string;
  hidden: HiddenBy | null;
  appHidden: boolean;
  channelHidden: boolean;
  onClose: () => void;
  onOpen: () => void;
  onDismiss: () => void;
  onSnooze: (name: string, ms: number) => void;
  onMute: () => void;
  onAllow: () => void;
  onForward: () => void;
  onHide: () => void;
  onUnhide: () => void;
  onHideApp: () => void;
  onHideChannel: () => void;
}

/** The notification menu: at the pointer, in <body> so no ancestor offsets it. */
function CardMenu({
  menu,
  label,
  hidden,
  appHidden,
  channelHidden,
  onClose,
  onOpen,
  onDismiss,
  onSnooze,
  onMute,
  onAllow,
  onForward,
  onHide,
  onUnhide,
  onHideApp,
  onHideChannel,
}: MenuProps) {
  const ref = useRef<HTMLDivElement>(null);
  const { n, mute } = menu;
  useMenuBehavior(ref, onClose);
  const pos = usePlacement(ref, menu.x, menu.y, false, mute);

  const item = (icon: keyof typeof ICONS, text: string, run: () => void, opts: { danger?: boolean; disabled?: boolean; title?: string } = {}) => (
    <button
      class={opts.danger ? "menu-item danger" : "menu-item"}
      disabled={opts.disabled}
      title={opts.title}
      onClick={() => {
        onClose();
        run();
      }}
    >
      <span class="menu-item-icon">
        <Icon name={icon} />
        {text}
      </span>
    </button>
  );

  return createPortal(
    <div ref={ref} class="menu-dropdown pointer-menu nm-menu" style={{ top: `${pos.top}px`, left: `${pos.left}px` }}>
      <div class="menu-label nm-menu-title">{label}</div>
      {n.has_intent !== false && item("open", "Open on the device", onOpen)}
      {n.clearable !== false && !n.ongoing && item("dismiss", "Dismiss", onDismiss)}
      <div class="menu-sep" />
      {SNOOZES.map(([name, ms]) => item("snooze", `Snooze for ${name}`, () => onSnooze(name, ms)))}
      <div class="menu-sep" />
      <div class="menu-label nm-menu-title">Hide in adbhub (the phone keeps them)</div>
      {hidden === "notification" || hidden === null
        ? hidden
          ? item("eye", "Show this notification again", onUnhide)
          : item("eyeOff", "Hide this notification", onHide)
        : item("eye", hidden === "app" ? "Show this app again" : "Show this channel again", onUnhide)}
      {item(
        appHidden ? "eye" : "eyeOff",
        appHidden ? `Show all from ${label} again` : `Hide all from ${label}`,
        onHideApp,
      )}
      {n.channel &&
        item(
          channelHidden ? "eye" : "eyeOff",
          channelHidden ? `Show channel "${channelTitle(n.channel)}" again` : `Hide channel "${channelTitle(n.channel)}"`,
          onHideChannel,
        )}
      <div class="menu-sep" />
      <div class="menu-label nm-menu-title">On the phone</div>
      {mute === null
        ? item("bellOff", "Checking notification setting…", () => {}, { disabled: true })
        : !mute.supported
          ? item("bellOff", "Mute this app's notifications", () => {}, {
              disabled: true,
              title: "Needs Android 13 or newer",
            })
          : mute.muted
            ? item("bell", "Allow this app's notifications", onAllow, { title: "Changes the phone's notification setting" })
            : item("bellOff", "Mute this app's notifications…", onMute, {
                danger: true,
                title: "Changes the phone's notification setting (Hide only changes this view)",
              })}
      {item("send", "Forward to this browser…", onForward)}
    </div>,
    portalRoot(),
  );
}

function Confirm({
  title,
  action,
  children,
  onCancel,
  onConfirm,
}: {
  title: string;
  action: string;
  children: ComponentChildren;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  return (
    <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && onCancel()}>
      <div class="modal-card">
        <div class="modal-header">
          <h2>{title}</h2>
        </div>
        <div class="modal-msg">{children}</div>
        <div class="modal-actions">
          <button class="btn" onClick={onCancel}>
            <BtnIcon name="x" />
            Cancel
          </button>
          <button class="btn danger" autoFocus onClick={onConfirm}>
            <BtnIcon name="trash" />
            {action}
          </button>
        </div>
      </div>
    </div>
  );
}

