import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { useEffect, useRef, useState } from "preact/hooks";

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
  }, [deviceId]);

  const send = (data: string) => {
    if (wsRef.current?.readyState === WebSocket.OPEN) wsRef.current.send(data);
    termRef.current?.focus();
  };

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
      <div class="term-host" ref={hostRef} />
    </div>
  );
}
