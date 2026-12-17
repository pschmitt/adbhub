import type { ComponentChildren, JSX } from "preact";
import { createPortal } from "preact/compat";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { portalRoot } from "../portal";
import { BtnIcon } from "../icons";

/** One row of a context menu (and, through the palette, of the command palette). */
export interface MenuEntry {
  /** Stable key. */
  id: string;
  label: string;
  icon?: JSX.Element;
  /** Shown at the row's end: "Alt+H". */
  shortcut?: string;
  disabled?: boolean;
  danger?: boolean;
  /** Starts a new group: a separator above. */
  separatorBefore?: boolean;
  /** Extra words the palette matches. */
  keywords?: string;
  run: () => void;
}

export interface MenuState<T> {
  x: number;
  y: number;
  /** What the menu is for (a device id, ...). */
  target: T;
  /** The element to give the focus back to. */
  from: HTMLElement | null;
}

const EDGE = 8;

/**
 * A menu at the pointer: clamps to the viewport, closes on Esc, a click
 * elsewhere and when a list scrolls, moves with the arrow keys, and gives the
 * focus back to its trigger. Rows are `role="menuitem"`.
 */
export function ContextMenu({
  x,
  y,
  title,
  items,
  restoreFocus,
  onClose,
}: {
  x: number;
  y: number;
  title?: string;
  items: MenuEntry[];
  restoreFocus?: HTMLElement | null;
  onClose: () => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ left: x, top: y, ready: false });

  // Measure, then keep the menu inside the viewport (flip above the pointer
  // when it would run off the bottom).
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const w = el.offsetWidth;
    const h = el.offsetHeight;
    const left = Math.max(EDGE, Math.min(x, window.innerWidth - w - EDGE));
    let top = y;
    if (top + h > window.innerHeight - EDGE) top = Math.max(EDGE, Math.min(y - h, window.innerHeight - h - EDGE));
    setPos({ left, top, ready: true });
  }, [x, y, items.length]);

  const buttons = (): HTMLButtonElement[] =>
    Array.from(ref.current?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)') ?? []);

  useEffect(() => {
    buttons()[0]?.focus({ preventScroll: true });
    const onDown = (e: Event) => {
      if (!ref.current?.contains(e.target as Node)) onClose();
    };
    // A list scrolling under the menu closes it; the page itself moving
    // (a mobile address bar) does not.
    const onScroll = (e: Event) => {
      if (e.target instanceof Node && e.target !== document && !ref.current?.contains(e.target)) onClose();
    };
    const onBlurWindow = () => onClose();
    document.addEventListener("pointerdown", onDown, true);
    document.addEventListener("scroll", onScroll, true);
    window.addEventListener("blur", onBlurWindow);
    return () => {
      document.removeEventListener("pointerdown", onDown, true);
      document.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("blur", onBlurWindow);
    };
  }, []);

  // Hand the focus back to the trigger when the menu goes away.
  useEffect(
    () => () => {
      const active = document.activeElement;
      if (restoreFocus?.isConnected && (!active || active === document.body || ref.current?.contains(active))) {
        restoreFocus.focus({ preventScroll: true });
      }
    },
    [],
  );

  const onKeyDown = (e: KeyboardEvent) => {
    const list = buttons();
    const i = list.indexOf(document.activeElement as HTMLButtonElement);
    const go = (n: number) => {
      e.preventDefault();
      list[(n + list.length) % list.length]?.focus({ preventScroll: true });
    };
    switch (e.key) {
      case "Escape":
        e.preventDefault();
        e.stopPropagation();
        onClose();
        break;
      case "ArrowDown":
        go(i + 1);
        break;
      case "ArrowUp":
        go(i < 0 ? list.length - 1 : i - 1);
        break;
      case "Home":
        go(0);
        break;
      case "End":
        go(list.length - 1);
        break;
      case "Tab":
        e.preventDefault();
        onClose();
        break;
      default:
        // Letters jump to the next row that starts with them.
        if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
          const c = e.key.toLowerCase();
          const at = list.findIndex((b, k) => k > i && b.textContent?.trim().toLowerCase().startsWith(c));
          const from = at >= 0 ? at : list.findIndex((b) => b.textContent?.trim().toLowerCase().startsWith(c));
          if (from >= 0) go(from);
        }
    }
    e.stopPropagation();
  };

  return createPortal(
    <div
      ref={ref}
      class="menu-dropdown app-menu ctx-menu"
      role="menu"
      aria-label={title}
      style={{ top: `${pos.top}px`, left: `${pos.left}px`, visibility: pos.ready ? "visible" : "hidden" }}
      onKeyDown={onKeyDown}
      onContextMenu={(e) => e.preventDefault()}
    >
      {title && (
        <div class="menu-label app-menu-title" role="presentation">
          {title}
        </div>
      )}
      {items.map((it) => (
        <>
          {it.separatorBefore && <div class="menu-sep" role="separator" />}
          <button
            key={it.id}
            role="menuitem"
            class={it.danger ? "menu-item danger" : "menu-item"}
            disabled={it.disabled}
            tabIndex={-1}
            onClick={() => {
              onClose();
              it.run();
            }}
          >
            <span class="menu-item-icon">
              {it.icon}
              {it.label}
            </span>
            {it.shortcut && <span class="menu-kbd">{it.shortcut}</span>}
          </button>
        </>
      ))}
    </div>,
    portalRoot(),
  );
}

