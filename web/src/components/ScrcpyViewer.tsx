import { createPortal } from "preact/compat";
import { useEffect, useRef, useState } from "preact/hooks";
import { forwardVibration, vibrate } from "../vibration";
import { AudioPlayer, AudioStatus, audioUnsupported, clampVolume, loadVolume, saveVolume } from "../audio";
import { isLite, noteStreamStall, policy, useConnection, useLite } from "../connection";
import { createDecoder, VideoMeta, VideoSink } from "../scrcpy";
import { done as toastDone, toast, ToastIcon, useToastSink } from "../toast";
import { isStandalone } from "../install";
import { closeInstalledApp, useBackGesture, useBackToDevice } from "../backGesture";
import { FloatingNav, useNavStyle } from "./FloatingNav";
import { loadStatsForNerds, StatsForNerds } from "./StatsForNerds";
import { portalRoot } from "../portal";
import { BtnIcon } from "../icons";
import { useVolumeFollow } from "../volumeFollow";

/** What the stream is asked for (the "Stats for nerds" overlay shows both); lite mode asks for less. */
const REQUESTED_FPS = 60;
const REQUESTED_BITRATE = 8_000_000;

export type Orientation = "auto" | "0" | "90" | "180" | "270";

export const ORIENTATIONS: { id: Orientation; label: string }[] = [
  { id: "auto", label: "Auto" },
  { id: "0", label: "0°" },
  { id: "90", label: "90°" },
  { id: "180", label: "180°" },
  { id: "270", label: "270°" },
];

/** This browser's choice (a client-side setting). */
export function loadOrientation(): Orientation {
  const v = localStorage.getItem("adbhub.orientation");
  return ORIENTATIONS.some((o) => o.id === v) ? (v as Orientation) : "auto";
}

/** Keep-awake (adbhub holds the device's stay-on setting while streaming):
 * on by default, off by default for a TV, which has its own switch. */
export function loadStayAwake(tv: boolean): boolean {
  const v = localStorage.getItem(tv ? "adbhub.stayAwake.tv" : "adbhub.stayAwake");
  return tv ? v === "true" : v !== "false";
}

export function saveStayAwake(tv: boolean, on: boolean) {
  localStorage.setItem(tv ? "adbhub.stayAwake.tv" : "adbhub.stayAwake", on ? "true" : "false");
}

export type DisplayPreset = "window" | "phone" | "tablet" | "device";

export interface ViewerActions {
  rotate: () => void;
  unlock: () => Promise<void>;
  resize: (w: number, h: number) => void;
  resizeToViewport: () => void;
  /** Make this window the one that plays the device's audio. */
  takeAudio: () => void;
  /** Set this browser's playback volume (0 to 1) for the device. */
  setVolume: (volume: number) => void;
  /** Drop the stream and connect again. */
  reconnect: () => void;
}

/**
 * Where the device's audio stands for this viewer: "off" the shared session
 * has none, "owner" this window plays it, "other" another window does.
 */
/** The device's media volume, as the hub reports it. */
interface DeviceVolume {
  level: number;
  max: number;
  muted: boolean;
}

export type AudioRole = "off" | "owner" | "other";

interface Props {
  deviceId: string;
  startApp?: string;
  /** The app's name for "<app> closed" (the package name when unset). */
  appLabel?: string;
  displayPreset?: DisplayPreset;
  standalone?: boolean;
  stayAwake?: boolean;
  /** Fixed picture orientation in degrees ("auto" follows the device). */
  orientation?: Orientation;
  autoUnlock?: boolean;
  autoResizeFs?: boolean;
  /** Draw a dot where the pointer touches the stream (default: localStorage). */
  showTouches?: boolean;
  /** Show the "Stats for nerds" overlay (default: localStorage, with a dock button when standalone). */
  statsForNerds?: boolean;
  /** The device's current ADB transport, shown in the stats. */
  transport?: string | null;
  actionsRef?: { current: ViewerActions | null };
  onExitRemoteApp?: () => void;
  /** Take a screenshot (the right-click menu offers it when set). */
  onScreenshot?: () => void;
  /** A TV: Enter is the d-pad centre, Backspace is Back, Home is Home (arrows already move). */
  tv?: boolean;
  /** Forward the device's sound (Android 11+; the stream restarts when this changes). */
  audio?: boolean;
  /** Forward the device's vibrations to this browser (no restart; needs a Vibration API). */
  vibration?: boolean;
  /** The hub device this browser runs on: while streaming, the device's volume follows it. */
  volumeSource?: string | null;
  /**
   * Request audio even while lite mode is on (this session only). Without it
   * lite mode never asks the device for audio, whatever `audio` says.
   */
  audioInLite?: boolean;
  /** Reports whether this window plays the stream's audio (null: not known yet). */
  onAudioRole?: (role: AudioRole | null) => void;
  /** Open the "Stream settings" dialog (the floating button and the dock offer it when set). */
  onOpenSettings?: () => void;
  /** The stream's current size (shown in the page menu). */
  onSize?: (size: { width: number; height: number } | null) => void;
}

interface BeforeInstallPromptEvent extends Event {
  prompt(): Promise<void>;
}

const CTX_ICONS = {
  back: "M19 12H5 M12 19l-7-7 7-7",
  home: "M12 5a7 7 0 1 0 0 14 7 7 0 0 0 0-14z",
  bell: "M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9 M10.3 21a1.9 1.9 0 0 0 3.4 0",
  volUp: "M11 5 6 9H2v6h4l5 4z M15.5 8.5a5 5 0 0 1 0 7 M19 5a10 10 0 0 1 0 14",
  volDown: "M11 5 6 9H2v6h4l5 4z M15.5 8.5a5 5 0 0 1 0 7",
  mute: "M11 5 6 9H2v6h4l5 4z M22 9l-6 6 M16 9l6 6",
  power: "M12 2v10 M18.4 6.6a9 9 0 1 1-12.8 0",
  paste: "M9 4h6v3H9z M8 5H5v16h14V5h-3 M9 13h6 M9 17h4",
  clipboard: "M9 9h11v11H9z M5 15H4V4h11v1 M12 14.5h5 M14.5 12v5",
  rotate: "M21 12a9 9 0 1 1-3-6.7L21 8 M21 3v5h-5",
  fit: "M15 3h6v6 M9 21H3v-6 M21 3l-7 7 M3 21l7-7",
  fullscreen: "M8 3H5a2 2 0 0 0-2 2v3 M21 8V5a2 2 0 0 0-2-2h-3 M3 16v3a2 2 0 0 0 2 2h3 M16 21h3a2 2 0 0 0 2-2v-3",
  reconnect: "M3 12a9 9 0 1 0 3-6.7L3 8 M3 3v5h5",
  camera: "M4 8h3l2-3h6l2 3h3v11H4z M12 9.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7z",
} as const;

/**
 * scrcpy's shortcuts (its modifier is Alt) for the device keys: Alt+H home,
 * Alt+B back, Alt+P power, Alt+M mute, Alt+Up/Down volume. By
 * `KeyboardEvent.code`, so a layout or macOS's Alt-letters do not matter.
 */
const ALT_KEYS: Record<string, number> = {
  KeyH: 3,
  KeyB: 4,
  KeyP: 26,
  KeyM: 164, // KEYCODE_VOLUME_MUTE: toggles the sound (not the microphone key)
  ArrowUp: 24,
  ArrowDown: 25,
};

/** Mouse buttons like scrcpy's: middle is Home, the back side button is Back. */
const MOUSE_KEYS: Record<number, number> = { 1: 3, 3: 4 };

function CtxIcon({ name }: { name: keyof typeof CTX_ICONS }) {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
      <path d={CTX_ICONS[name]} />
    </svg>
  );
}

/** Status texts that mean "working on it" (shown with a spinner). */
function deviceSilentTitle(v: DeviceVolume | null): string {
  return v?.muted ? "Device is muted" : "Device volume is 0";
}

function audioChipTitle(s: AudioStatus, liteMuted = false): string {
  if (s.state === "unavailable") return `Audio unavailable: ${s.reason ?? "unknown reason"}`;
  if (s.state === "blocked") return "Click to start the audio";
  if (s.muted && liteMuted) return "Muted by lite mode. Click to unmute";
  return s.muted ? "Unmute audio" : "Mute audio";
}

/** How far (px, after damping) the lost screen must be pulled to reconnect. */
const PULL_TRIGGER = 70;

/** A tab hidden this long drops its stream (and so, as the last viewer, the
 * device's session and keep-awake); it reconnects when shown again. */
const HIDDEN_DISCONNECT_MS = 2 * 60 * 1000;

