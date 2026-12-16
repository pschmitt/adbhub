import { useEffect, useRef, useState } from "preact/hooks";
import { thumbQuery, useLite } from "../connection";
import { Switch } from "./StreamSettings";
import "./streamStart.css";

/**
 * What the Screen tab shows until the user starts the stream: a still
 * picture of the device (the thumbnail the dashboard uses, a `screencap`:
 * it does not wake the phone) and a Start button. Starting a stream wakes
 * the device and keeps it awake, so a page load, a reload (the update
 * reload too) or selecting a device never does it by itself.
 */
export function StreamStart({
  deviceId,
  label,
  autoStream,
  onAutoStream,
  onStart,
}: {
  deviceId: string;
  label: string;
  /** Whether the stream starts by itself on this tab (this browser, this device). */
  autoStream: boolean;
  onAutoStream: (on: boolean) => void;
  onStart: () => void;
}) {
  const lite = useLite();
  const [shot, setShot] = useState<string | null>(null);
  const [off, setOff] = useState(false);
  const btn = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    let url: string | null = null;
    let alive = true;
    setShot(null);
    setOff(false);
    void (async () => {
      try {
        const res = await fetch(`/api/devices/${encodeURIComponent(deviceId)}/screenshot?mode=screencap${thumbQuery(lite)}`);
        if (!alive) return;
        if (res.status === 409) {
          setOff(true);
          return;
        }
        if (!res.ok) return;
        url = URL.createObjectURL(await res.blob());
        if (alive) setShot(url);
        else URL.revokeObjectURL(url);
      } catch {
        // No picture: the button still works.
      }
    })();
    return () => {
      alive = false;
      if (url) URL.revokeObjectURL(url);
    };
  }, [deviceId]);

  // Enter and Space start it (unless the user is typing somewhere else).
  useEffect(() => {
    const a = document.activeElement;
    const typing = a instanceof HTMLElement && (a.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(a.tagName));
    if (!typing) btn.current?.focus({ preventScroll: true });
  }, [deviceId]);

  return (
    <div class="stream-start">
      {shot && <img class="stream-start-shot" src={shot} alt="" />}
      <button ref={btn} class="stream-start-btn" onClick={onStart} title="Start the stream (Enter)">
        <span class="stream-start-play" aria-hidden="true">
          <svg width="28" height="28" viewBox="0 0 24 24" fill="currentColor">
            <path d="M8 5v14l11-7z" />
          </svg>
        </span>
        <strong>Start stream</strong>
        <span class="stream-start-note">
          {off
            ? `${label}'s screen is off. Starting the stream wakes it.`
            : `The stream wakes ${label} and keeps it awake.`}
        </span>
      </button>
      <button
        class="stream-start-auto"
        role="switch"
        aria-checked={autoStream}
        title="Skip this screen next time: start the stream as soon as the Screen tab opens"
        onClick={() => onAutoStream(!autoStream)}
      >
        <Switch on={autoStream} />
        <span>Always start for {label}</span>
      </button>
    </div>
  );
}
