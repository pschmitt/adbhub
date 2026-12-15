import { useEffect, useRef, useState } from "preact/hooks";
import { ScrcpyDecoder, VideoMeta } from "../scrcpy";

export type DisplayPreset = "window" | "phone" | "tablet" | "device";

interface Props {
  deviceId: string;
  startApp?: string;
  displayPreset?: DisplayPreset;
  standalone?: boolean;
  onExitRemoteApp?: () => void;
}

interface BeforeInstallPromptEvent extends Event {
  prompt(): Promise<void>;
}

export function ScrcpyViewer({
  deviceId,
  startApp,
  displayPreset = "window",
  standalone = false,
  onExitRemoteApp,
}: Props) {
  const wrapRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const [meta, setMeta] = useState<VideoMeta | null>(null);
  const [status, setStatus] = useState("Connecting...");
  const [locked, setLocked] = useState(false);
  const [canUnlock, setCanUnlock] = useState(false);
  const [unlocking, setUnlocking] = useState(false);
  const [autoUnlock, setAutoUnlock] = useState(
    () => localStorage.getItem("adbhub.autoUnlock") !== "false",
  );
  // Safety guard: attempt auto-unlock at most once per lock event so we never loop PIN attempts.
  const autoAttemptedRef = useRef(false);
  const [stayAwake, setStayAwake] = useState(
    () => localStorage.getItem("adbhub.stayAwake") !== "false",
  );
  const [autoResizeFs, setAutoResizeFs] = useState(
    () => localStorage.getItem("adbhub.autoResizeFs") === "true",
  );
  const [installEvent, setInstallEvent] = useState<BeforeInstallPromptEvent | null>(null);

  const toggleAutoResizeFs = () => {
    setAutoResizeFs((prev) => {
      const next = !prev;
      localStorage.setItem("adbhub.autoResizeFs", next ? "true" : "false");
      return next;
    });
  };

  const resizeVirtualDisplay = (w: number, h: number) => {
    const cw = Math.max(320, Math.min(3840, Math.round(w) & ~7));
    const ch = Math.max(320, Math.min(3840, Math.round(h) & ~7));
    sendControl({ type: "resize_display", width: cw, height: ch });
  };

  const resizeToViewport = () => {
    const dpr = Math.min(window.devicePixelRatio || 1.5, 2);
    const availH = Math.max(400, window.innerHeight - 64);
    resizeVirtualDisplay(window.innerWidth * dpr, availH * dpr);
  };

  useEffect(() => {
    if (!startApp || displayPreset === "device") return;
    const onFsChange = () => {
      if (autoResizeFs || displayPreset === "window") {
        window.setTimeout(() => resizeToViewport(), 120);
      }
    };
    document.addEventListener("fullscreenchange", onFsChange);
    return () => document.removeEventListener("fullscreenchange", onFsChange);
  }, [startApp, displayPreset, autoResizeFs]);

  const toggleAutoUnlock = () => {
    setAutoUnlock((prev) => {
      const next = !prev;
      localStorage.setItem("adbhub.autoUnlock", next ? "true" : "false");
      return next;
    });
  };

  const toggleStayAwake = () => {
    setStayAwake((prev) => {
      const next = !prev;
      localStorage.setItem("adbhub.stayAwake", next ? "true" : "false");
      return next;
    });
  };

  const triggerUnlock = async () => {
    setUnlocking(true);
    try {
      const res = await fetch(`/api/devices/${encodeURIComponent(deviceId)}/unlock`, {
        method: "POST",
      });
      if (res.ok) {
        const data = await res.json();
        setLocked(Boolean(data.locked));
      } else {
        const data = await res.json().catch(() => ({}));
        setStatus(data.error || "Unlock failed");
      }
    } finally {
      setUnlocking(false);
    }
  };

  const checkLockState = async () => {
    try {
      const res = await fetch(`/api/devices/${encodeURIComponent(deviceId)}/lock-state`);
      if (res.ok) {
        const data = await res.json();
        const isLocked = Boolean(data.locked);
        const allowUnlock = Boolean(data.can_unlock);
        setLocked(isLocked);
        setCanUnlock(allowUnlock);
        if (!isLocked) {
          autoAttemptedRef.current = false;
        } else if (allowUnlock && autoUnlock && !autoAttemptedRef.current) {
          autoAttemptedRef.current = true;
          void triggerUnlock();
        }
      }
    } catch {
      // ignore transient errors
    }
  };

  useEffect(() => {
    autoAttemptedRef.current = false;
    void checkLockState();
    const timer = window.setInterval(() => void checkLockState(), 10000);
    return () => window.clearInterval(timer);
  }, [deviceId, autoUnlock]);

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

    const decoder = new ScrcpyDecoder(canvas, (msg) => setStatus(msg));
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const params = new URLSearchParams();
    params.set("max_size", "1920");
    params.set("bitrate", "8000000");
    params.set("fps", "60");
    params.set("stay_awake", stayAwake ? "true" : "false");
    if (startApp) {
      params.set("start_app", startApp);
      if (displayPreset === "phone") {
        params.set("width", "1080");
        params.set("height", "2340");
        params.set("dpi", "420");
      } else if (displayPreset === "tablet") {
        params.set("width", "1600");
        params.set("height", "1000");
        params.set("dpi", "240");
      } else if (displayPreset === "window") {
        const dpr = Math.min(window.devicePixelRatio || 2, 3);
        const w = Math.max(480, Math.round(window.innerWidth * dpr) & ~7);
        const h = Math.max(640, Math.round((window.innerHeight - 46) * dpr) & ~7);
        params.set("width", String(w));
        params.set("height", String(h));
        params.set("dpi", String(Math.round(160 * dpr)));
      }
      // displayPreset === "device": omit width/height so app opens on the device's real screen
    }

    const url = `${proto}//${window.location.host}/api/ws/scrcpy/${encodeURIComponent(deviceId)}?${params.toString()}`;
    const ws = new WebSocket(url);
    ws.binaryType = "arraybuffer";
    wsRef.current = ws;

    ws.onopen = () => setStatus("Starting stream...");
    ws.onclose = () => setStatus("Disconnected");
    ws.onerror = () => setStatus("Connection error");
    ws.onmessage = (ev) => {
      if (typeof ev.data === "string") {
        const msg = JSON.parse(ev.data);
        if (msg.type === "meta") {
          const m = msg.meta as VideoMeta;
          setMeta(m);
          try {
            decoder.configure(m);
            setStatus("");
          } catch (err) {
            setStatus(String(err));
          }
        } else if (msg.type === "error") {
          setStatus(msg.message);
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
  }, [deviceId, startApp, displayPreset, standalone, stayAwake]);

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
      const el = e.currentTarget as HTMLElement;
      el.focus();
      el.setPointerCapture(e.pointerId);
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

  const sendKey = (keycode: number, metastate = 0) => {
    sendControl({ type: "key", action: 0, keycode, metastate });
    sendControl({ type: "key", action: 1, keycode, metastate });
  };

  const onKeyDown = (e: KeyboardEvent) => {
    // Allow browser paste event to fire for Ctrl/Cmd+V
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "v") {
      return;
    }

    const specialKeys: Record<string, number> = {
      Enter: 66,
      Backspace: 67,
      Delete: 112,
      Escape: 4, // Android BACK
      Tab: 61,
      ArrowUp: 19,
      ArrowDown: 20,
      ArrowLeft: 21,
      ArrowRight: 22,
      Home: 122,
      End: 123,
      PageUp: 92,
      PageDown: 93,
    };

    if (e.key in specialKeys) {
      e.preventDefault();
      let meta = 0;
      if (e.shiftKey) meta |= 0x1; // META_SHIFT_ON
      if (e.ctrlKey) meta |= 0x1000; // META_CTRL_ON
      sendKey(specialKeys[e.key], meta);
      return;
    }

    if ((e.ctrlKey || e.metaKey) && e.key.length === 1) {
      const ch = e.key.toLowerCase();
      if (ch >= "a" && ch <= "z") {
        e.preventDefault();
        const keycode = 29 + (ch.charCodeAt(0) - 97); // KEYCODE_A = 29
        sendKey(keycode, 0x1000); // META_CTRL_ON
        return;
      }
    }

    if (!e.ctrlKey && !e.metaKey && !e.altKey && e.key.length === 1) {
      e.preventDefault();
      sendControl({ type: "text", text: e.key });
    }
  };

  const onPaste = (e: ClipboardEvent) => {
    const text = e.clipboardData?.getData("text");
    if (text) {
      e.preventDefault();
      sendControl({ type: "clipboard", text, paste: true });
    }
  };

  const toggleFullscreen = () => {
    if (!document.fullscreenElement) {
      wrapRef.current?.requestFullscreen?.().catch(() => {});
    } else {
      document.exitFullscreen?.().catch(() => {});
    }
  };

  return (
    <div ref={wrapRef} class={standalone ? "viewer-wrap standalone" : "viewer-wrap"}>
      {status && <div class="status-pill">{status}</div>}
      {!status && locked && (
        <div class="status-pill" style={{ display: "flex", alignItems: "center", gap: "8px" }}>
          <span>Screen locked</span>
          {canUnlock && (
            <button
              class="btn primary"
              style={{ padding: "3px 10px", fontSize: "0.78rem" }}
              disabled={unlocking}
              onClick={() => void triggerUnlock()}
            >
              {unlocking ? "Unlocking..." : "Unlock"}
            </button>
          )}
        </div>
      )}
      <div class="viewer-stage">
        <canvas
          ref={canvasRef}
          class="viewer-canvas"
          tabIndex={0}
          onKeyDown={onKeyDown}
          onPaste={onPaste}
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
      </div>
      <div class="viewer-dock">
        <button class="btn icon-only" title="Back" onClick={() => sendKey(4)}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M19 12H5"/><path d="m12 19-7-7 7-7"/></svg>
        </button>
        <button class="btn icon-only" title="Home" onClick={() => sendKey(3)}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="7"/></svg>
        </button>
        <button class="btn icon-only" title="Recents" onClick={() => sendKey(187)}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="6" width="12" height="12" rx="2"/></svg>
        </button>
        <span class="dock-sep" />
        <button class="btn icon-only" title="Rotate screen" onClick={() => sendControl({ type: "rotate" })}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/></svg>
        </button>
        <button
          class={stayAwake ? "btn icon-only primary" : "btn icon-only"}
          title={stayAwake ? "Keep screen awake: ON" : "Keep screen awake: OFF"}
          onClick={toggleStayAwake}
        >
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="4"/><path d="M12 2v2"/><path d="M12 20v2"/><path d="m4.93 4.93 1.41 1.41"/><path d="m17.66 17.66 1.41 1.41"/><path d="M2 12h2"/><path d="M20 12h2"/><path d="m6.34 17.66-1.41 1.41"/><path d="m19.07 4.93-1.41 1.41"/></svg>
        </button>
        {canUnlock && (
          <>
            <button
              class={locked ? "btn icon-only primary" : "btn icon-only"}
              title={locked ? "Unlock device now" : "Send unlock PIN"}
              disabled={unlocking}
              onClick={() => void triggerUnlock()}
            >
              <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="11" width="18" height="11" rx="2" ry="2"/><path d="M7 11V7a5 5 0 0 1 9.9-1"/></svg>
            </button>
            <button
              class={autoUnlock ? "btn primary" : "btn"}
              style={{ padding: "4px 8px", fontSize: "0.74rem", borderRadius: "999px" }}
              title="Automatically unlock when screen lock is detected"
              onClick={toggleAutoUnlock}
            >
              {autoUnlock ? "Auto-unlock" : "Manual"}
            </button>
          </>
        )}
        {!standalone && (
          <button class="btn icon-only" title="Fullscreen" onClick={toggleFullscreen}>
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M8 3H5a2 2 0 0 0-2 2v3"/><path d="M21 8V5a2 2 0 0 0-2-2h-3"/><path d="M3 16v3a2 2 0 0 0 2 2h3"/><path d="M16 21h3a2 2 0 0 0 2-2v-3"/></svg>
          </button>
        )}
        {startApp && displayPreset !== "device" && (
          <>
            <span class="dock-sep" />
            <button
              class="btn"
              style={{ padding: "4px 8px", fontSize: "0.74rem", borderRadius: "999px" }}
              title="Resize virtual display to Phone (1080x2340)"
              onClick={() => resizeVirtualDisplay(1080, 2340)}
            >
              Phone
            </button>
            <button
              class="btn"
              style={{ padding: "4px 8px", fontSize: "0.74rem", borderRadius: "999px" }}
              title="Resize virtual display to Tablet (1600x1000)"
              onClick={() => resizeVirtualDisplay(1600, 1000)}
            >
              Tablet
            </button>
            <button
              class="btn"
              style={{ padding: "4px 8px", fontSize: "0.74rem", borderRadius: "999px" }}
              title="Resize virtual display to fit current window"
              onClick={resizeToViewport}
            >
              Fit
            </button>
            <button
              class={autoResizeFs ? "btn primary" : "btn"}
              style={{ padding: "4px 8px", fontSize: "0.74rem", borderRadius: "999px" }}
              title="Automatically resize virtual display when entering/exiting fullscreen"
              onClick={toggleAutoResizeFs}
            >
              FS resize
            </button>
          </>
        )}
        {meta && (
          <span class="dock-meta">
            {meta.width}x{meta.height}
          </span>
        )}
        {installEvent && (
          <button
            class="btn primary"
            onClick={async () => {
              await installEvent.prompt();
              setInstallEvent(null);
            }}
          >
            Install app
          </button>
        )}
        {onExitRemoteApp && (
          <button class="btn" onClick={onExitRemoteApp}>
            Close app
          </button>
        )}
      </div>
    </div>
  );
}
