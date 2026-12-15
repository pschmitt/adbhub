import { useEffect, useRef, useState } from "preact/hooks";
import { ScrcpyDecoder, VideoMeta } from "../scrcpy";

interface Props {
  deviceId: string;
  startApp?: string;
  standalone?: boolean;
  onExitRemoteApp?: () => void;
}

interface BeforeInstallPromptEvent extends Event {
  prompt(): Promise<void>;
}

export function ScrcpyViewer({
  deviceId,
  startApp,
  standalone = false,
  onExitRemoteApp,
}: Props) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const metaRef = useRef<VideoMeta | null>(null);
  const [status, setStatus] = useState("Connecting...");
  const [installEvent, setInstallEvent] = useState<BeforeInstallPromptEvent | null>(null);

  useEffect(() => {
    const onPrompt = (e: Event) => {
      e.preventDefault();
      setInstallEvent(e as BeforeInstallPromptEvent);
    };
    window.addEventListener("beforeinstallprompt", onPrompt);
    return () => window.removeEventListener("beforeinstallprompt", onPrompt);
  }, []);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;

    const decoder = new ScrcpyDecoder(canvas);
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const params = new URLSearchParams();
    params.set("max_size", standalone ? "1920" : "1920");
    params.set("bitrate", "8000000");
    params.set("fps", "60");
    if (startApp) {
      const dpr = Math.min(window.devicePixelRatio || 2, 3);
      const w = Math.max(480, Math.round(window.innerWidth * dpr) & ~7);
      const h = Math.max(640, Math.round((window.innerHeight - 44) * dpr) & ~7);
      params.set("start_app", startApp);
      params.set("width", String(w));
      params.set("height", String(h));
      params.set("dpi", String(Math.round(160 * dpr)));
    }

    const url = `${proto}//${window.location.host}/api/ws/scrcpy/${encodeURIComponent(deviceId)}?${params.toString()}`;
    const ws = new WebSocket(url);
    ws.binaryType = "arraybuffer";
    wsRef.current = ws;

    ws.onopen = () => setStatus("Starting scrcpy session...");
    ws.onclose = () => setStatus("Disconnected");
    ws.onerror = () => setStatus("Connection error");
    ws.onmessage = (ev) => {
      if (typeof ev.data === "string") {
        const msg = JSON.parse(ev.data);
        if (msg.type === "meta") {
          metaRef.current = msg.meta as VideoMeta;
          try {
            decoder.configure(msg.meta);
            setStatus("");
          } catch (err) {
            setStatus(String(err));
          }
        } else if (msg.type === "error") {
          setStatus(`Error: ${msg.message}`);
        }
      } else if (ev.data instanceof ArrayBuffer) {
        decoder.feedPacket(ev.data);
      }
    };

    return () => {
      ws.close();
      decoder.close();
      wsRef.current = null;
    };
  }, [deviceId, startApp, standalone]);

  const sendControl = (payload: object) => {
    const ws = wsRef.current;
    if (ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify(payload));
    }
  };

  const toDeviceCoords = (e: PointerEvent) => {
    const canvas = canvasRef.current;
    if (!canvas || !canvas.width || !canvas.height) return null;
    const rect = canvas.getBoundingClientRect();
    // Account for `object-fit: contain` letterboxing inside the canvas box
    const canvasAspect = canvas.width / canvas.height;
    const rectAspect = rect.width / rect.height;
    let drawW = rect.width;
    let drawH = rect.height;
    let offsetX = 0;
    let offsetY = 0;
    if (rectAspect > canvasAspect) {
      drawW = rect.height * canvasAspect;
      offsetX = (rect.width - drawW) / 2;
    } else {
      drawH = rect.width / canvasAspect;
      offsetY = (rect.height - drawH) / 2;
    }
    const x = Math.round(((e.clientX - rect.left - offsetX) / drawW) * canvas.width);
    const y = Math.round(((e.clientY - rect.top - offsetY) / drawH) * canvas.height);
    return {
      x: Math.max(0, Math.min(canvas.width, x)),
      y: Math.max(0, Math.min(canvas.height, y)),
      width: canvas.width,
      height: canvas.height,
    };
  };

  const onPointer = (action: number) => (e: PointerEvent) => {
    if (action === 2 && e.buttons === 0) return;
    if (action === 0) {
      (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    }
    const coords = toDeviceCoords(e);
    if (!coords) return;
    sendControl({
      type: "touch",
      action,
      pointer_id: e.pointerId,
      ...coords,
      pressure: action === 1 ? 0 : 1,
    });
  };

  const sendKey = (keycode: number) => {
    sendControl({ type: "key", action: 0, keycode });
    sendControl({ type: "key", action: 1, keycode });
  };

  return (
    <div class={standalone ? "viewer-wrap standalone" : "viewer-wrap"}>
      {status && <div class="status-banner">{status}</div>}
      <canvas
        ref={canvasRef}
        class="viewer-canvas"
        onPointerDown={onPointer(0)}
        onPointerMove={onPointer(2)}
        onPointerUp={onPointer(1)}
        onPointerCancel={onPointer(1)}
        onWheel={(e: WheelEvent) => {
          e.preventDefault();
          const canvas = canvasRef.current;
          if (!canvas) return;
          const rect = canvas.getBoundingClientRect();
          sendControl({
            type: "scroll",
            x: Math.round(((e.clientX - rect.left) / rect.width) * canvas.width),
            y: Math.round(((e.clientY - rect.top) / rect.height) * canvas.height),
            width: canvas.width,
            height: canvas.height,
            hscroll: Math.max(-1, Math.min(1, -e.deltaX / 120)),
            vscroll: Math.max(-1, Math.min(1, -e.deltaY / 120)),
          });
        }}
      />
      <div class="viewer-controls">
        <button class="btn" onClick={() => sendKey(4)}>Back</button>
        <button class="btn" onClick={() => sendKey(3)}>Home</button>
        <button class="btn" onClick={() => sendKey(187)}>Recents</button>
        <button class="btn" onClick={() => sendControl({ type: "rotate" })}>Rotate</button>
        {installEvent && (
          <button
            class="btn primary"
            onClick={async () => {
              await installEvent.prompt();
              setInstallEvent(null);
            }}
          >
            Install App
          </button>
        )}
        {onExitRemoteApp && (
          <button class="btn" onClick={onExitRemoteApp}>Close App</button>
        )}
      </div>
    </div>
  );
}
