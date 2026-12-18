import type { JSX } from "preact";
import { useState } from "preact/hooks";
import type { Setting } from "./components/StreamSettings";
import {
  DisplayPreset,
  ORIENTATIONS,
  Orientation,
  ViewerActions,
  loadOrientation,
  loadStayAwake,
  saveStayAwake,
} from "./components/ScrcpyViewer";
import { loadStatsForNerds, saveStatsForNerds } from "./components/StatsForNerds";
import { LITE_MODES, openLiteSettings, setLiteMode, type ConnectionState, type LiteMode } from "./connection";
import type { NotifyState } from "./notify";
import type { NavStyle } from "./components/FloatingNav";
import { liteHint } from "./liteQuick";
import { loadAudio, loadVolume, saveAudio } from "./audio";
import { loadVibration, saveVibration, vibrationUnsupported } from "./vibration";
import { toast } from "./toast";
import { backClosesPage, useBackToDevice } from "./backGesture";
import { loadVolumeSource, saveVolumeSource, useDeviceChoices } from "./volumeFollow";

/**
 * The stream preferences the "Stream settings" dialog edits, kept in one hook
 * so the hub and a remote app's own page (installed PWA) share them. `tv`
 * picks the keep-awake default; `deviceId` keys the per-device ones.
 */
export function useStreamPrefs(
  deviceId: string | null,
  tv: boolean,
  preset: { key: string; fallback: DisplayPreset } = { key: "adbhub.displayPreset", fallback: "phone" },
) {
  const [displayPreset, setDisplayPresetState] = useState<DisplayPreset>(
    () => (localStorage.getItem(preset.key) as DisplayPreset) || preset.fallback,
  );
  const setDisplayPreset = (v: DisplayPreset) => {
    localStorage.setItem(preset.key, v);
    setDisplayPresetState(v);
  };
  const [screenVirtual, setScreenVirtual] = useState(false);
  const [orientation, setOrientationState] = useState<Orientation>(loadOrientation);
  const setOrientation = (o: Orientation) => {
    localStorage.setItem("adbhub.orientation", o);
    setOrientationState(o);
  };
  // Keep awake is remembered per kind: a TV defaults to off, the rest to on.
  const [stayAwakePref, setStayAwakePref] = useState(() => ({
    tv: loadStayAwake(true),
    other: loadStayAwake(false),
  }));
  const stayAwake = tv ? stayAwakePref.tv : stayAwakePref.other;
  const toggleStayAwake = () => {
    const next = !stayAwake;
    saveStayAwake(tv, next);
    setStayAwakePref((p) => (tv ? { ...p, tv: next } : { ...p, other: next }));
  };
  const [autoUnlock, setAutoUnlock] = useState(() => localStorage.getItem("adbhub.autoUnlock") !== "false");
  const toggleAutoUnlock = () => {
    setAutoUnlock((prev) => {
      const next = !prev;
      localStorage.setItem("adbhub.autoUnlock", next ? "true" : "false");
      return next;
    });
  };
  const [autoResizeFs, setAutoResizeFs] = useState(() => localStorage.getItem("adbhub.autoResizeFs") === "true");
  const toggleAutoResizeFs = () => {
    setAutoResizeFs((prev) => {
      const next = !prev;
      localStorage.setItem("adbhub.autoResizeFs", next ? "true" : "false");
      return next;
    });
  };
  const [showTouches, setShowTouches] = useState(() => localStorage.getItem("adbhub.showTouches") === "true");
  const toggleShowTouches = () => {
    setShowTouches((prev) => {
      const next = !prev;
      localStorage.setItem("adbhub.showTouches", next ? "true" : "false");
      return next;
    });
  };
  const [statsForNerds, setStatsForNerds] = useState(loadStatsForNerds);
  const toggleStatsForNerds = () => {
    setStatsForNerds((prev) => {
      saveStatsForNerds(!prev);
      return !prev;
    });
  };
  // Device audio: off unless switched on, remembered per device; toggling
  // restarts the stream with or without the audio socket.
  const [audioByDevice, setAudioByDevice] = useState<Record<string, boolean>>({});
  const audioOn = deviceId ? (audioByDevice[deviceId] ?? loadAudio(deviceId)) : false;
  const setAudio = (next: boolean, quiet = false) => {
    if (!deviceId) return;
    saveAudio(deviceId, next);
    setAudioByDevice((m) => ({ ...m, [deviceId]: next }));
    if (!quiet) toast(next ? "Audio on (restarting the stream)" : "Audio off (restarting the stream)", "ok", "screen");
  };
  const toggleAudio = () => setAudio(!audioOn);
  // The device's vibrations in this browser: no stream restart, only where the browser can vibrate.
  const vibrationProblem = vibrationUnsupported();
  const [vibrationByDevice, setVibrationByDevice] = useState<Record<string, boolean>>({});
  const vibrationOn =
    deviceId && !vibrationProblem ? (vibrationByDevice[deviceId] ?? loadVibration(deviceId)) : false;
  const toggleVibration = () => {
    if (!deviceId || vibrationProblem) return;
    const next = !vibrationOn;
    saveVibration(deviceId, next);
    setVibrationByDevice((m) => ({ ...m, [deviceId]: next }));
    toast(next ? "Vibration on" : "Vibration off", "ok", "screen");
  };
  // Lite mode keeps audio off; this overrides it until the page is reloaded.
  const [audioInLite, setAudioInLite] = useState(false);
  const [volumeTick, setVolumeTick] = useState(0);
  const [backToDevice, setBackToDevice] = useBackToDevice();
  // The hub device this browser runs on: its volume drives the streamed one.
  const [volumeSource, setVolumeSourceState] = useState(loadVolumeSource);
  const setVolumeSource = (id: string | null) => {
    saveVolumeSource(id);
    setVolumeSourceState(id);
    toast(id ? "This phone's volume now drives the streamed device" : "Volume follow off", "ok", "screen");
  };
  const deviceChoices = useDeviceChoices();
  return {
    volumeSource, setVolumeSource, deviceChoices,
    backToDevice, setBackToDevice,
    displayPreset, setDisplayPreset, screenVirtual, setScreenVirtual,
    orientation, setOrientation, stayAwake, toggleStayAwake,
    autoUnlock, toggleAutoUnlock, autoResizeFs, toggleAutoResizeFs,
    showTouches, toggleShowTouches, statsForNerds, toggleStatsForNerds,
    audioOn, setAudio, toggleAudio, vibrationProblem, vibrationOn, toggleVibration,
    audioInLite, setAudioInLite, volumeTick, setVolumeTick,
  };
}