/** How long a touch must rest to count as a long press. */
const LONG_PRESS_MS = 520;
const MOVE_SLOP = 10;

/**
 * Props that make an element open a context menu: right-click, long press
 * on touch, and the ContextMenu key or Shift+F10 on a focused element.
 * `open` gets the position and the element to return the focus to.
 */
export function useContextTrigger(open: (x: number, y: number, from: HTMLElement) => void) {
  const timer = useRef(0);
  const start = useRef<{ x: number; y: number } | null>(null);
  // A long press ends with a click on whatever is underneath: swallow it.
  const openedAt = useRef(0);
  const openRef = useRef(open);
  openRef.current = open;

  const cancel = useCallback(() => {
    window.clearTimeout(timer.current);
    start.current = null;
  }, []);
  useEffect(() => cancel, []);

  return {
    onContextMenu: (e: MouseEvent) => {
      e.preventDefault();
      e.stopPropagation();
      cancel();
      openedAt.current = Date.now();
      openRef.current(e.clientX, e.clientY, e.currentTarget as HTMLElement);
    },
    onPointerDown: (e: PointerEvent) => {
      if (e.pointerType === "mouse" || !e.isPrimary) return;
      const from = e.currentTarget as HTMLElement;
      start.current = { x: e.clientX, y: e.clientY };
      window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => {
        const s = start.current;
        if (!s) return;
        openedAt.current = Date.now();
        openRef.current(s.x, s.y, from);
      }, LONG_PRESS_MS);
    },
    onPointerMove: (e: PointerEvent) => {
      const s = start.current;
      if (s && Math.hypot(e.clientX - s.x, e.clientY - s.y) > MOVE_SLOP) cancel();
    },
    onPointerUp: cancel,
    onPointerCancel: cancel,
    onClickCapture: (e: MouseEvent) => {
      if (Date.now() - openedAt.current < 800) {
        e.preventDefault();
        e.stopPropagation();
      }
    },
    onKeyDown: (e: KeyboardEvent) => {
      if (e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey)) {
        e.preventDefault();
        e.stopPropagation();
        const target = e.target as HTMLElement;
        const r = target.getBoundingClientRect();
        openRef.current(r.left + Math.min(r.width / 2, 40), r.bottom - Math.min(r.height / 2, 8), target);
      }
    },
  };
}

/** A small yes/no dialog (class names of the other modals). */
export function ConfirmDialog({
  title,
  children,
  confirmLabel = "Yes",
  onConfirm,
  onCancel,
}: {
  title: string;
  children?: ComponentChildren;
  confirmLabel?: string;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  const yes = useRef<HTMLButtonElement>(null);
  useEffect(() => yes.current?.focus(), []);
  return createPortal(
    <div
      class="modal-backdrop"
      onPointerDown={(e) => e.target === e.currentTarget && onCancel()}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.stopPropagation();
          onCancel();
        }
      }}
    >
      <div class="modal-card" role="alertdialog" aria-modal="true" aria-label={title}>
        <div class="modal-header">
          <h2>{title}</h2>
        </div>
        {children && <p class="modal-msg">{children}</p>}
        <div class="modal-actions">
          <button class="btn" onClick={onCancel}>
            <BtnIcon name="x" />
            Cancel
          </button>
          <button ref={yes} class="btn primary" onClick={onConfirm}>
            <BtnIcon name="check" />
            {confirmLabel}
          </button>
        </div>
      </div>
    </div>,
    portalRoot(),
  );
}
