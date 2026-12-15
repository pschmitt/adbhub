import { useEffect, useRef, useState } from "preact/hooks";

interface Props {
  deviceId: string;
}

// Strip ANSI escape sequences so output stays crisp in a plain monospace pane.
function stripAnsi(text: string): string {
  // eslint-disable-next-line no-control-regex
  return text.replace(/\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07]*\x07/g, "");
}

export function ShellPane({ deviceId }: Props) {
  const [output, setOutput] = useState("");
  const [input, setInput] = useState("");
  const [connected, setConnected] = useState(false);
  const [history, setHistory] = useState<string[]>([]);
  const [histIdx, setHistIdx] = useState(-1);
  const wsRef = useRef<WebSocket | null>(null);
  const outRef = useRef<HTMLPreElement>(null);

  useEffect(() => {
    setOutput("");
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const ws = new WebSocket(
      `${proto}//${window.location.host}/api/ws/shell/${encodeURIComponent(deviceId)}`,
    );
    wsRef.current = ws;

    ws.onopen = () => setConnected(true);
    ws.onclose = () => setConnected(false);
    ws.onmessage = (ev) => {
      if (typeof ev.data === "string") {
        const cleaned = stripAnsi(ev.data).replace(/\r\n/g, "\n").replace(/\r/g, "");
        setOutput((prev) => {
          const next = prev + cleaned;
          return next.length > 200_000 ? next.slice(next.length - 200_000) : next;
        });
      }
    };

    return () => {
      ws.close();
      wsRef.current = null;
    };
  }, [deviceId]);

  useEffect(() => {
    if (outRef.current) {
      outRef.current.scrollTop = outRef.current.scrollHeight;
    }
  }, [output]);

  const sendRaw = (data: string) => {
    if (wsRef.current?.readyState === WebSocket.OPEN) {
      wsRef.current.send(data);
    }
  };

  const submit = (e: Event) => {
    e.preventDefault();
    sendRaw(`${input}\n`);
    if (input.trim()) {
      setHistory((prev) => [input, ...prev.slice(0, 99)]);
    }
    setHistIdx(-1);
    setInput("");
  };

  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === "ArrowUp") {
      e.preventDefault();
      const nextIdx = Math.min(histIdx + 1, history.length - 1);
      if (nextIdx >= 0 && history[nextIdx] !== undefined) {
        setHistIdx(nextIdx);
        setInput(history[nextIdx]);
      }
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      const nextIdx = histIdx - 1;
      if (nextIdx < 0) {
        setHistIdx(-1);
        setInput("");
      } else {
        setHistIdx(nextIdx);
        setInput(history[nextIdx]);
      }
    } else if (e.ctrlKey && e.key.toLowerCase() === "c" && !input) {
      e.preventDefault();
      sendRaw("\x03");
    }
  };

  return (
    <div class="declaroid-wrap">
      <div class="declaroid-bar">
        <span class={connected ? "status-dot online" : "status-dot"} />
        <span class="apps-count" style={{ marginLeft: 0 }}>
          {connected ? "Connected" : "Disconnected"}
        </span>
        <button class="btn" onClick={() => sendRaw("\x03")}>
          Ctrl+C
        </button>
        <button class="btn" onClick={() => setOutput("")}>
          Clear
        </button>
      </div>
      <pre ref={outRef} class="term-box">
        {output || "Connecting to adb shell..."}
      </pre>
      <form class="shell-form" onSubmit={submit}>
        <span class="shell-prompt">$</span>
        <input
          class="shell-input"
          value={input}
          placeholder="Enter shell command..."
          onInput={(e) => setInput((e.target as HTMLInputElement).value)}
          onKeyDown={onKeyDown}
          autoComplete="off"
          spellcheck={false}
        />
        <button class="btn primary" type="submit" disabled={!connected}>
          Run
        </button>
      </form>
    </div>
  );
}