const BUSY = /^(Connecting|Starting|Reconnecting|Waiting|Unlocking)/;

export function ScrcpyViewer({
  deviceId,
  startApp,
  appLabel,
  displayPreset = "window",
  standalone = false,
  stayAwake: stayAwakeProp,
  orientation: orientationProp,
  autoUnlock: autoUnlockProp,
  autoResizeFs: autoResizeFsProp,
  showTouches: showTouchesProp,
  statsForNerds: statsForNerdsProp,
  transport,
  actionsRef,
  onExitRemoteApp,
  onScreenshot,
  onSize,
  onOpenSettings,
  onAudioRole,
  audio = false,
  vibration = false,
  volumeSource = null,
  audioInLite = false,
  tv = false,
}: Props) {
  const wrapRef = useRef<HTMLDivElement>(null);
  const onSizeRef = useRef(onSize);
  onSizeRef.current = onSize;
  useEffect(() => () => onSizeRef.current?.(null), []);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const wsRef = useRef<WebSocket | null>(null);
  /** The current connection was requested with lite mode's settings. */
  const liteStreamRef = useRef(false);
  const [meta, setMeta] = useState<VideoMeta | null>(null);
  const [status, setStatus] = useState("Connecting...");
  // The stream ended (closed, or taken over by another window); bumping
  // `attempt` reconnects, which takes the stream back.
  const [closed, setClosed] = useState(false);
  const [attempt, setAttempt] = useState(0);
  // The remote app finished (e.g. the forwarded Back at its root): the hub
  // says so, the display is empty.
  const [appExited, setAppExited] = useState(false);
  // A device that wants confirmation (`confirm.connect`) is not streamed before the user
  // said yes; the answer holds for this page session only (a new tab asks again).
  const confirmKey = `adbhub.confirm.${deviceId}`;
  const [gate, setGate] = useState<"checking" | "ask" | "declined" | "ok">(() =>
    sessionStorage.getItem(confirmKey) === "1" ? "ok" : "checking",
  );
  const [confirmLabel, setConfirmLabel] = useState(deviceId);
  useEffect(() => {
    if (gate !== "checking") return;
    let stop = false;
    fetch("/api/devices")
      .then((r) => r.json())
      .then((list: { id: string; label?: string; confirm?: { connect?: boolean } }[]) => {
        if (stop) return;
        const dev = list.find((d) => d.id === deviceId);
        setConfirmLabel(dev?.label || deviceId);
        setGate(dev?.confirm?.connect ? "ask" : "ok");
      })
      .catch(() => {
        if (!stop) setGate("ok");
      });
    return () => {
      stop = true;
    };
  }, [gate, deviceId]);
  const confirmConnect = () => {
    sessionStorage.setItem(confirmKey, "1");
    toast(`Connecting to ${confirmLabel}…`, "info", "screen");
    setGate("ok");
  };
  const declineConnect = () => {
    toast(`Not connecting to ${confirmLabel}`, "info");
    setGate("declined");
  };
  // Reconnects in a row without a picture; a drawn frame resets it.
  const autoRetryRef = useRef(0);
  // Remote apps: bottom bar or a floating button for the navigation keys.
  // (The choice is made in the Stream settings dialog.)
  const navStyle = useNavStyle();
  const floating = navStyle !== "bar";
  const dock = navStyle !== "float";
  const [locked, setLocked] = useState(false);
  /** "Show screen" on the locked card: hidden until the device locks again. */
  const [lockDismissed, setLockDismissed] = useState(false);
  useEffect(() => {
    if (!locked) setLockDismissed(false);
  }, [locked]);
  const [canUnlock, setCanUnlock] = useState(false);
  const [unlocking, setUnlocking] = useState(false);
  const stayAwake = stayAwakeProp ?? loadStayAwake(tv);
  const orientation = orientationProp ?? loadOrientation();
  const autoUnlock =
    autoUnlockProp ?? localStorage.getItem("adbhub.autoUnlock") !== "false";
  const showTouches =
    showTouchesProp ?? localStorage.getItem("adbhub.showTouches") === "true";
  const [statsLocal] = useState(loadStatsForNerds);
  const statsForNerds = statsForNerdsProp ?? statsLocal;
  const decoderRef = useRef<VideoSink | null>(null);
  const audioRef = useRef<AudioPlayer | null>(null);
  const [audioStatus, setAudioStatus] = useState<AudioStatus | null>(null);
  // The shared session: who plays the audio, and how many windows watch.
  const [audioRole, setAudioRole] = useState<AudioRole | null>(null);
  const [viewers, setViewers] = useState(1);
  const onAudioRoleRef = useRef(onAudioRole);
  onAudioRoleRef.current = onAudioRole;
  useEffect(() => () => onAudioRoleRef.current?.(null), []);
  // The device's vibrations: the page tells the server whether it wants them
  // (on every connect, and when the switch changes).
  const vibrationRef = useRef(vibration);
  vibrationRef.current = vibration;
  useEffect(() => {
    const ws = wsRef.current;
    if (ws?.readyState === WebSocket.OPEN) ws.send(JSON.stringify({ type: "vibration", on: vibration }));
    if (!vibration) vibrate(false);
  }, [vibration]);
  // Set by the stream effect: starts this window's audio player (inside a
  // click, so the browser lets it play).
  const ensurePlayerRef = useRef<(() => AudioPlayer | null) | null>(null);
  // The settings of the last connect: a change (not a plain reconnect) tells
  // the server to restart the shared session with them.
  const lastSettingsRef = useRef<string | null>(null);
  const restartNextRef = useRef(false);
  const startedAtRef = useRef(0);
  const [encoder, setEncoder] = useState<string | null>(null);
  const touchLayerRef = useRef<HTMLDivElement>(null);
  const touchDots = useRef(new Map<number, HTMLDivElement>());
  const drawTouch = (action: number, e: PointerEvent) => {
    const layer = touchLayerRef.current;
    if (!layer) return;
    const r = layer.getBoundingClientRect();
    let dot = touchDots.current.get(e.pointerId);
    if (action === 0) {
      dot?.remove();
      dot = document.createElement("div");
      dot.className = "touch-dot";
      layer.appendChild(dot);
      touchDots.current.set(e.pointerId, dot);
    }
    if (!dot) return;
    dot.style.left = `${e.clientX - r.left}px`;
    dot.style.top = `${e.clientY - r.top}px`;
    if (action === 1) {
      touchDots.current.delete(e.pointerId);
      const gone = dot;
      gone.classList.add("up");
      window.setTimeout(() => gone.remove(), 320);
    }
  };

  const autoResizeFs =
    autoResizeFsProp ?? localStorage.getItem("adbhub.autoResizeFs") === "true";
  // Safety guard: attempt auto-unlock at most once per lock event so we never loop PIN attempts.
  const autoAttemptedRef = useRef(false);
  const [installEvent, setInstallEvent] = useState<BeforeInstallPromptEvent | null>(null);

  // Actions the stream answers with new meta (resize, rotate): a notice
  // over the picture until it arrives.
  const pendingResizeRef = useRef<{ id: number; timer: number } | null>(null);
  const expectMeta = (busy: string, fail: string) => {
    const pending = pendingResizeRef.current;
    if (pending) window.clearTimeout(pending.timer);
    const id = pending?.id ?? toast(busy, "busy", "screen");
    pendingResizeRef.current = {
      id,
      timer: window.setTimeout(() => {
        pendingResizeRef.current = null;
        toastDone(id, false, fail);
      }, 6000),
    };
  };
  const resizeVirtualDisplay = (w: number, h: number) => {
    const cw = Math.max(320, Math.min(3840, Math.round(w) & ~7));
    const ch = Math.max(320, Math.min(3840, Math.round(h) & ~7));
    sendControl({ type: "resize_display", width: cw, height: ch });
    expectMeta(`Resizing to ${cw}×${ch}…`, "The device did not resize the screen");
  };
  const rotate = () => {
    sendControl({ type: "rotate" });
    expectMeta("Rotating…", "The device did not rotate the screen");
  };
  // In fullscreen the page's toaster is hidden behind the stream: show
  // every toast here then, not only the screen ones.
  const [inFullscreen, setInFullscreen] = useState(false);
  useEffect(() => {
    const check = () => {
      const fs = document.fullscreenElement;
      setInFullscreen(!!fs && !!wrapRef.current && (fs === wrapRef.current || fs.contains(wrapRef.current)));
    };
    check();
    document.addEventListener("fullscreenchange", check);
    return () => document.removeEventListener("fullscreenchange", check);
  }, []);
  const notices = useToastSink("screen", inFullscreen);

  const resizeToViewport = () => {
    const dpr = Math.min(window.devicePixelRatio || 1.5, 2);
    const availH = Math.max(400, window.innerHeight - 64);
    resizeVirtualDisplay(window.innerWidth * dpr, availH * dpr);
  };

  useEffect(() => {
    if (displayPreset === "device") return;
    const onFsChange = () => {
      if (autoResizeFs || displayPreset === "window") {
        window.setTimeout(() => resizeToViewport(), 120);
      }
    };
    document.addEventListener("fullscreenchange", onFsChange);
    return () => document.removeEventListener("fullscreenchange", onFsChange);
  }, [displayPreset, autoResizeFs]);

  const triggerUnlock = async () => {
    setUnlocking(true);
    try {
      const res = await fetch(`/api/devices/${encodeURIComponent(deviceId)}/unlock`, {
        method: "POST",
      });
      if (res.ok) {
        const data = await res.json();
        setLocked(Boolean(data.locked));
        // Slow lock screens: look again soon rather than at the next poll.
        if (data.locked) window.setTimeout(() => void checkLockState(), 2500);
      } else {
        const data = await res.json().catch(() => ({}));
        setStatus(data.error || "Unlock failed");
      }
    } finally {
      setUnlocking(false);
    }
  };

  useEffect(() => {
    if (!actionsRef) return;
    actionsRef.current = {
      rotate,
      unlock: triggerUnlock,
      resize: resizeVirtualDisplay,
      resizeToViewport,
      takeAudio,
      setVolume: setLocalVolume,
      reconnect: () => {
        setStatus("Connecting...");
        autoRetryRef.current = 0;
        setAttempt((n) => n + 1);
      },
    };
    return () => {
      actionsRef.current = null;
    };
  });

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
        } else if (data.confirm_unlock) {
          // `confirm.unlock`: never unlock by itself, say so once per lock event.
          if (!autoAttemptedRef.current) {
            autoAttemptedRef.current = true;
            if (allowUnlock) toast(`${confirmLabel} is locked: use Unlock to open it`, "info", "screen");
          }
        } else if (allowUnlock && autoUnlock && !autoAttemptedRef.current) {
          autoAttemptedRef.current = true;
          void triggerUnlock();
        }
      }
    } catch {
      // ignore transient errors
    }
  };

  // An app on its own (virtual) display runs while the phone is locked: the
  // lock screen only matters when mirroring the physical screen.
  const virtualDisplay = Boolean(startApp) || displayPreset !== "device";
  // Touch haptics on the virtual display (a patched scrcpy-server option, fixed
  // when the display is created): wanted by a window that plays the vibrations.
  const vdHaptics = virtualDisplay && vibration;
  const lite = useLite();
  const conn = useConnection();
  const lockEvery = policy(lite).every.lock;
  // Lite mode asked the running audio to stop: the stream itself reconnects
  // without audio at its next (re)connect, the playback is muted at once.
  const [audioBlockedByLite, setAudioBlockedByLite] = useState(false);
  const [liteMuted, setLiteMuted] = useState(false);
  useEffect(() => {
    const player = audioRef.current;
    if (!lite || audioInLite || !player || player.isMuted()) return;
    player.setMuted(true);
    setLiteMuted(true);
    toast("Lite mode: audio muted (the stream drops it when it reconnects)", "info", "screen");
  }, [lite, audioInLite]);

  useEffect(() => {
    autoAttemptedRef.current = false;
    setLocked(false);
    if (virtualDisplay || gate !== "ok") return;
    void checkLockState();
    const timer = window.setInterval(() => void checkLockState(), lockEvery);
    return () => window.clearInterval(timer);
  }, [deviceId, autoUnlock, virtualDisplay, gate, lockEvery]);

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
    if (!canvas || gate !== "ok") return;

    const decoder = createDecoder(canvas, (msg) => setStatus(msg));
    decoderRef.current = decoder;
    startedAtRef.current = performance.now();
    setEncoder(null);
    // Sound is opt-in: without it no audio socket is opened on the device and
    // the stream's binary messages stay plain video frames.
    // Lite mode never requests audio (unless overridden for this session); it
    // is decided now, so a change applies from the next connection.
    const liteNoAudio = audio && isLite() && !audioInLite;
    setAudioBlockedByLite(liteNoAudio);
    setLiteMuted(false);
    const audioProblem = audio && !liteNoAudio ? audioUnsupported() : null;
    const wantAudio = audio && !liteNoAudio && !audioProblem;
    let player: AudioPlayer | null = null;
    const startPlayer = () => {
      try {
        player = new AudioPlayer(setAudioStatus, loadVolume(deviceId));
      } catch (err) {
        setAudioStatus({ state: "unavailable", muted: false, reason: `cannot start audio: ${err}` });
      }
      audioRef.current = player;
    };
    if (wantAudio) {
      startPlayer();
    } else if (liteNoAudio) {
      setAudioStatus({ state: "unavailable", muted: false, reason: "off in lite mode (Settings: use audio anyway)" });
    } else if (audioProblem) {
      setAudioStatus({ state: "unavailable", muted: false, reason: audioProblem });
      toast(`Audio unavailable: ${audioProblem}`, "err", "screen");
    } else {
      setAudioStatus(null);
    }
    audioRef.current = player;
    // This window may become the audio owner later (a click on "Take over audio").
    ensurePlayerRef.current = () => {
      if (!player && !audioUnsupported()) startPlayer();
      return player;
    };
    let role: AudioRole | null = null;
    setAudioRole(null);
    onAudioRoleRef.current?.(null);
    setViewers(1);
    const settingsKey = JSON.stringify([deviceId, startApp, displayPreset, standalone, stayAwake, orientation, floating, wantAudio, vdHaptics]);
    const settingsChanged = lastSettingsRef.current !== null && lastSettingsRef.current !== settingsKey;
    lastSettingsRef.current = settingsKey;
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const params = new URLSearchParams();
    if (sessionStorage.getItem(confirmKey) === "1") params.set("confirmed", "1");
    // Lite mode (decided now; a change applies from the next connection).
    const wanted = policy(isLite()).stream;
    liteStreamRef.current = isLite();
    params.set("max_size", String(wanted.maxSize));
    params.set("bitrate", String(wanted.bitrate));
    params.set("fps", String(wanted.fps));
    if (player) params.set("audio", "true");
    // Binary messages carry a tag byte (video or audio): this page can be
    // given the audio later by a click on "Take over audio".
    params.set("tagged", "true");
    if (settingsChanged || restartNextRef.current) params.set("restart", "true");
    restartNextRef.current = false;
    params.set("stay_awake", stayAwake ? "true" : "false");
    // The haptics flag is fixed when the virtual display is created.
    if (vdHaptics) params.set("vd_touch_feedback", "true");
    if (orientation !== "auto") params.set("orientation", orientation);
    if (startApp) {
      params.set("start_app", startApp);
    }
    if (startApp || displayPreset !== "device") {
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
        const bar = floating ? 0 : 46;
        const h = Math.max(640, Math.round((window.innerHeight - bar) * dpr) & ~7);
        params.set("width", String(w));
        params.set("height", String(h));
        params.set("dpi", String(Math.round(160 * dpr)));
      }
      // displayPreset === "device": omit width/height to mirror the physical screen
    }
    if (params.has("width")) {
      // A virtual screen can be resized later (fit window, fullscreen), but
      // never beyond the max_size it started with: allow this monitor's
      // full resolution (scrcpy still keeps within the encoder's limits).
      const dpr = window.devicePixelRatio || 1;
      const native = Math.round(Math.max(window.screen.width, window.screen.height) * dpr);
      params.set("max_size", String(liteStreamRef.current ? wanted.maxSize : Math.min(4096, Math.max(wanted.maxSize, native))));
    }

    const url = `${proto}//${window.location.host}/api/ws/scrcpy/${encodeURIComponent(deviceId)}?${params.toString()}`;
    const ws = new WebSocket(url);
    ws.binaryType = "arraybuffer";
    wsRef.current = ws;

    let disposed = false;
    let serverError = false;
    let metaAt = 0;
    let drawing = false;
    let lastRecovery = 0;
    let recoveries = 0;

    const reconnect = () => {
      if (disposed) return;
      disposed = true;
      setStatus("Reconnecting...");
      setAttempt((n) => n + 1);
    };
    const giveUp = (msg: string) => {
      setStatus(msg);
      setClosed(true);
    };
    const requestKeyframe = () => {
      if (ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify({ type: "reset_video" }));
    };
    // The page shows no picture although the stream is up: rebuild the
    // decoder and ask for a keyframe; twice in vain, reconnect.
    const recover = () => {
      noteStreamStall();
      const now = performance.now();
      if (now - lastRecovery < 4000) return;
      lastRecovery = now;
      recoveries += 1;
      if (recoveries <= 2) {
        decoder.restart();
        requestKeyframe();
      } else if (autoRetryRef.current < 3) {
        autoRetryRef.current += 1;
        ws.close();
        reconnect();
      } else {
        ws.close();
        giveUp("No picture from the device");
      }
    };

    const watchdog = window.setInterval(() => {
      if (document.hidden || ws.readyState !== WebSocket.OPEN || !metaAt) return;
      const now = performance.now();
      const s = decoder.stats();
      if (s.broken) {
        recover();
      } else if (!drawing) {
        if (s.lastFrameAt > metaAt) {
          drawing = true;
          recoveries = 0;
          autoRetryRef.current = 0;
          setStatus((st) => (st === "Waiting for picture..." ? "" : st));
        } else if (now - metaAt > 5000) {
          recover();
        } else if (now - metaAt > 1500) {
          setStatus((st) => st || "Waiting for picture...");
        }
      } else if (s.lastPacketAt - s.lastFrameAt > 3000) {
        // Packets keep coming but nothing is drawn.
        drawing = false;
        metaAt = now;
        recover();
      }
    }, 1000);

    // Back from the background (Android suspends a PWA): the connection may
    // be gone and Chrome may have taken the decoder.
    let idle = false;
    let hiddenTimer = 0;
    const dropWhileHidden = () => {
      if (disposed || idle || !document.hidden) return;
      idle = true;
      setStatus("Paused while the tab is hidden");
      setClosed(true);
      ws.close();
    };
    const onVisible = () => {
      window.clearTimeout(hiddenTimer);
      if (document.hidden) {
        hiddenTimer = window.setTimeout(dropWhileHidden, HIDDEN_DISCONNECT_MS);
        return;
      }
      if (disposed) return;
      if (idle) {
        idle = false;
        autoRetryRef.current = 0;
        reconnect();
        return;
      }
      if (ws.readyState === WebSocket.CLOSING || ws.readyState === WebSocket.CLOSED) {
        autoRetryRef.current = 0;
        reconnect();
        return;
      }
      if (metaAt) {
        if (decoder.stats().broken) decoder.restart();
        requestKeyframe();
      }
    };
    document.addEventListener("visibilitychange", onVisible);
    window.addEventListener("pageshow", onVisible);
    // A hidden page must not keep buzzing (the stop may never arrive).
    const stopVibrating = () => {
      if (document.hidden) vibrate(false);
    };
    document.addEventListener("visibilitychange", stopVibrating);
    let vibrationRefused = false;
    if (document.hidden) hiddenTimer = window.setTimeout(dropWhileHidden, HIDDEN_DISCONNECT_MS);

    setClosed(false);
    ws.onopen = () => {
      setStatus("Starting stream...");
      if (vibrationRef.current) ws.send(JSON.stringify({ type: "vibration", on: true }));
    };
    // Keep an error the server sent (e.g. taken over by another window).
    ws.onclose = () => {
      vibrate(false);
      if (disposed || idle) return;
      // A dropped connection (not an error from the server) while in view:
      // come back on our own a few times.
      if (!serverError && !document.hidden && autoRetryRef.current < 3) {
        autoRetryRef.current += 1;
        window.setTimeout(reconnect, 1000);
        setStatus("Reconnecting...");
        return;
      }
      setStatus((s) => (s && s !== "Starting stream..." ? s : "Disconnected"));
      setClosed(true);
    };
    ws.onerror = () => setStatus("Connection error");
    ws.onmessage = (ev) => {
      if (typeof ev.data === "string") {
        const msg = JSON.parse(ev.data);
        if (msg.type === "meta") {
          const m = msg.meta as VideoMeta;
          setMeta(m);
          setAppExited(false);
          onSizeRef.current?.({ width: m.width, height: m.height });
          const pending = pendingResizeRef.current;
          if (pending) {
            window.clearTimeout(pending.timer);
            pendingResizeRef.current = null;
            toastDone(pending.id, true, `Screen is now ${m.width}×${m.height}`);
          }
          metaAt = performance.now();
          drawing = false;
          // Take the keyboard unless the user is typing somewhere else.
          if (document.activeElement === document.body) {
            canvasRef.current?.focus({ preventScroll: true });
          }
          try {
            decoder.configure(m);
            setStatus("");
          } catch (err) {
            setStatus(String(err));
          }
        } else if (msg.type === "encoder") {
          setEncoder(String(msg.encoder));
        } else if (msg.type === "audio_owner") {
          const next: AudioRole = !msg.session_audio ? "off" : msg.owner ? "owner" : "other";
          if (next === "owner") ensurePlayerRef.current?.();
          if (role === "owner" && next === "other") {
            toast("Audio playing in another window", "info", "screen");
          } else if (role === "other" && next === "owner") {
            toast("Audio now plays in this window", "ok", "screen");
          }
          role = next;
          setAudioRole(next);
          onAudioRoleRef.current?.(next);
        } else if (msg.type === "viewers") {
          setViewers(Number(msg.count) || 1);
        } else if (msg.type === "restarting") {
          setStatus("Restarting...");
          toast(String(msg.reason ?? "Settings changed by another viewer"), "info", "screen");
        } else if (msg.type === "audio_unavailable") {
          const reason = String(msg.reason ?? "unknown reason");
          if (player) {
            player.unavailable(reason);
            toast(`Audio unavailable: ${reason}`, "err", "screen");
          }
        } else if (msg.type === "vibrate") {
          // Another window is the target when none of these arrive here.
          if (!forwardVibration(msg) && (msg.on || msg.pulse_ms != null) && !vibrationRefused) {
            vibrationRefused = true;
            toast("Vibration needs a tap on this page first", "info", "screen");
          }
        } else if (msg.type === "vibration_target") {
          if (!msg.target) vibrate(false);
        } else if (msg.type === "vibration_unavailable") {
          toast(String(msg.reason ?? "vibration unavailable"), "info", "screen");
        } else if (msg.type === "app_exited") {
          setAppExited(true);
        } else if (msg.type === "app_started") {
          setAppExited(false);
        } else if (msg.type === "clipboard") {
          clipFromDeviceRef.current(String(msg.text ?? ""));
        } else if (msg.type === "error") {
          serverError = true;
          setStatus(msg.message);
        }
      } else if (ev.data instanceof ArrayBuffer) {
        if (ev.data.byteLength > 1) {
          // The first byte tells video (0) from audio (1).
          const body = ev.data.slice(1);
          if (new Uint8Array(ev.data, 0, 1)[0] === 1) player?.feed(body);
          else decoder.feedPacket(body);
        }
      }
    };

    return () => {
      disposed = true;
      window.clearTimeout(hiddenTimer);
      window.clearInterval(watchdog);
      document.removeEventListener("visibilitychange", onVisible);
      document.removeEventListener("visibilitychange", stopVibrating);
      window.removeEventListener("pageshow", onVisible);
      vibrate(false);
      ws.close();
      decoder.close();
      player?.close();
      ensurePlayerRef.current = null;
      if (audioRef.current === player) audioRef.current = null;
      if (decoderRef.current === decoder) decoderRef.current = null;
      wsRef.current = null;
    };
  }, [deviceId, startApp, displayPreset, standalone, stayAwake, orientation, attempt, floating, gate, audio, audioInLite, vdHaptics]);

  // "Take over audio": this window plays the device's sound from now on.
  // Called from a click, which lets the browser start the audio context.
  const takeAudio = () => {
    const player = ensurePlayerRef.current?.();
    if (!player) {
      toast(`Audio unavailable: ${audioUnsupported() ?? "cannot start the audio player"}`, "err", "screen");
      return;
    }
    void player.resume();
    sendControl({ type: "take_audio" });
  };
  // The shared session has no audio but this window wants it: restart it
  // with audio (for everybody), as the Audio switch does.
  const turnOnAudio = () => {
    ensurePlayerRef.current?.();
    restartNextRef.current = true;
    toast("Turning on audio (restarting the stream)", "info", "screen");
    setAttempt((n) => n + 1);
  };

  const sendControl = (payload: object) => {
    const ws = wsRef.current;
    if (ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify(payload));
    }
  };

  // Clipboard sync, both ways: the device's clipboard lands in the
  // browser's whenever it changes (scrcpy sends it), and the browser's goes
  // to the device (without pasting) whenever this window gets the focus.
  // `lastClip` is the text both sides last agreed on, so nothing echoes.
  const [clipSync, setClipSync] = useState(() => localStorage.getItem("adbhub.clipboardSync") !== "false");
  const clipSyncRef = useRef(clipSync);
  clipSyncRef.current = clipSync;
  const lastClip = useRef<string | null>(null);
  // Written once the page has the focus again (browsers refuse it before).
  const pendingClip = useRef<string | null>(null);
  const lastClipCheck = useRef(0);
  const clipFromDeviceRef = useRef((_text: string) => {});
  clipFromDeviceRef.current = (text: string) => {
    if (!clipSyncRef.current || !text || text === lastClip.current) return;
    lastClip.current = text;
    if (!navigator.clipboard?.writeText) return;
    navigator.clipboard.writeText(text).then(
      () => {
        pendingClip.current = null;
        toast("Copied from the device", "ok", "screen");
      },
      () => {
        pendingClip.current = text;
      },
    );
  };
  const clipToDevice = () => {
    if (!clipSyncRef.current) return;
    const pending = pendingClip.current;
    if (pending !== null) {
      // The device copied something while we were away: that one wins.
      pendingClip.current = null;
      void navigator.clipboard?.writeText(pending).then(
        () => toast("Copied from the device", "ok", "screen"),
        () => {},
      );
      return;
    }
    // Firefox asks with a "Paste" popup on every read: there only Ctrl+V.
    if (!navigator.clipboard?.readText || /Firefox\//.test(navigator.userAgent)) return;
    navigator.clipboard.readText().then(
      (text) => {
        if (!text || text === lastClip.current) return;
        lastClip.current = text;
        sendControl({ type: "clipboard", text, paste: false });
      },
      () => {},
    );
  };
  const clipToDeviceRef = useRef(clipToDevice);
  clipToDeviceRef.current = clipToDevice;
  useEffect(() => {
    const onFocus = () => clipToDeviceRef.current();
    const onVisible = () => {
      if (document.visibilityState === "visible") clipToDeviceRef.current();
    };
    // Copied in this page (e.g. the shell): the clipboard has it a moment later.
    const onCopy = () => window.setTimeout(() => clipToDeviceRef.current(), 50);
    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onVisible);
    document.addEventListener("copy", onCopy);
    document.addEventListener("cut", onCopy);
    return () => {
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onVisible);
      document.removeEventListener("copy", onCopy);
      document.removeEventListener("cut", onCopy);
    };
  }, []);
  const toggleClipSync = () => {
    const next = !clipSync;
    localStorage.setItem("adbhub.clipboardSync", String(next));
    setClipSync(next);
    toast(next ? "Clipboard sync on" : "Clipboard sync off", "ok", "screen");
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
    // Middle and back buttons are Home and Back, as in scrcpy (the forward
    // button does nothing); they are no touches (and must not navigate the browser).
    if (e.pointerType === "mouse" && e.button in MOUSE_KEYS) {
      e.preventDefault();
      if (action === 0) {
        (e.currentTarget as HTMLElement).focus();
        sendKey(MOUSE_KEYS[e.button]);
      }
      return;
    }
    // The mouse's right button opens our menu; it is no touch.
    if (e.pointerType === "mouse" && (e.button === 2 || (action === 2 && !(e.buttons & 1)))) return;
    if (action === 2 && e.buttons === 0) return;
    if (showTouches) drawTouch(action, e);
    // A touch on the stream is the moment before pasting on the device, and
    // a user gesture (Chrome may refuse a clipboard read without one).
    if (action === 0 && Date.now() - lastClipCheck.current > 1000) {
      lastClipCheck.current = Date.now();
      clipToDeviceRef.current();
    }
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

  // Playback volume of this browser (a gain on the stream's sound), kept per device.
  const setLocalVolume = (volume: number) => {
    const player = audioRef.current;
    if (!player) {
      toast("No audio plays in this window", "info", "screen");
      return;
    }
    const v = clampVolume(Math.round(volume * 100) / 100);
    player.setVolume(v);
    if (player.isMuted() && v > 0) player.setMuted(false);
    saveVolume(deviceId, v);
  };
  const nudgeLocalVolume = (delta: number) => {
    const player = audioRef.current;
    if (player) setLocalVolume(player.getVolume() + delta);
    else toast("No audio plays in this window", "info", "screen");
  };

  // The device's media volume (level, range, mute): read while the speaker
  // button is shown, faster while its popover is open, and right after a
  // volume key. `null` until the first answer.
  const [devVol, setDevVol] = useState<DeviceVolume | null>(null);
  const [popOpen, setPopOpen] = useState(false);
  // Remote-app pages keep the stream clear: the speaker sits in the floating
  // button (or the dock) and opens this sheet instead of the top-left chip.
  const audioInNav = standalone;
  const [audioSheet, setAudioSheet] = useState(false);
  const volumeUrl = `/api/devices/${encodeURIComponent(deviceId)}/volume`;
  const refreshVolume = async () => {
    try {
      const r = await fetch(volumeUrl);
      const v = await r.json();
      if (v.ok) setDevVol({ level: v.level, max: v.max, muted: v.muted });
    } catch {
      /* the next poll tries again */
    }
  };
  const changeVolume = async (body: { level?: number; muted?: boolean }) => {
    try {
      const r = await fetch(volumeUrl, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(body),
      });
      const v = await r.json();
      if (v.ok) setDevVol({ level: v.level, max: v.max, muted: v.muted });
      else toast(`Device volume: ${v.error ?? "failed"}`, "err", "screen");
    } catch (err) {
      toast(`Device volume: ${err}`, "err", "screen");
    }
  };
  const refreshVolumeRef = useRef(refreshVolume);
  refreshVolumeRef.current = refreshVolume;
  const audioShown = !!audioStatus && audioStatus.state !== "unavailable" && (audioRole === "owner" || audioRole === null);
  const volumeFast = popOpen || audioSheet;
  useEffect(() => {
    if (!audioShown) return;
    void refreshVolumeRef.current();
    const timer = window.setInterval(() => void refreshVolumeRef.current(), volumeFast ? 2000 : 8000);
    return () => window.clearInterval(timer);
  }, [audioShown, volumeFast, deviceId]);
  useEffect(() => {
    if (!audioSheet) return;
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && setAudioSheet(false);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [audioSheet]);
  const deviceSilent = audioShown && devVol !== null && (devVol.muted || devVol.level === 0);

  const sendKey = (keycode: number, metastate = 0) => {
    sendControl({ type: "key", action: 0, keycode, metastate });
    sendControl({ type: "key", action: 1, keycode, metastate });
    // The volume keys change what the popover shows.
    if (keycode === 24 || keycode === 25 || keycode === 164) {
      window.setTimeout(() => void refreshVolumeRef.current(), 350);
    }
  };
  // The phone this browser runs on drives the device's volume while it streams.
  useVolumeFollow(deviceId, volumeSource, gate === "ok" && !status);

  // Android's native Back in an installed app goes to the device, not out of the PWA.
  const [backToDevice] = useBackToDevice();
  // Once the app is gone the interception is released, so the next Back
  // leaves the installed app natively.
  const installed = standalone && isStandalone();
  useBackGesture(installed && backToDevice && !appExited, () => sendKey(4));
  // An installed app page has nothing left to show: close it where the
  // browser allows (see `closeInstalledApp`); the notice below stays for
  // where it does not.
  useEffect(() => {
    if (!appExited || !installed) return;
    const t = window.setTimeout(closeInstalledApp, 200);
    return () => window.clearTimeout(t);
  }, [appExited, installed]);
  const reopenApp = () => {
    if (!startApp) return;
    sendControl({ type: "start_app", package: startApp });
    setAppExited(false);
  };

  // Right-click menu (mouse only: a touch long-press goes to the device).
  const [ctxMenu, setCtxMenu] = useState<{ x: number; y: number } | null>(null);
  const ctxRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!ctxMenu) return;
    const onDown = (e: Event) => {
      if (!ctxRef.current?.contains(e.target as Node)) setCtxMenu(null);
    };
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && setCtxMenu(null);
    document.addEventListener("pointerdown", onDown, true);
    document.addEventListener("keydown", onKey, true);
    return () => {
      document.removeEventListener("pointerdown", onDown, true);
      document.removeEventListener("keydown", onKey, true);
    };
  }, [ctxMenu]);

  // Pull down on the "lost" screen to reconnect (installed apps have no
  // browser pull-to-refresh).
  const [pull, setPull] = useState(0);
  const pullRef = useRef<{ id: number; y: number } | null>(null);
  const retryNow = () => {
    setStatus("Connecting...");
    autoRetryRef.current = 0;
    setAttempt((n) => n + 1);
  };

  const onContextMenu = (e: MouseEvent) => {
    e.preventDefault();
    if ((e as PointerEvent).pointerType && (e as PointerEvent).pointerType !== "mouse") return;
    if (e.button !== 2) return;
    const w = 240;
    const h = 550;
    setCtxMenu({
      x: Math.max(8, Math.min(e.clientX, window.innerWidth - w - 8)),
      y: Math.max(8, Math.min(e.clientY, window.innerHeight - h - 8)),
    });
  };

  const onKeyDown = (e: KeyboardEvent) => {
    // Allow browser paste event to fire for Ctrl/Cmd+V
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "v") {
      return;
    }

    // Shift+Alt+Up/Down: this browser's playback volume (Alt+Up/Down is the device's).
    if (e.altKey && e.shiftKey && !e.ctrlKey && !e.metaKey && (e.code === "ArrowUp" || e.code === "ArrowDown")) {
      e.preventDefault();
      nudgeLocalVolume(e.code === "ArrowUp" ? 0.05 : -0.05);
      return;
    }
    // Alt+H/B/P/M and Alt+Up/Down: device keys. Alt+Shift+S (screenshot) is
    // the page's; preventDefault keeps Firefox's menu bar and access keys away.
    if (e.altKey && !e.shiftKey && !e.ctrlKey && !e.metaKey && e.code in ALT_KEYS) {
      e.preventDefault();
      sendKey(ALT_KEYS[e.code]);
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

    if (tv) {
      // The d-pad of a remote: arrows move, Enter selects (DPAD_CENTER), Back and Home.
      specialKeys.Enter = 23;
      specialKeys.Backspace = 4;
      specialKeys.Home = 3;
    }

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

  // Keys pressed while nothing has focus (after a click on the toolbar, a
  // menu or empty space) go to the device too, not only while the canvas
  // has focus.
  const onKeyDownRef = useRef(onKeyDown);
  const onPasteRef = useRef((_e: ClipboardEvent) => {});
  onKeyDownRef.current = onKeyDown;
  useEffect(() => {
    const onDocKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement | null;
      if (t && t !== document.body && t !== canvasRef.current && t.tagName !== "BUTTON") return;
      if (t === canvasRef.current) return; // handled by the canvas itself
      if (e.defaultPrevented) return;
      onKeyDownRef.current(e);
    };
    document.addEventListener("keydown", onDocKey);
    // Ctrl+V: browsers deliver the paste event to the focused element only
    // when it is editable, else to the body, so listen on the document and
    // leave real text fields alone.
    const onDocPaste = (e: ClipboardEvent) => {
      const t = e.target as HTMLElement | null;
      if (t && (t.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(t.tagName))) return;
      if (t?.closest?.(".modal-backdrop, .menu-dropdown")) return;
      onPasteRef.current(e);
    };
    document.addEventListener("paste", onDocPaste);
    return () => {
      document.removeEventListener("keydown", onDocKey);
      document.removeEventListener("paste", onDocPaste);
    };
  }, []);

  const onPaste = (e: ClipboardEvent) => {
    const text = e.clipboardData?.getData("text");
    if (text) {
      e.preventDefault();
      lastClip.current = text;
      sendControl({ type: "clipboard", text, paste: true });
    }
  };
  onPasteRef.current = onPaste;

  const toggleFullscreen = () => {
    if (!document.fullscreenElement) {
      wrapRef.current?.requestFullscreen?.().catch(() => {});
    } else {
      document.exitFullscreen?.().catch(() => {});
    }
  };

  // The volume controls: this browser's playback, the device's level and
  // mute. Shown in the chip's popover and in the remote app's audio sheet.
  const audioRows = (st: AudioStatus) => (
    <>
      <div class="audio-pop-row">
        <span class="audio-pop-title">This browser</span>
        <input
          type="range"
          class="audio-slider"
          min="0"
          max="100"
          step="1"
          aria-label="Playback volume in this browser"
          value={Math.round((st.muted ? 0 : (st.volume ?? 1)) * 100)}
          onInput={(e) => setLocalVolume(Number((e.target as HTMLInputElement).value) / 100)}
        />
        <span class="audio-pop-val">{Math.round((st.muted ? 0 : (st.volume ?? 1)) * 100)}%</span>
      </div>
      {deviceSilent && devVol && (
        <div class="audio-pop-row audio-pop-warn" role="alert">
          <span>{deviceSilentTitle(devVol)}: you hear nothing.</span>
          {devVol.muted && (
            <button class="btn" onClick={() => void changeVolume({ muted: false })}>
              <BtnIcon name="speaker" />
              Unmute
            </button>
          )}
        </div>
      )}
      <div class="audio-pop-row">
        <span class="audio-pop-title">Device</span>
        <button class="btn icon-only" title="Device volume down (Alt+↓)" aria-label="Device volume down" onClick={() => sendKey(25)}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14" /></svg>
        </button>
        <button class="btn icon-only" title="Device volume up (Alt+↑)" aria-label="Device volume up" onClick={() => sendKey(24)}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v14M5 12h14" /></svg>
        </button>
        <button class="btn" title="Mute or unmute the device (Alt+M)" onClick={() => sendKey(164)}>
          <BtnIcon name={devVol?.muted ? "speaker" : "speakerOff"} />
          {devVol?.muted ? "Unmute" : "Mute"}
        </button>
      </div>
      {devVol && (
        <div class="audio-pop-row">
          <span class="audio-pop-title">Device level</span>
          <input
            type="range"
            class="audio-slider"
            min="0"
            max={devVol.max}
            step="1"
            aria-label="Device media volume"
            value={devVol.level}
            onInput={(e) => setDevVol({ ...devVol, level: Number((e.target as HTMLInputElement).value) })}
            onChange={(e) => void changeVolume({ level: Number((e.target as HTMLInputElement).value) })}
          />
          <span class="audio-pop-val">
            {devVol.muted ? "muted" : `${devVol.level}/${devVol.max}`}
          </span>
        </div>
      )}
    </>
  );

  const navKeys = (
    <>
        <button class="btn icon-only" title="Back (Alt+B)" onClick={() => sendKey(4)}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M19 12H5"/><path d="m12 19-7-7 7-7"/></svg>
        </button>
        <button class="btn icon-only" title="Home (Alt+H)" onClick={() => sendKey(3)}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="7"/></svg>
        </button>
    </>
  );

  const fullscreenKey = (
    <button class="btn icon-only" title="Fullscreen" aria-label="Fullscreen" onClick={toggleFullscreen}>
      <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M8 3H5a2 2 0 0 0-2 2v3"/><path d="M21 8V5a2 2 0 0 0-2-2h-3"/><path d="M3 16v3a2 2 0 0 0 2 2h3"/><path d="M16 21h3a2 2 0 0 0 2-2v-3"/></svg>
    </button>
  );

  // The remote app's speaker: in the floating button and the dock, opens the
  // audio sheet. Shown whenever the stream has (or could have) sound.
  const audioTakeable = audioRole === "other" && audioStatus?.state !== "unavailable";
  const audioTurnable = audioRole === "off" && audio && !audioBlockedByLite && !audioUnsupported() && audioStatus?.state !== "unavailable";
  const speakerSilent =
    !audioStatus || audioStatus.state === "unavailable" || audioStatus.muted || deviceSilent || audioRole === "other" || audioRole === "off";
  const speakerKey = audioInNav && (audioStatus || audioTakeable || audioTurnable) && (
    <button
      class={`btn icon-only nav-speaker${deviceSilent ? " devmuted" : ""}`}
      title={
        audioTakeable
          ? "Audio plays in another window"
          : audioTurnable
            ? "This stream runs without audio"
            : audioStatus
              ? deviceSilent
                ? deviceSilentTitle(devVol)
                : audioChipTitle(audioStatus, liteMuted)
              : "Audio"
      }
      aria-label="Audio"
      aria-haspopup="dialog"
      onClick={() => setAudioSheet(true)}
    >
      <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
        <path d="M11 5 6 9H2v6h4l5 4z" />
        {speakerSilent ? <path d="M22 9l-6 6 M16 9l6 6" /> : <path d="M15.5 8.5a5 5 0 0 1 0 7 M19 5a10 10 0 0 1 0 14" />}
      </svg>
      {deviceSilent && <span class="audio-badge" aria-hidden="true" />}
    </button>
  );
  const toggleLocalMute = () => {
    const player = audioRef.current;
    if (!player) return;
    if (audioStatus?.state === "blocked") {
      void player.resume();
      return;
    }
    player.setMuted(!player.isMuted());
    setLiteMuted(false);
  };
  const audioSheetEl =
    audioSheet &&
    createPortal(
      <div class="modal-backdrop audio-sheet-backdrop" onPointerDown={(e) => e.target === e.currentTarget && setAudioSheet(false)}>
        <div class="modal-card audio-sheet" role="dialog" aria-modal="true" aria-label="Audio">
          <div class="modal-header">
            <h2>Audio</h2>
            <button class="btn icon-only" title="Close (Esc)" aria-label="Close" onClick={() => setAudioSheet(false)}>
              <BtnIcon name="x" />
            </button>
          </div>
          {audioTakeable && (
            <div class="audio-sheet-note">
              <span>Audio plays in another window.</span>
              <button class="btn primary" onClick={takeAudio}>
                <BtnIcon name="speaker" />
                Play it here
              </button>
            </div>
          )}
          {audioTurnable && (
            <div class="audio-sheet-note">
              <span>This stream runs without audio.</span>
              <button class="btn primary" onClick={() => { setAudioSheet(false); turnOnAudio(); }}>
                <BtnIcon name="speaker" />
                Turn on audio
              </button>
            </div>
          )}
          {audioStatus?.state === "unavailable" && (
            <div class="audio-sheet-note">
              <span>Audio unavailable: {audioStatus.reason ?? "unknown reason"}</span>
            </div>
          )}
          {audioStatus && audioStatus.state !== "unavailable" && (audioRole === "owner" || audioRole === null) && (
            <>
              <div class="audio-pop-row audio-sheet-mute">
                <span class="audio-pop-title">This browser</span>
                <button class="btn" onClick={toggleLocalMute}>
                  <BtnIcon name={audioStatus.state === "blocked" ? "play" : audioStatus.muted ? "speaker" : "speakerOff"} />
                  {audioStatus.state === "blocked" ? "Start audio" : audioStatus.muted ? "Unmute" : "Mute"}
                </button>
              </div>
              <div class="audio-sheet-rows">{audioRows(audioStatus)}</div>
            </>
          )}
        </div>
      </div>,
      portalRoot(),
    );

  // Stream settings: a remote app's page has no overflow menu, so the floating
  // button and the dock carry the gear. Everything else lives in the dialog.
  const quickSettings = (
    <>
      {speakerKey}
      {onOpenSettings && (
        <button class="btn icon-only" title="Stream settings" aria-label="Stream settings" onClick={onOpenSettings}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3" /><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.65 1.65 0 0 0 4.68 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06A1.65 1.65 0 0 0 9 4.68a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06A1.65 1.65 0 0 0 19.4 9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" /></svg>
        </button>
      )}
    </>
  );

  return (
    <div
      ref={wrapRef}
      class={standalone ? "viewer-wrap standalone" : "viewer-wrap"}
      // The stream's menu opens anywhere around the stream too (the black
      // bars, the dock's free space), not only on the picture; controls and
      // menus keep their own.
      onContextMenu={(e) => {
        const t = e.target as HTMLElement;
        if (t.closest("button, a, input, textarea, select, .menu-dropdown, .menu-wrap, .modal-backdrop")) return;
        onContextMenu(e);
      }}
    >
      {(gate === "ask" || gate === "declined") && (
        <div class="stream-overlay">
          <div class="stream-overlay-card">
            <svg class="stream-overlay-icon" width="34" height="34" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
              <path d="M9 2v6 M15 2v6 M6 8h12v4a6 6 0 0 1-12 0z M12 18v4" />
            </svg>
            <span class="stream-overlay-text">
              {gate === "ask" ? `Connect to ${confirmLabel}?` : `Not connected to ${confirmLabel}`}
            </span>
            <div class="stream-overlay-actions">
              <button class="btn primary stream-overlay-btn" onClick={confirmConnect}>
                <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m7 4 13 8-13 8z" /></svg>
                Connect
              </button>
              {gate === "ask" && (
                <button class="btn stream-overlay-btn" onClick={declineConnect}>
                  <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18" /></svg>
                  Cancel
                </button>
              )}
            </div>
          </div>
        </div>
      )}
      {/* A string operand renders "" as an empty text node; Preact then matched the
          overlay div to the old stage div (it took the canvas along and the picture went
          black after "Restarting..."). Keep every condition a boolean. */}
      {(gate === "ok" || gate === "checking") && status !== "" && (
        // A loading screen over the stream: connecting and recovering get a
        // spinner, a lost stream a Reconnect button (and pull down to retry,
        // like pull-to-refresh).
        <div
          class={BUSY.test(status) && !closed ? "stream-overlay busy" : closed ? "stream-overlay pullable" : "stream-overlay"}
          onPointerDown={(e) => {
            if (!closed || (e.target as HTMLElement).closest("button")) return;
            pullRef.current = { id: e.pointerId, y: e.clientY };
            (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
          }}
          onPointerMove={(e) => {
            const p = pullRef.current;
            if (!p || p.id !== e.pointerId) return;
            setPull(Math.max(0, Math.min(140, (e.clientY - p.y) * 0.6)));
          }}
          onPointerUp={(e) => {
            const p = pullRef.current;
            if (!p || p.id !== e.pointerId) return;
            pullRef.current = null;
            const go = pull >= PULL_TRIGGER;
            setPull(0);
            if (go) retryNow();
          }}
          onPointerCancel={() => {
            pullRef.current = null;
            setPull(0);
          }}
        >
          {closed && (
            <div class={pull >= PULL_TRIGGER ? "stream-pull ready" : "stream-pull"} style={{ opacity: Math.min(1, pull / PULL_TRIGGER) }}>
              <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" style={{ transform: `rotate(${pull * 2.6}deg)` }}>
                <path d="M21 12a9 9 0 1 1-3-6.7L21 8" />
                <path d="M21 3v5h-5" />
              </svg>
              <span>{pull >= PULL_TRIGGER ? "Release to reconnect" : "Pull to reconnect"}</span>
            </div>
          )}
          <div class="stream-overlay-card" style={pull ? { transform: `translateY(${pull}px)`, transition: "none" } : undefined}>
            {BUSY.test(status) && !closed ? (
              <span class="stream-spinner" />
            ) : (
              <svg class="stream-overlay-icon" width="34" height="34" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                <path d="M12 9v4" />
                <path d="M12 17h.01" />
                <path d="M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z" />
              </svg>
            )}
            <span class="stream-overlay-text">{status}</span>
            {closed && (
              <button class="btn primary stream-overlay-btn" onClick={retryNow}>
                <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 12a9 9 0 1 1-3-6.7L21 8" /><path d="M21 3v5h-5" /></svg>
                Reconnect
              </button>
            )}
          </div>
        </div>
      )}
      {appExited && !!startApp && (
        <div class="app-snackbar" role="status" aria-live="polite">
          <span class="app-snackbar-text">
            {appLabel || startApp} closed
            {installed ? ". Swipe back to leave" : ""}
          </span>
          <button class="app-snackbar-action" onClick={reopenApp}>
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M15 3h6v6M10 14 21 3M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6" /></svg>
            Reopen
          </button>
        </div>
      )}
      {notices.length > 0 && (
        <div class="stream-notices" aria-live="polite">
          {notices.map((t) => (
            <div key={t.id} class={`stream-notice toast-${t.kind}${t.leaving ? " leaving" : ""}`}>
              <ToastIcon kind={t.kind} />
              <span>{t.text}</span>
            </div>
          ))}
        </div>
      )}
      {!status && locked && !lockDismissed && (
        // As present as "Starting stream...": the stream behind it is the
        // lock screen (or the last frame before it), easy to mistake for the
        // live device under a small pill.
        <div class="stream-overlay">
          <div class="stream-overlay-card" role="status">
            <svg class="stream-overlay-icon stream-lock-icon" width="34" height="34" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
              <rect x="4" y="11" width="16" height="10" rx="2" />
              <path d="M8 11V7a4 4 0 0 1 8 0v4" />
            </svg>
            <span class="stream-overlay-text">Screen locked</span>
            <div class="stream-overlay-actions">
              {canUnlock && (
                <button class="btn primary stream-overlay-btn" disabled={unlocking} onClick={() => void triggerUnlock()}>
                  {unlocking ? <span class="btn-spinner" aria-hidden="true" /> : <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="4" y="11" width="16" height="10" rx="2" /><path d="M8 11V7a4 4 0 0 1 7.8-1.2" /></svg>}
                  {unlocking ? "Unlocking..." : "Unlock"}
                </button>
              )}
              <button class="btn stream-overlay-btn" onClick={() => setLockDismissed(true)}>
                <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7S2 12 2 12z" /><circle cx="12" cy="12" r="3" /></svg>
                Show screen
              </button>
            </div>
          </div>
        </div>
      )}
      <div class="viewer-stage">
        <canvas
          ref={canvasRef}
          class="viewer-canvas"
          tabIndex={0}
          onKeyDown={onKeyDown}
          onPointerDown={onPointer(0)}
          onPointerMove={onPointer(2)}
          onPointerUp={onPointer(1)}
          onPointerCancel={onPointer(1)}
          // The side buttons navigate the page's history on mouseup, middle
          // click scrolls or pastes: none of that on the stream.
          onMouseDown={(e: MouseEvent) => e.button in MOUSE_KEYS && e.preventDefault()}
          onMouseUp={(e: MouseEvent) => e.button in MOUSE_KEYS && e.preventDefault()}
          onAuxClick={(e: MouseEvent) => e.button in MOUSE_KEYS && e.preventDefault()}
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
      {tv && !status && (
        <div class="tv-hint" aria-hidden="true" title="Keys on the TV screen">
          Arrows move · Enter select · Esc/Backspace back · Home home
        </div>
      )}
      <div class="stream-chips">
      {viewers > 1 && (
        <span class="viewers-chip" title="Windows sharing this stream (control from every one of them)">
          {viewers} viewers
        </span>
      )}
      {!audioInNav && audioRole === "other" && audioStatus?.state !== "unavailable" && (
        <button
          class="audio-chip take"
          title="Audio is playing in another window. Click to play it here instead."
          aria-label="Take over audio"
          onClick={takeAudio}
        >
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
            <path d="M11 5 6 9H2v6h4l5 4z" />
            <path d="M15.5 8.5a5 5 0 0 1 0 7 M19 5a10 10 0 0 1 0 14" />
          </svg>
          <span>Take over audio</span>
        </button>
      )}
      {!audioInNav && audioRole === "off" && audio && !audioBlockedByLite && !audioUnsupported() && audioStatus?.state !== "unavailable" && (
        <button
          class="audio-chip take"
          title="This stream runs without audio. Click to restart it with audio."
          aria-label="Turn on audio"
          onClick={turnOnAudio}
        >
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
            <path d="M11 5 6 9H2v6h4l5 4z" />
            <path d="M22 9l-6 6 M16 9l6 6" />
          </svg>
          <span>Turn on audio</span>
        </button>
      )}
      {!audioInNav && audioStatus && (audioStatus.state === "unavailable" || audioRole === "owner" || audioRole === null) && (
        <div
          class="audio-wrap"
          onMouseEnter={() => setPopOpen(true)}
          onMouseLeave={() => setPopOpen(false)}
          onFocusIn={() => setPopOpen(true)}
          onFocusOut={() => setPopOpen(false)}
          onWheel={(e: WheelEvent) => {
            if (audioStatus.state === "unavailable") return;
            e.preventDefault();
            nudgeLocalVolume(e.deltaY < 0 ? 0.05 : -0.05);
          }}
        >
          <button
            class={`audio-chip ${audioStatus.state}${audioStatus.muted ? " muted" : ""}${deviceSilent ? " devmuted" : ""}`}
            aria-label={deviceSilent ? deviceSilentTitle(devVol) : audioChipTitle(audioStatus, liteMuted)}
            aria-haspopup="true"
            title={deviceSilent ? deviceSilentTitle(devVol) : audioChipTitle(audioStatus, liteMuted)}
            onClick={() => {
              const player = audioRef.current;
              if (audioStatus.state === "unavailable") {
                toast(`Audio unavailable: ${audioStatus.reason ?? "unknown reason"}`, "err", "screen");
              } else if (audioStatus.state === "blocked") {
                void player?.resume();
              } else if (player) {
                player.setMuted(!player.isMuted());
                setLiteMuted(false);
              }
            }}
          >
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
              <path d="M11 5 6 9H2v6h4l5 4z" />
              {audioStatus.state === "unavailable" || audioStatus.muted || deviceSilent ? (
                <path d="M22 9l-6 6 M16 9l6 6" />
              ) : (
                <path d="M15.5 8.5a5 5 0 0 1 0 7 M19 5a10 10 0 0 1 0 14" />
              )}
            </svg>
            {deviceSilent && <span class="audio-badge" aria-hidden="true" />}
          </button>
          {audioStatus.state !== "unavailable" && (
            <div class="audio-pop" role="group" aria-label="Volume">
              {audioRows(audioStatus)}
            </div>
          )}
        </div>
      )}
      </div>
      {audioSheetEl}
      {showTouches && <div class="touch-layer" ref={touchLayerRef} aria-hidden="true" />}
      {statsForNerds && (
        <StatsForNerds
          decoder={() => decoderRef.current}
          canvas={() => canvasRef.current}
          meta={meta}
          encoder={encoder}
          virtual={virtualDisplay}
          transport={transport}
          requestedFps={liteStreamRef.current ? policy(true).stream.fps : REQUESTED_FPS}
          requestedBitrate={liteStreamRef.current ? policy(true).stream.bitrate : REQUESTED_BITRATE}
          lite={liteStreamRef.current}
          startedAt={() => startedAtRef.current}
        />
      )}
      {ctxMenu &&
        createPortal(
          <div
            ref={ctxRef}
            class="menu-dropdown pointer-menu"
            style={{ top: `${ctxMenu.y}px`, left: `${ctxMenu.x}px` }}
          >
            {(
              [
                ["back", "Back", "Alt+B · Esc", () => sendKey(4)],
                ["home", "Home", "Alt+H · middle click", () => sendKey(3)],
                ["bell", "Notifications", "", () => sendKey(83)],
                null,
                ["volUp", "Volume up", "Alt+↑", () => sendKey(24)],
                ["volDown", "Volume down", "Alt+↓", () => sendKey(25)],
                ["mute", "Mute / unmute", "Alt+M", () => sendKey(164)],
                ["power", "Power", "Alt+P", () => sendKey(26)],
                null,
                [
                  "paste",
                  "Paste from clipboard",
                  "Ctrl+V",
                  () =>
                    void navigator.clipboard
                      ?.readText()
                      .then((text) => {
                        if (!text) return;
                        lastClip.current = text;
                        sendControl({ type: "clipboard", text, paste: true });
                      }),
                ],
                [
                  "clipboard",
                  clipSync ? "Clipboard sync: on" : "Clipboard sync: off",
                  "",
                  toggleClipSync,
                ],
                ["rotate", "Rotate", "", rotate],
                ...(displayPreset !== "device" || startApp
                  ? [["fit", "Fit the window", "", resizeToViewport] as const]
                  : []),
                ...(onScreenshot
                  ? [["camera", "Screenshot", "Alt+Shift+S", onScreenshot] as const]
                  : []),
                ["fullscreen", "Fullscreen", "", toggleFullscreen],
                null,
                [
                  "reconnect",
                  "Reconnect",
                  "",
                  () => {
                    autoRetryRef.current = 0;
                    setStatus("Connecting...");
                    setAttempt((n) => n + 1);
                  },
                ],
              ] as const
            ).map((it, i) =>
              it === null ? (
                <div key={i} class="menu-sep" />
              ) : (
                <button
                  key={it[0]}
                  class="menu-item"
                  onClick={() => {
                    setCtxMenu(null);
                    it[3]();
                    canvasRef.current?.focus({ preventScroll: true });
                  }}
                >
                  <span class="menu-item-icon">
                    <CtxIcon name={it[0]} />
                    {it[1]}
                  </span>
                  <span class="menu-kbd">{it[2]}</span>
                </button>
              ),
            )}
          </div>,
          portalRoot(),
        )}
      {floating && (
        <FloatingNav posKey={standalone ? undefined : "adbhub.floatPos.screen"}>
          {navKeys}
          <span class="float-nav-sep" aria-hidden="true" />
          {!standalone && fullscreenKey}
          {quickSettings}
        </FloatingNav>
      )}
      {dock && (
      <div class="viewer-dock">
        {navKeys}
        {!standalone && (
          <>
            <span class="dock-sep" />
            <button class="btn icon-only" title="Fullscreen" onClick={toggleFullscreen}>
              <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M8 3H5a2 2 0 0 0-2 2v3"/><path d="M21 8V5a2 2 0 0 0-2-2h-3"/><path d="M3 16v3a2 2 0 0 0 2 2h3"/><path d="M16 21h3a2 2 0 0 0 2-2v-3"/></svg>
            </button>
          </>
        )}
        {standalone && quickSettings}
        {installEvent && (
          <button
            class="btn primary"
            onClick={async () => {
              await installEvent.prompt();
              setInstallEvent(null);
            }}
          >
            <BtnIcon name="download" />
            Install app
          </button>
        )}
        {onExitRemoteApp && (
          <button class="btn" onClick={onExitRemoteApp}>
            <BtnIcon name="x" />
            Close app
          </button>
        )}
      </div>
      )}
    </div>
  );
}
