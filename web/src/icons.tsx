import type { JSX } from "preact";

/**
 * Shared 16px stroke icons for buttons and menus. Same action, same icon
 * everywhere: Cancel/Close = x, Save/Done = check, Refresh = rotate, and so on.
 */
export const ICON_PATHS = {
  x: "M6 6l12 12 M18 6L6 18",
  check: "M20 6 9 17l-5-5",
  rotate: "M3 12a9 9 0 1 0 3-6.7L3 8 M3 3v5h5",
  rotateCw: "M21 12a9 9 0 1 1-3-6.7L21 8 M21 3v5h-5",
  trash: "M3 6h18 M8 6V4h8v2 M6 6l1 14h10l1-14 M10 11v5 M14 11v5",
  eraser: "M4 20l7-7 M13 5l6 6-5 5-6-6z M9 15l-4 4",
  upload: "M12 16V4 M7 9l5-5 5 5 M5 20h14",
  image: "M3 5h18v14H3z M3 16l5-5 4 4 3-3 6 6 M8.5 8.5h.01",
  download: "M12 4v11 M7 11l5 5 5-5 M5 20h14",
  copy: "M8 8h12v12H8z M4 16V4h12",
  info: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z M12 11v5 M12 8h.01",
  chevronUp: "M6 15l6-6 6 6",
  chevronDown: "M6 9l6 6 6-6",
  pause: "M9 5v14 M15 5v14",
  play: "M7 4l13 8-13 8z",
  pencil: "M4 20l1-4L16 5l3 3L8 19z M14 7l3 3",
  plus: "M12 5v14 M5 12h14",
  eye: "M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12z M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6z",
  send: "M22 2 11 13 M22 2l-7 20-4-9-9-4z",
  undo: "M9 14 4 9l5-5 M4 9h10a6 6 0 0 1 0 12h-3",
  reply: "M9 14 4 9l5-5 M4 9h9a7 7 0 0 1 7 7v3",
  filter: "M3 5h18l-7 8v6l-4-2v-4z",
  speaker: "M11 5 6 9H3v6h3l5 4z M16 9a4 4 0 0 1 0 6 M19 6a8 8 0 0 1 0 12",
  speakerOff: "M11 5 6 9H3v6h3l5 4z M22 9l-6 6 M16 9l6 6",
  hash: "M5 9h15 M4 15h15 M10 4 8 20 M16 4l-2 16",
  plug: "M9 2v6 M15 2v6 M6 8h12v4a6 6 0 0 1-12 0z M12 18v4",
  link: "M10 13a5 5 0 0 0 7 0l3-3a5 5 0 0 0-7-7l-1 1 M14 11a5 5 0 0 0-7 0l-3 3a5 5 0 0 0 7 7l1-1",
  qr: "M4 4h6v6H4z M14 4h6v6h-6z M4 14h6v6H4z M14 14h2v2 M20 14v6h-6 M18 18h.01",
  save: "M5 3h11l4 4v14H5z M8 3v5h7V3 M8 21v-7h8v7",
  power: "M12 3v9 M6.3 6.3a8 8 0 1 0 11.4 0",
  external: "M14 4h6v6 M20 4l-10 10 M18 14v6H4V6h6",
  arrowLeft: "M19 12H5 M11 6l-6 6 6 6",
  arrowRight: "M5 12h14 M13 6l6 6-6 6",
  list: "M8 6h13 M8 12h13 M8 18h13 M3 6h.01 M3 12h.01 M3 18h.01",
  terminal: "M4 5h16v14H4z M7 9l3 3-3 3 M12 15h4",
} as const;

export type IconName = keyof typeof ICON_PATHS;

export function Icon({ name, size = 16 }: { name: IconName; size?: number }): JSX.Element {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" class="btn-icon">
      <path d={ICON_PATHS[name]} />
    </svg>
  );
}

/** A button's leading icon; a spinner takes its place while the action runs. */
export function BtnIcon({ name, busy = false }: { name: IconName; busy?: boolean }): JSX.Element {
  return busy ? <span class="btn-spinner" aria-hidden="true" /> : <Icon name={name} />;
}
