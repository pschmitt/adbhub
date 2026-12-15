import { ComponentChildren } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";

export type NavStyle = "bar" | "float";

const NAV_STYLE_KEY = "adbhub.navStyle";
const POS_KEY = "adbhub.floatPos";
const SIZE = 48;
const DRAG_THRESHOLD = 8;

export function loadNavStyle(): NavStyle {
  return localStorage.getItem(NAV_STYLE_KEY) === "bar" ? "bar" : "float";
}

export function saveNavStyle(style: NavStyle) {
  localStorage.setItem(NAV_STYLE_KEY, style);
}

interface Pos {
  /** Fractions of the viewport, so the button survives rotation and resizes. */
  x: number;
  y: number;
}

function loadPos(): Pos {
  try {
    const p = JSON.parse(localStorage.getItem(POS_KEY) ?? "");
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
 * A draggable floating button over the stream (like scrcpy's Android
 * client). A tap opens the navigation keys around it; dragging moves it and
 * it snaps to the nearest side.
 */
export function FloatingNav({ children }: { children: ComponentChildren }) {
  const [pos, setPos] = useState<Pos>(loadPos);
  const [open, setOpen] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [, setViewport] = useState(0);
  const drag = useRef<{ id: number; sx: number; sy: number; moved: boolean } | null>(null);

  useEffect(() => {
    const onResize = () => setViewport((n) => n + 1);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const left = clamp(pos.x * (vw - SIZE), 0, vw - SIZE);
  const top = clamp(pos.y * (vh - SIZE), 0, vh - SIZE);
  const onRight = left + SIZE / 2 > vw / 2;
  const onBottom = top + SIZE / 2 > vh / 2;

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
    setPos({
      x: clamp((e.clientX - SIZE / 2) / (vw - SIZE), 0, 1),
      y: clamp((e.clientY - SIZE / 2) / (vh - SIZE), 0, 1),
    });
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
    // Snap to the nearer side, keep the height.
    setPos((p) => {
      const snapped = { x: p.x < 0.5 ? 0 : 1, y: p.y };
      localStorage.setItem(POS_KEY, JSON.stringify(snapped));
      return snapped;
    });
  };

  return (
    <>
      {open && <div class="float-nav-backdrop" onPointerDown={() => setOpen(false)} />}
      <div
        class={`float-nav${open ? " open" : ""}${dragging ? " dragging" : ""}`}
        style={{ left: `${left}px`, top: `${top}px` }}
      >
        {open && (
          <div
            class={`float-nav-menu ${onRight ? "to-left" : "to-right"} ${onBottom ? "up" : "down"}`}
            onClick={() => setOpen(false)}
          >
            {children}
          </div>
        )}
        <button
          class="float-nav-handle"
          title="Navigation (drag to move)"
          aria-expanded={open}
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={onPointerUp}
          onPointerCancel={onPointerUp}
        >
          <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
            {open ? (
              <>
                <path d="M18 6 6 18" />
                <path d="m6 6 12 12" />
              </>
            ) : (
              <>
                <circle cx="12" cy="12" r="3" />
                <circle cx="12" cy="12" r="8" opacity="0.5" />
              </>
            )}
          </svg>
        </button>
      </div>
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
