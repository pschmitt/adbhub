import { useEffect, useRef, useState } from "preact/hooks";
import { renderQrSvg } from "../qr";

interface Props {
  /** Start on this tab (pairing a scan result opens "code"). */
  initialMode?: Mode;
  initialTarget?: string;
  /** Pair or connect through this cluster node's adb server. */
  server?: string | null;
}

export type Mode = "connect" | "code" | "qr";

interface QrSession {
  id: string;
  qr_payload: string;
  status: string;
  message: string;
  target: string | null;
}

/** Manual connect / pair (code or QR), shown inside the add-device dialog. */
export function ConnectForm({ initialMode, initialTarget, server }: Props) {
  const [mode, setMode] = useState<Mode>(initialMode ?? "connect");
  const [target, setTarget] = useState(initialTarget ?? "");
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ ok: boolean; text: string } | null>(null);
  const [qr, setQr] = useState<QrSession | null>(null);
  const codeRef = useRef<HTMLInputElement>(null);

  // A scan result's Pair lands on the code field.
  useEffect(() => {
    if (initialTarget) codeRef.current?.focus();
  }, []);

  const startQr = async () => {
    setBusy(true);
    setResult(null);
    try {
      const res = await fetch("/api/adb/pair/qr", { method: "POST" });
      if (res.ok) {
        setQr(await res.json());
      } else {
        setResult({ ok: false, text: "Failed to start QR pairing session" });
      }
    } finally {
      setBusy(false);
    }
  };

  useEffect(() => {
    if (mode === "qr" && !qr) {
      void startQr();
    }
  }, [mode]);

  useEffect(() => {
    if (mode !== "qr" || !qr || qr.status !== "waiting") return;
    const timer = window.setInterval(async () => {
      const res = await fetch(`/api/adb/pair/qr/${encodeURIComponent(qr.id)}`);
      if (res.ok) {
        const next = (await res.json()) as QrSession;
        setQr(next);
        if (next.status !== "waiting") {
          window.clearInterval(timer);
        }
      }
    }, 1500);
    return () => window.clearInterval(timer);
  }, [mode, qr?.id, qr?.status]);

  const submitConnect = async (e: Event) => {
    e.preventDefault();
    setBusy(true);
    setResult(null);
    try {
      const res = await fetch("/api/adb/connect", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ target, server: server ?? undefined }),
      });
      const data = await res.json();
      setResult({
        ok: Boolean(data.ok),
        text: data.message || data.error || "Done",
      });
    } catch (err) {
      setResult({ ok: false, text: String(err) });
    } finally {
      setBusy(false);
    }
  };

  const submitPairCode = async (e: Event) => {
    e.preventDefault();
    setBusy(true);
    setResult(null);
    try {
      const res = await fetch("/api/adb/pair", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ target, code, server: server ?? undefined }),
      });
      const data = await res.json();
      setResult({
        ok: Boolean(data.ok),
        text: data.message || data.error || "Done",
      });
    } catch (err) {
      setResult({ ok: false, text: String(err) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <div class="connect-form">
      <div class="segmented modal-tabs" role="tablist" aria-label="Connection method">
        <button
          role="tab"
          aria-selected={mode === "connect"}
          class={mode === "connect" ? "seg-btn active" : "seg-btn"}
          onClick={() => {
            setMode("connect");
            setResult(null);
          }}
        >
          Connect
        </button>
        <button
          role="tab"
          aria-selected={mode === "code"}
          class={mode === "code" ? "seg-btn active" : "seg-btn"}
          onClick={() => {
            setMode("code");
            setResult(null);
          }}
        >
          Pair code
        </button>
        <button
          role="tab"
          aria-selected={mode === "qr"}
          class={mode === "qr" ? "seg-btn active" : "seg-btn"}
          onClick={() => {
            setMode("qr");
            setResult(null);
          }}
        >
          QR code
        </button>
      </div>

      {mode === "connect" && (
        <form class="modal-form" onSubmit={submitConnect}>
          <label class="field">
            <span>Host and port</span>
            <input
              class="search-input"
              placeholder="192.168.1.50:5555"
              value={target}
              onInput={(e) => setTarget((e.target as HTMLInputElement).value)}
              required
            />
          </label>
          <button class="btn primary" type="submit" disabled={busy}>
            {busy ? "Connecting..." : "Connect"}
          </button>
        </form>
      )}

      {mode === "code" && (
        <form class="modal-form" onSubmit={submitPairCode}>
          <label class="field">
            <span>Pairing host and port</span>
            <input
              class="search-input"
              placeholder="192.168.1.50:37123"
              value={target}
              onInput={(e) => setTarget((e.target as HTMLInputElement).value)}
              required
            />
          </label>
          <label class="field">
            <span>6-digit pairing code</span>
            <input
              class="search-input"
              placeholder="123456"
              ref={codeRef}
              inputMode="numeric"
              autoComplete="one-time-code"
              value={code}
              onInput={(e) => setCode((e.target as HTMLInputElement).value)}
              required
            />
          </label>
          <button class="btn primary" type="submit" disabled={busy}>
            {busy ? "Pairing..." : "Pair device"}
          </button>
        </form>
      )}

      {mode === "qr" && (
        <div class="qr-panel">
          {qr ? (
            <>
              <div
                class="qr-box"
                dangerouslySetInnerHTML={{ __html: renderQrSvg(qr.qr_payload) }}
              />
              <div class={qr.status === "error" ? "modal-msg err" : "modal-msg"}>
                <strong>{qr.status}</strong>: {qr.message}
              </div>
              {qr.status !== "waiting" && (
                <button class="btn" onClick={() => void startQr()}>
                  New QR code
                </button>
              )}
            </>
          ) : (
            <div class="modal-msg">Generating QR pairing session...</div>
          )}
        </div>
      )}

      {result && (
        <div class={result.ok ? "modal-msg ok" : "modal-msg err"}>{result.text}</div>
      )}
    </div>
  );
}
