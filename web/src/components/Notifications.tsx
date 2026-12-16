import type { ComponentChildren } from "preact";
import { createPortal } from "preact/compat";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import {
  type Command,
  type Notif,
  type NotifAction,
  appIconUrl,
  byNewest,
  isSilent,
  listable,
  matches,
  packageLabel,
  timeAgo,
  useNotificationStream,
} from "../notifications";
import { policy, useLite } from "../connection";
import { withToast } from "../toast";
import { NotifySettings } from "./NotifySettings";
import "./Notifications.css";
import { portalRoot } from "../portal";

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
  reply: (
    <>
      <path d="M9 14 4 9l5-5" />
      <path d="M4 9h10a6 6 0 0 1 6 6v3" />
    </>
  ),
  check: <path d="M20 6 9 17l-5-5" />,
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

/** The Notifications tab: the device's active notifications, live, with actions. */
export function Notifications({ deviceId, deviceLabel, online }: Props) {
  const { items, phase, status, error, send } = useNotificationStream(deviceId, online);
  const [filter, setFilter] = useState("");
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [labels, setLabels] = useState<Map<string, string>>(new Map());
  const [now, setNow] = useState(Date.now());
  const [menu, setMenu] = useState<MenuState | null>(null);
  const [confirm, setConfirm] = useState<"all" | { mute: string } | null>(null);
  const [forward, setForward] = useState<string | null>(null);
  const [dnd, setDnd] = useState<{ on: boolean; mode: number } | null>(null);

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

  const groups = useMemo(() => {
    const byApp = new Map<string, Notif[]>();
    for (const n of listable(items.values())) {
      if (!matches(n, label(n.pkg), filter)) continue;
      byApp.set(n.pkg, [...(byApp.get(n.pkg) ?? []), n]);
    }
    return [...byApp.entries()]
      .map(([pkg, list]) => ({ pkg, list: list.sort(byNewest) }))
      .sort((a, b) => byNewest(a.list[0], b.list[0]));
  }, [items, filter, labels]);

  const total = groups.reduce((s, g) => s + g.list.length, 0);
  const clearable = [...items.values()].filter((n) => n.clearable !== false && !n.ongoing).length;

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

  const dismiss = (n: Notif) => void run("Dismissing…", { cmd: "dismiss", key: n.key }, () => "Dismissed");
  const open = (n: Notif) => void run("Opening…", { cmd: "open", key: n.key }, () => `Sent to ${deviceLabel}`);
  const snooze = (n: Notif, name: string, ms: number) =>
    void run("Snoozing…", { cmd: "snooze", key: n.key, ms }, () => `Snoozed for ${name}`);
  const dismissAll = () =>
    void run("Dismissing all…", { cmd: "dismiss_all" }, (c) => `Dismissed ${c ?? 0} notifications`);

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
            <span>{filter.trim() ? "Try another filter." : `${deviceLabel} has nothing to show right now.`}</span>
          </div>
        )}
        {groups.map(({ pkg, list }) => {
          const closed = collapsed.has(pkg);
          return (
            <section class="nm-group" key={pkg}>
              <button class="nm-group-head" aria-expanded={!closed} onClick={() => toggleGroup(pkg)}>
                <span class={closed ? "nm-chevron" : "nm-chevron open"}>
                  <Icon name="chevron" size={14} />
                </span>
                <AppIcon device={deviceId} pkg={pkg} />
                <span class="nm-group-name">{label(pkg)}</span>
                <span class="nm-count">{list.length}</span>
              </button>
              {!closed &&
                list.map((n) => (
                  <Card
                    key={n.key}
                    n={n}
                    now={now}
                    deviceId={deviceId}
                    onOpen={() => open(n)}
                    onDismiss={() => dismiss(n)}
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
      {menu && (
        <CardMenu
          menu={menu}
          label={label(menu.n.pkg)}
          onClose={() => setMenu(null)}
          onOpen={() => open(menu.n)}
          onDismiss={() => dismiss(menu.n)}
          onSnooze={(name, ms) => snooze(menu.n, name, ms)}
          onMute={() => setConfirm({ mute: menu.n.pkg })}
          onAllow={() => setMuted(menu.n.pkg, false)}
          onForward={() => setForward(menu.n.pkg)}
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
          Every notification on <strong>{deviceLabel}</strong> that can be cleared is dismissed. Ongoing ones (media,
          downloads) stay.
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
          and may restart. Allow it again from the notification menu, or in the device's app settings.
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
    </div>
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
  now: number;
  deviceId: string;
  onOpen: () => void;
  onDismiss: () => void;
  onMenu: (x: number, y: number) => void;
  onAction: (index: number) => void;
  onReply: (index: number, text: string) => Promise<boolean>;
}

function Card({ n, now, onOpen, onDismiss, onMenu, onAction, onReply }: CardProps) {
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
    // Slide out first, then fold the gap.
    const fold = window.setTimeout(() => setFolded(true), 200);
    // Still here after a while: the dismiss did not go through.
    const back = window.setTimeout(() => {
      setGone(0);
      setFolded(false);
      setDx(0);
    }, 5000);
    return () => {
      window.clearTimeout(fold);
      window.clearTimeout(back);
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
    if (canDismiss && (Math.abs(mx) > s.w * 0.35 || (speed > 0.6 && Math.abs(mx) > 40))) {
      setGone(mx > 0 ? 1 : -1);
      onDismiss();
    } else {
      setDx(0);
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
      class={`nm-card${swipe.current?.axis === "x" ? " swiping" : ""}${gone ? " gone" : ""}${folded ? " folded" : ""}`}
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
          <span class="nm-title">{n.title || n.sub_text || "(no title)"}</span>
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
            {expanded ? "Show less" : "Show more"}
          </button>
        )}
        {actions.length > 0 && (
          <div class="nm-actions">
            {actions.map(([a, i]) =>
              a.has_intent === false ? null : a.reply ? (
                <button
                  key={i}
                  class={replying === i ? "btn primary" : "btn"}
                  onClick={() => setReplying(replying === i ? null : i)}
                >
                  <Icon name="reply" size={14} />
                  <span>{a.title || "Reply"}</span>
                </button>
              ) : (
                <button key={i} class="btn" onClick={() => onAction(i)}>
                  <Icon name="check" size={14} />
                  <span>{a.title || `Action ${i + 1}`}</span>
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
          <button class="btn icon-only" title="Dismiss" aria-label="Dismiss" onClick={onDismiss}>
            <Icon name="dismiss" />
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
  onClose: () => void;
  onOpen: () => void;
  onDismiss: () => void;
  onSnooze: (name: string, ms: number) => void;
  onMute: () => void;
  onAllow: () => void;
  onForward: () => void;
}

/** The notification menu: at the pointer, in <body> so no ancestor offsets it. */
function CardMenu({ menu, label, onClose, onOpen, onDismiss, onSnooze, onMute, onAllow, onForward }: MenuProps) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ left: menu.x, top: menu.y });
  const { n, mute } = menu;

  useEffect(() => {
    const onDown = (e: Event) => {
      if (!ref.current?.contains(e.target as Node)) onClose();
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

  // Keep it on screen.
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    setPos({
      left: Math.max(8, Math.min(menu.x, window.innerWidth - r.width - 8)),
      top: Math.max(8, Math.min(menu.y, window.innerHeight - r.height - 8)),
    });
  }, [menu.x, menu.y, mute]);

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
      {mute === null
        ? item("bellOff", "Checking notification setting…", () => {}, { disabled: true })
        : !mute.supported
          ? item("bellOff", "Mute this app's notifications", () => {}, {
              disabled: true,
              title: "Needs Android 13 or newer",
            })
          : mute.muted
            ? item("bell", "Allow this app's notifications", onAllow)
            : item("bellOff", "Mute this app's notifications…", onMute, { danger: true })}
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
            Cancel
          </button>
          <button class="btn danger" autoFocus onClick={onConfirm}>
            {action}
          </button>
        </div>
      </div>
    </div>
  );
}