export type StreamPrefs = ReturnType<typeof useStreamPrefs>;

export interface StreamSettingsContext {
  dev: { id: string; online?: boolean } | null;
  tab: string;
  activeRemoteApp: string | null;
  prefs: StreamPrefs;
  conn: ConnectionState;
  viewerActionsRef: { current: ViewerActions | null };
  streamSize: { width: number; height: number } | null;
  icon: (name: string) => JSX.Element;
  /** A remote app's own page only: notification forwarding. */
  notify?: NotifyState;
  /** The hub page only: start the stream by itself on the Screen tab (this browser, this device). */
  autoStream?: { value: boolean; set: (on: boolean) => void };
  /** Floating button, bar or both (phones and installed apps default to the button). */
  layout?: { style: NavStyle; set: (s: NavStyle) => void };
}

/** The "Stream settings" dialog is this list and nothing else: a new toggle is one more entry. */
export function buildStreamSettings(ctx: StreamSettingsContext): Setting[] {
  const { dev, tab, activeRemoteApp, prefs, conn, viewerActionsRef, streamSize, icon } = ctx;
  const {
    displayPreset, setDisplayPreset, screenVirtual, setScreenVirtual, orientation, setOrientation,
    stayAwake, toggleStayAwake, autoResizeFs, toggleAutoResizeFs, showTouches, toggleShowTouches,
    statsForNerds, toggleStatsForNerds, audioOn, setAudio, vibrationProblem, vibrationOn, toggleVibration,
    audioInLite, setAudioInLite, setVolumeTick, backToDevice, setBackToDevice,
    volumeSource, setVolumeSource, deviceChoices,
  } = prefs;
  const out: Setting[] = [];
  const viewing = Boolean(dev?.online && (tab === "screen" || activeRemoteApp));
  const liteNoAudio = conn.decision.active && !audioInLite;
  if (dev && viewing) {
    const physicalMirror = !activeRemoteApp && !screenVirtual;
    out.push({
      id: "orientation",
      group: "picture",
      icon: icon("rotate"),
      title: "Orientation",
      hint: "Fixed orientation in this browser; Auto follows the device.",
      restarts: true,
      control: {
        kind: "choice",
        value: orientation,
        options: ORIENTATIONS.map((o) => ({ id: o.id, label: o.label })),
        set: (v) => setOrientation(v as Orientation),
      },
    });
    if (!activeRemoteApp) {
      out.push({
        id: "virtual",
        group: "picture",
        icon: icon("monitor"),
        title: "Virtual screen",
        hint: "A virtual screen of its own instead of mirroring the phone's.",
        restarts: true,
        control: { kind: "switch", value: screenVirtual, set: setScreenVirtual },
      });
    }
    if (!physicalMirror) {
      out.push({
        id: "preset",
        group: "picture",
        icon: icon("resize"),
        title: "Display size",
        hint: streamSize ? `Now ${streamSize.width}×${streamSize.height}` : undefined,
        restarts: true,
        control: {
          kind: "choice",
          value: displayPreset,
          options: (activeRemoteApp
            ? (["phone", "tablet", "window", "device"] as const)
            : (["phone", "tablet", "window"] as const)
          ).map((id) => ({ id, label: { phone: "Phone", tablet: "Tablet", window: "Window", device: "Device" }[id] })),
          set: (v) => setDisplayPreset(v as DisplayPreset),
        },
      });
    }
    if ((activeRemoteApp && displayPreset !== "device") || (!activeRemoteApp && screenVirtual)) {
      out.push({
        id: "resize",
        group: "picture",
        icon: icon("fit"),
        title: "Resize to",
        control: {
          kind: "actions",
          actions: [
            { id: "phone", label: "Phone", title: "1080×2340", icon: icon("phone"), run: () => viewerActionsRef.current?.resize(1080, 2340) },
            { id: "tablet", label: "Tablet", title: "1600×1000", icon: icon("tablet"), run: () => viewerActionsRef.current?.resize(1600, 1000) },
            { id: "fit", label: "Window", title: "Fit the browser window", icon: icon("fit"), run: () => viewerActionsRef.current?.resizeToViewport() },
          ],
        },
      });
      out.push({
        id: "autoResizeFs",
        group: "picture",
        icon: icon("expand"),
        title: "Resize on fullscreen",
        control: { kind: "switch", value: autoResizeFs, set: (v) => v !== autoResizeFs && toggleAutoResizeFs() },
      });
    }
    out.push(
      {
        id: "touches",
        group: "picture",
        icon: icon("touch"),
        title: "Show touches",
        control: { kind: "switch", value: showTouches, set: (v) => v !== showTouches && toggleShowTouches() },
      },
      {
        id: "nerds",
        group: "picture",
        icon: icon("stats"),
        title: "Stats for nerds",
        control: { kind: "switch", value: statsForNerds, set: (v) => v !== statsForNerds && toggleStatsForNerds() },
      },
      {
        id: "audio",
        group: "sound",
        icon: icon("volume"),
        title: "Audio",
        hint: audioOn && liteNoAudio ? "Off in lite mode: the device is not asked for audio." : "Hear the device in this browser (Android 11+).",
        restarts: true,
        control: { kind: "switch", value: audioOn, set: (v) => setAudio(v, true) },
      },
    );
    if (activeRemoteApp && backClosesPage()) {
      out.push({
        id: "backToDevice",
        group: "device",
        icon: icon("back"),
        title: "Back gesture to device",
        hint: "Android's Back gesture or button presses Back on the device instead of closing this app. Home and Recents still leave.",
        control: { kind: "switch", value: backToDevice, set: (v) => v !== backToDevice && setBackToDevice(v) },
      });
    }
    out.push({
      id: "vibration",
      group: "sound",
      icon: icon("vibrate"),
      title: "Vibration",
      hint: vibrationProblem
        ? `${vibrationProblem} (Chrome on Android can).`
        : "Vibrate this device when the phone vibrates (Android 12+). On a virtual screen this also turns on its touch haptics (restarts the stream).",
      disabled: vibrationProblem !== null,
      // Apps on a virtual display only vibrate when it is created with touch
      // haptics (a stream restart); the physical screen needs none.
      restarts: (activeRemoteApp && displayPreset !== "device") || (!activeRemoteApp && screenVirtual),
      control: { kind: "switch", value: vibrationOn, set: (v) => v !== vibrationOn && toggleVibration() },
    });
    if (conn.decision.active || audioInLite) {
      out.push({
        id: "audioInLite",
        group: "sound",
        icon: icon("leaf"),
        title: "Use audio anyway in lite mode",
        hint: "This session only (until the page reloads). Audio costs data on a slow connection.",
        restarts: true,
        control: { kind: "switch", value: audioInLite, set: setAudioInLite },
      });
    }
    if (audioOn && !liteNoAudio) {
      out.push({
        id: "volume",
        group: "sound",
        icon: icon("volume"),
        title: "Volume in this browser",
        control: {
          kind: "slider",
          min: 0,
          max: 100,
          value: Math.round(loadVolume(dev.id) * 100),
          format: (v) => `${v}%`,
          set: (v) => {
            viewerActionsRef.current?.setVolume(v / 100);
            setVolumeTick((n) => n + 1);
          },
        },
      });
    }
    out.push({
      id: "volumeSource",
      group: "sound",
      icon: icon("phone"),
      title: "Volume keys of this phone",
      hint: "If this browser runs on one of the hub's devices, pick it: the streamed device then follows its media volume, so its volume keys drive the stream. This browser only.",
      control: {
        kind: "select",
        value: volumeSource ?? "",
        options: [
          { id: "", label: "Off" },
          ...deviceChoices.filter((d) => d.id !== dev.id).map((d) => ({ id: d.id, label: d.label })),
        ],
        set: (v) => setVolumeSource(v || null),
      },
    });
    out.push({
      id: "awake",
      group: "device",
      icon: icon("sun"),
      title: "Keep screen awake",
      hint: "While this stream is open.",
      restarts: true,
      control: { kind: "switch", value: stayAwake, set: (v) => v !== stayAwake && toggleStayAwake() },
    });
  }
  if (ctx.autoStream) {
    const { value, set } = ctx.autoStream;
    out.push({
      id: "autoStream",
      group: "device",
      icon: icon("play"),
      title: "Start the stream automatically",
      hint: "On the Screen tab, without the Start button. Starting wakes the device and keeps it awake. This browser, this device.",
      control: { kind: "switch", value, set },
    });
  }
  out.push({
    id: "lite",
    group: "connection",
    icon: icon("leaf"),
    title: "Lite mode",
    hint: liteHint(conn),
    control: {
      kind: "choice",
      value: conn.mode,
      options: LITE_MODES.map((m) => ({ id: m.id, label: m.label, title: m.title })),
      set: (v) => setLiteMode(v as LiteMode),
    },
  });
  out.push({
    id: "signals",
    group: "connection",
    icon: icon("scan"),
    title: "Connection signals",
    hint: "Why lite mode is on or off",
    control: { kind: "action", chevron: true, run: () => openLiteSettings() },
  });
  const { notify, layout } = ctx;
  if (dev && viewing && layout) {
    out.push({
      id: "reconnect",
      group: "connection",
      icon: icon("refresh"),
      title: "Reconnect stream",
      hint: "Restart the stream from this device",
      control: {
        kind: "action",
        run: () => {
          viewerActionsRef.current?.reconnect();
          toast("Reconnecting the stream…", "info", "screen");
        },
      },
    });
  }
  if (notify?.supported) {
    out.push({
      id: "notifications",
      group: "notifications",
      icon: icon("bell"),
      title: "Forward notifications",
      hint: notify.enforced && notify.status === "on" ? `${notify.text} · tap to check` : notify.text,
      disabled: notify.busy,
      control: notify.enforced
        ? { kind: "action", run: notify.check }
        : { kind: "switch", value: notify.status === "on", set: notify.setOn },
    });
  }
  if (layout) {
    out.push({
      id: "navStyle",
      group: "layout",
      icon: icon("monitor"),
      title: "Navigation",
      hint: "Back and Home as a draggable floating button, a bar below the stream, or both.",
      control: {
        kind: "choice",
        value: layout.style,
        options: [
          { id: "float", label: "Floating" },
          { id: "bar", label: "Bar" },
          { id: "both", label: "Both" },
        ],
        set: (v) => layout.set(v as NavStyle),
      },
    });
  }
  return out;
}
