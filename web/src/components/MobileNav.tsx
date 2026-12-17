import type { JSX } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import "./MobileNav.css";

/** One destination in the phone navigation (a tab, or an entry of a menu). */
export interface NavItem {
  id: string;
  label: string;
  icon: JSX.Element;
  active?: boolean;
  disabled?: boolean;
  badge?: number;
  onSelect: () => void;
}

/** Closes a popup on a press outside `ref` or on Escape. */
function useDismiss(open: boolean, close: () => void, ref: { current: HTMLElement | null }) {
  useEffect(() => {
    if (!open) return;
    const onDown = (e: PointerEvent) => {
      if (!ref.current?.contains(e.target as Node)) close();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") close();
    };
    document.addEventListener("pointerdown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);
}

const MORE_ICON = (
  <svg width="20" height="20" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
    <circle cx="5" cy="12" r="1.9" />
    <circle cx="12" cy="12" r="1.9" />
    <circle cx="19" cy="12" r="1.9" />
  </svg>
);

/**
 * The phone layout's bottom tab bar (hidden on wider screens): the main
 * destinations as tabs, the rest in a "More" menu that opens above it.
 */
export function MobileTabBar({ tabs, more }: { tabs: NavItem[]; more: NavItem[] }) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLElement>(null);
  useDismiss(open, () => setOpen(false), ref);
  const moreActive = more.some((m) => m.active);
  return (
    <nav class="mobile-tabbar" aria-label="Views" ref={ref}>
      {tabs.map((t) => (
        <button
          key={t.id}
          class={t.active ? "mtab active" : "mtab"}
          aria-current={t.active ? "page" : undefined}
          disabled={t.disabled}
          onClick={() => {
            setOpen(false);
            t.onSelect();
          }}
        >
          <span class="mtab-pill">
            {t.icon}
            {!!t.badge && <span class="mtab-badge">{t.badge}</span>}
          </span>
          <span class="mtab-label">{t.label}</span>
        </button>
      ))}
      {more.length > 0 && (
        <button
          class={moreActive || open ? "mtab active" : "mtab"}
          aria-haspopup="menu"
          aria-expanded={open}
          onClick={() => setOpen((o) => !o)}
        >
          <span class="mtab-pill">{MORE_ICON}</span>
          <span class="mtab-label">{moreActive ? more.find((m) => m.active)?.label : "More"}</span>
        </button>
      )}
      {open && (
        <div class="menu-dropdown mtab-menu" role="menu">
          {more.map((m) => (
            <button
              key={m.id}
              role="menuitemradio"
              aria-checked={!!m.active}
              class={m.active ? "menu-item active" : "menu-item"}
              disabled={m.disabled}
              onClick={() => {
                setOpen(false);
                m.onSelect();
              }}
            >
              <span class="menu-item-icon">
                {m.icon}
                {m.label}
              </span>
            </button>
          ))}
        </div>
      )}
    </nav>
  );
}

const CHEVRON = (
  <svg class="dswitch-chevron" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="m6 9 6 6 6-6" />
  </svg>
);

/**
 * The phone layout's device switcher (the title of the top bar): the selected
 * device with its state; tap to go to another device, the dashboard or the
 * file browser, or to add a device.
 */
export function DeviceSwitcher({
  current,
  devices,
  places,
}: {
  current: { label: string; online: boolean; sub?: string };
  devices: NavItem[];
  places: NavItem[];
}) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useDismiss(open, () => setOpen(false), ref);
  const pick = (i: NavItem) => {
    setOpen(false);
    i.onSelect();
  };
  return (
    <div class="menu-wrap dswitch" ref={ref}>
      <button
        class="dswitch-btn"
        title="Switch device"
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
      >
        <span class={current.online ? "status-dot online" : "status-dot"} />
        <span class="dswitch-label">{current.label}</span>
        {current.sub && <span class="dswitch-sub">{current.sub}</span>}
        {CHEVRON}
      </button>
      {open && (
        <div class="menu-dropdown dswitch-menu" role="menu">
          {places.map((p) => (
            <button key={p.id} role="menuitem" class={p.active ? "menu-item active" : "menu-item"} onClick={() => pick(p)}>
              <span class="menu-item-icon">
                {p.icon}
                {p.label}
              </span>
              {!!p.badge && <span class="mtab-badge static">{p.badge}</span>}
            </button>
          ))}
          {devices.length > 0 && <div class="menu-label">Devices</div>}
          {devices.map((d) => (
            <button
              key={d.id}
              role="menuitemradio"
              aria-checked={!!d.active}
              class={d.active ? "menu-item active" : "menu-item"}
              onClick={() => pick(d)}
            >
              <span class="menu-item-icon">
                {d.icon}
                {d.label}
              </span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
