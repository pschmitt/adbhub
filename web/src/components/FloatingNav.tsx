import { ComponentChildren } from "preact";
import { isStandalone } from "../install";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";

/** Navigation keys as a floating button, the bottom bar, or both. */
export type NavStyle = "bar" | "float" | "both";

const NAV_STYLE_KEY = "adbhub.navStyle";
const POS_KEY = "adbhub.floatPos";
const SIZE = 48;
/** The tab it rests as at a screen edge. */
const TAB_W = 18;
const TAB_H = 64;
const MARGIN = 8;
const DRAG_THRESHOLD = 8;
/** Phone-sized layouts (the 860px breakpoint of styles.css). */
const NARROW = "(max-width: 860px)";

/** The stored choice; null until the user picked one. */
export function storedNavStyle(): NavStyle | null {
  const v = localStorage.getItem(NAV_STYLE_KEY);
  return v === "bar" || v === "float" || v === "both" ? v : null;
}

/** The default: the floating button on phones and installed apps, the bar on a desktop. */
export function defaultNavStyle(): NavStyle {
  return window.matchMedia(NARROW).matches || isStandalone() ? "float" : "bar";
}

export function loadNavStyle(): NavStyle {
  return storedNavStyle() ?? defaultNavStyle();
}

const navListeners = new Set<() => void>();

export function saveNavStyle(style: NavStyle) {
  localStorage.setItem(NAV_STYLE_KEY, style);
  for (const l of navListeners) l();
}

/** The nav style, live: the viewer and the settings dialog share it. */
export function useNavStyle(): NavStyle {
  const [style, setStyle] = useState<NavStyle>(loadNavStyle);
  useEffect(() => {
    const l = () => setStyle(loadNavStyle());
    navListeners.add(l);
    const m = window.matchMedia(NARROW);
    m.addEventListener("change", l);
    return () => {
      navListeners.delete(l);
      m.removeEventListener("change", l);
    };
  }, []);
  return style;
}

interface Pos {
  /** Fractions of the viewport, so the button survives rotation and resizes. */
  x: number;
  y: number;
}

function loadPos(key: string): Pos {
  try {
    const p = JSON.parse(localStorage.getItem(key) ?? "");
    if (typeof p?.x === "number" && typeof p?.y === "number") return p;
  } catch {
    // fall through to the default
  }
  return { x: 1, y: 0.7 };
}

function clamp(v: number, lo: number, hi: number) {
  return Math.min(hi, Math.max(lo, v));
}

/**
 * Navigation over the stream (like scrcpy's Android client): a slim tab at
 * the screen edge. A tap slides the keys out of that edge; dragging moves it
 * up and down or across, and it snaps back to the nearer side.
 */
export function FloatingNav({
  children,
  title = "Navigation (drag to move)",
  posKey = POS_KEY,
}: {
  children: ComponentChildren;
  title?: string;
  /** localStorage key of the remembered position: one per context. */
  posKey?: string;
}) {
  const [pos, setPos] = useState<Pos>(() => loadPos(posKey));
  const [open, setOpen] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [, setViewport] = useState(0);
  const drag = useRef<{ id: number; sx: number; sy: number; moved: boolean } | null>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const [shift, setShift] = useState(0);

  useEffect(() => {
    const onResize = () => setViewport((n) => n + 1);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && setOpen(false);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open]);

  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const onRight = pos.x >= 0.5;
  // Centre of the handle, vertically.
  // The phone tab bar sits below the page: stay above it.
  const tabBar = document.querySelector<HTMLElement>(".mobile-tabbar")?.offsetHeight ?? 0;
  const cy = clamp(pos.y * vh, TAB_H / 2 + MARGIN, vh - tabBar - TAB_H / 2 - MARGIN);
  const docked = !dragging && (pos.x === 0 || pos.x === 1);

  // Keep the opened panel inside the viewport near the top or bottom.
  useLayoutEffect(() => {
    if (!open) {
      setShift(0);
      return;
    }
    const h = panelRef.current?.offsetHeight ?? 0;
    const top = cy - h / 2;
    const bottom = cy + h / 2;
    const limit = vh - tabBar - MARGIN;
    setShift(top < MARGIN ? MARGIN - top : bottom > limit ? limit - bottom : 0);
  }, [open, cy, vh, tabBar]);

  const onPointerDown = (e: PointerEvent) => {
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    drag.current = { id: e.pointerId, sx: e.clientX, sy: e.clientY, moved: false };
  };

  const onPointerMove = (e: PointerEvent) => {
    const d = drag.current;
    if (!d || d.id !== e.pointerId) return;
    if (!d.moved && Math.hypot(e.clientX - d.sx, e.clientY - d.sy) < DRAG_THRESHOLD) return;
    d.moved = true;
    setDragging(true);
    setOpen(false);
    setPos({ x: clamp(e.clientX / vw, 0.001, 0.999), y: clamp(e.clientY / vh, 0, 1) });
  };

  const onPointerUp = (e: PointerEvent) => {
    const d = drag.current;
    if (!d || d.id !== e.pointerId) return;
    drag.current = null;
    setDragging(false);
    if (!d.moved) {
      setOpen((o) => !o);
      return;
    }
    setPos((p) => {
      const snapped = { x: p.x < 0.5 ? 0 : 1, y: p.y };
      localStorage.setItem(posKey, JSON.stringify(snapped));
      return snapped;
    });
  };

  // While dragged it is a ball under the finger; at rest a tab on the edge.
  const handleStyle = docked
    ? {
        top: `${cy - TAB_H / 2}px`,
        ...(onRight
          ? { right: "env(safe-area-inset-right, 0px)" }
          : { left: "env(safe-area-inset-left, 0px)" }),
      }
    : {
        top: `${cy - SIZE / 2}px`,
        left: `${clamp(pos.x * vw - SIZE / 2, MARGIN, vw - SIZE - MARGIN)}px`,
      };

  return (
    <>
      {open && <div class="float-nav-backdrop" onPointerDown={() => setOpen(false)} />}
      {open && (
        <div
          ref={panelRef}
          class={`float-nav-panel ${onRight ? "from-right" : "from-left"}`}
          style={{ top: `${cy + shift}px` }}
          onClick={() => setOpen(false)}
        >
          {children}
        </div>
      )}
      <button
        class={`float-nav-handle${docked ? " docked" : " ball"}${onRight ? " right" : " left"}${open ? " open" : ""}${dragging ? " dragging" : ""}`}
        style={handleStyle}
        title={title}
        aria-expanded={open}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerUp}
      >
        <span class="float-nav-grip" />
      </button>
    </>
  );
}

export function FloatIcon() {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
      <rect x="3" y="3" width="18" height="18" rx="3" />
      <circle cx="16" cy="15" r="2.5" />
    </svg>
  );
}

export function BarIcon() {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
      <rect x="3" y="3" width="18" height="18" rx="3" />
      <path d="M3 16h18" />
    </svg>
  );
}
