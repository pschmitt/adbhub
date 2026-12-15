import { useEffect, useRef, useState } from "preact/hooks";

interface Props {
  deviceId: string;
}

// Apply basic terminal control characters (CR, BS, ANSI CSI strip) cleanly to a text buffer.
function applyTerminalChunk(prev: string, raw: string): string {
  // Strip ANSI escape sequences (CSI / OSC)
  // eslint-disable-next-line no-control-regex
  const clean = raw.replace(/\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07]*\x07/g, "");
  let out = prev;
  for (let i = 0; i < clean.length; i++) {
    const ch = clean[i];
    if (ch === "\r") {
      if (clean[i + 1] === "\n") {
        out += "\n";
        i++;
      } else {
        // Carriage return: rewind to start of current line
        const nl = out.lastIndexOf("\n");
        out = nl === -1 ? "" : out.slice(0, nl + 1);
      }
    } else if (ch === "\x08" || ch === "\x7f") {
      // Backspace: erase one char on the current line
      if (out.length > 0 && !out.endsWith("\n")) {
        out = out.slice(0, -1);
      }
    } else if (ch === "\x07") {
      // Bell: ignore
    } else {
      out += ch;
    }
  }
  return out.length > 200_000 ? out.slice(out.length - 200_000) : out;
}

export function ShellPane({ deviceId }: Props) {
  const [output, setOutput] = useState("");
  const [connected, setConnected] = useState(false);
  const wsRef = useRef<WebSocket | null>(null);
  const termRef = useRef<HTMLPreElement>(null);

  useEffect(() => {
    setOutput("");
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const ws = new WebSocket(
      `${proto}//${window.location.host}/api/ws/shell/${encodeURIComponent(deviceId)}`,
    );
    wsRef.current = ws;

    ws.onopen = () => {
      setConnected(true);
      termRef.current?.focus();
    };
    ws.onclose = () => setConnected(false);
    ws.onmessage = (ev) => {
      if (typeof ev.data === "string") {
        setOutput((prev) => applyTerminalChunk(prev, ev.data));
      }
    };

    return () => {
      ws.close();
      wsRef.current = null;
    };
  }, [deviceId]);

  // Follow new output only while scrolled to the bottom, so scrolling up to
  // read earlier output is not undone by the next line.
  const [follow, setFollow] = useState(true);
  useEffect(() => {
    if (follow && termRef.current) {
      termRef.current.scrollTop = termRef.current.scrollHeight;
    }
  }, [output, follow]);
  const onScroll = () => {
    const el = termRef.current;
    if (el) setFollow(el.scrollHeight - el.scrollTop - el.clientHeight < 24);
  };

  const sendRaw = (data: string) => {
    setFollow(true);
    if (wsRef.current?.readyState === WebSocket.OPEN) {
      wsRef.current.send(data);
    }
  };

  const onKeyDown = (e: KeyboardEvent) => {
    // Allow browser paste (Ctrl+V / Cmd+V) and copy (Ctrl+Shift+C / Cmd+C when text selected)
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "v") return;
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "c" && window.getSelection()?.toString()) {
      return;
    }

    e.preventDefault();

    if (e.ctrlKey && e.key.length === 1) {
      const code = e.key.toUpperCase().charCodeAt(0) - 64;
      if (code >= 1 && code <= 26) {
        if (code === 12) setOutput(""); // Ctrl+L also clears view
        sendRaw(String.fromCharCode(code));
        return;
      }
    }

    const map: Record<string, string> = {
      Enter: "\r",
      Backspace: "\x7f",
      Tab: "\t",
      Escape: "\x1b",
      ArrowUp: "\x1b[A",
      ArrowDown: "\x1b[B",
      ArrowRight: "\x1b[C",
      ArrowLeft: "\x1b[D",
      Home: "\x1b[H",
      End: "\x1b[F",
      Delete: "\x1b[3~",
    };

    if (e.key in map) {
      sendRaw(map[e.key]);
      return;
    }

    if (!e.ctrlKey && !e.metaKey && !e.altKey && e.key.length === 1) {
      sendRaw(e.key);
    }
  };

  const onPaste = (e: ClipboardEvent) => {
    const text = e.clipboardData?.getData("text");
    if (text) {
      e.preventDefault();
      sendRaw(text);
    }
  };

  return (
    <div class="declaroid-wrap">
      <div class="declaroid-bar">
        <span class={connected ? "status-dot online" : "status-dot"} />
        <span class="apps-count" style={{ marginLeft: 0 }}>
          {connected ? "Connected — click and type directly" : "Disconnected"}
        </span>
        <button
          class="btn"
          onClick={() => {
            sendRaw("\x03");
            termRef.current?.focus();
          }}
        >
          Ctrl+C
        </button>
        <button
          class="btn"
          onClick={() => {
            setOutput("");
            termRef.current?.focus();
          }}
        >
          Clear
        </button>
      </div>
      <div class="term-wrap">
        <pre
          ref={termRef}
          class="term-box term-interactive"
          tabIndex={0}
          onClick={() => termRef.current?.focus()}
          onKeyDown={onKeyDown}
          onPaste={onPaste}
          onScroll={onScroll}
        >
          {output}
          <span class="term-cursor" />
        </pre>
        {!follow && (
          <button class="btn term-jump" title="Jump to the latest output" onClick={() => setFollow(true)}>
            ↓ Latest
          </button>
        )}
      </div>
    </div>
  );
}
