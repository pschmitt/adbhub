import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { createPortal } from "preact/compat";
import { useEffect, useRef, useState } from "preact/hooks";
import { toast } from "../toast";
import { portalRoot } from "../portal";

/** Icon paths (24px grid, stroked) for the context menu. */
const ICONS = {
  copy: "M8 8h12v12H8z M4 16V4h12",
  paste: "M9 4h6v3H9z M8 5H5v16h14V5h-3 M9 13h6 M9 17h4",
  selectAll: "M4 4h4 M4 4v4 M20 4h-4 M20 4v4 M4 20h4 M4 20v-4 M20 20h-4 M20 20v-4 M9 9h6v6H9z",
  interrupt: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z M9 9l6 6 M15 9l-6 6",
  eof: "M5 12h11 M12 7l5 5-5 5 M20 5v14",
  suspend: "M9 5v14 M15 5v14",
  clearScreen: "M4 5h16v14H4z M8 10l3 2-3 2 M13 15h3",
  clearScrollback: "M3 6h18 M8 6V4h8v2 M6 6l1 14h10l1-14",
  reset: "M3 12a9 9 0 1 0 3-6.7L3 8 M3 3v5h5",
  reconnect: "M7 7h-.01 M17 17h.01 M9 15l6-6 M10 6l1.5-1.5a5 5 0 0 1 7 7L17 13 M14 18l-1.5 1.5a5 5 0 0 1-7-7L7 11",
} as const;

function MenuGlyph({ name }: { name: keyof typeof ICONS }) {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
      <path d={ICONS[name]} />
    </svg>
  );
}

interface Props {
  deviceId: string;
}

/**
 * An interactive `adb shell` in a real terminal emulator (xterm.js): cursor
 * keys, line editing, full-screen programs and scrollback all behave as in a
 * local terminal.
 */
export function ShellPane({ deviceId }: Props) {
  const [connected, setConnected] = useState(false);
  const hostRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<Terminal | null>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!menu) return;
    const onDown = (e: Event) => {
      if (!menuRef.current?.contains(e.target as Node)) setMenu(null);
    };
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && setMenu(null);
    document.addEventListener("pointerdown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [menu]);

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;

    const term = new Terminal({
      cursorBlink: true,
      convertEol: false,
      fontFamily: "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace",
      fontSize: 13,
      lineHeight: 1.2,
      scrollback: 10000,
      theme: {
        background: "#0a0c10",
        foreground: "#e2e8f0",
        cursor: "#34d399",
        selectionBackground: "rgba(96, 165, 250, 0.35)",
      },
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(host);
    fit.fit();
    termRef.current = term;

    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const ws = new WebSocket(
      `${proto}//${window.location.host}/api/ws/shell/${encodeURIComponent(deviceId)}`,
    );
    ws.binaryType = "arraybuffer";
    wsRef.current = ws;
    ws.onopen = () => {
      setConnected(true);
      term.focus();
    };
    ws.onclose = () => {
      setConnected(false);
      term.write("\r\n\x1b[2m[disconnected]\x1b[0m\r\n");
    };
    ws.onmessage = (ev) => {
      term.write(typeof ev.data === "string" ? ev.data : new Uint8Array(ev.data as ArrayBuffer));
    };
    const input = term.onData((data) => {
      if (ws.readyState === WebSocket.OPEN) ws.send(data);
    });

    const observer = new ResizeObserver(() => fit.fit());
    observer.observe(host);

    return () => {
      observer.disconnect();
      input.dispose();
      ws.close();
      term.dispose();
      wsRef.current = null;
      termRef.current = null;
    };
  }, [deviceId, attempt]);

  const send = (data: string) => {
    if (wsRef.current?.readyState === WebSocket.OPEN) wsRef.current.send(data);
    termRef.current?.focus();
  };

  const onContextMenu = (e: MouseEvent) => {
    e.preventDefault();
    const width = 220;
    setMenu({
      x: Math.max(8, Math.min(e.clientX, window.innerWidth - width - 8)),
      y: Math.max(8, Math.min(e.clientY, window.innerHeight - 380)),
    });
  };

  const item = (
    icon: keyof typeof ICONS,
    label: string,
    hint: string,
    run: () => void,
    disabled = false,
  ) => (
    <button
      class="menu-item"
      disabled={disabled}
      onClick={() => {
        setMenu(null);
        run();
        termRef.current?.focus();
      }}
    >
      <span class="menu-item-icon">
        <MenuGlyph name={icon} />
        {label}
      </span>
      <span class="menu-kbd">{hint}</span>
    </button>
  );

  const selection = menu ? (termRef.current?.getSelection() ?? "") : "";

  return (
    <div class="declaroid-wrap">
      <div class="declaroid-bar">
        <span class={connected ? "status-dot online" : "status-dot"} />
        <span class="apps-count" style={{ marginLeft: 0 }}>
          {connected ? "Connected" : "Disconnected"}
        </span>
        <button class="btn" onClick={() => send("\x03")}>
          Ctrl+C
        </button>
        <button
          class="btn"
          onClick={() => {
            termRef.current?.clear();
            termRef.current?.focus();
          }}
        >
          Clear
        </button>
      </div>
      <div class="term-host" ref={hostRef} onContextMenu={onContextMenu} />
      {menu &&
        createPortal(
          <div
            ref={menuRef}
            class="menu-dropdown term-menu"
            style={{ top: `${menu.y}px`, left: `${menu.x}px` }}
          >
            {item(
              "copy",
              "Copy",
              "",
              () =>
                void navigator.clipboard
                  ?.writeText(selection)
                  .then(() => toast("Copied to the clipboard", "ok"))
                  .catch(() => toast("Could not copy: the browser refused clipboard access", "err")),
              !selection,
            )}
            {item("paste", "Paste", "", () =>
              void navigator.clipboard?.readText().then((t) => t && send(t)),
            )}
            {item("selectAll", "Select all", "", () => termRef.current?.selectAll())}
            <div class="menu-sep" />
            {item("interrupt", "Interrupt", "Ctrl+C", () => send("\x03"))}
            {item("eof", "End of input", "Ctrl+D", () => send("\x04"))}
            {item("suspend", "Suspend", "Ctrl+Z", () => send("\x1a"))}
            {item("clearScreen", "Clear screen", "Ctrl+L", () => send("\x0c"))}
            <div class="menu-sep" />
            {item("clearScrollback", "Clear scrollback", "", () => termRef.current?.clear())}
            {item("reset", "Reset terminal", "", () => termRef.current?.reset())}
            {item("reconnect", "Reconnect", "", () => setAttempt((n) => n + 1))}
          </div>,
          portalRoot(),
        )}
    </div>
  );
}
