import { useState } from "preact/hooks";
import { InstallPrefs } from "./ApkDrop";
import { QuickSettings } from "./QuickSettings";
import { RawSettings } from "./RawSettings";
import "./settings.css";

interface Props {
  deviceId: string;
  /** The device's ADB transports (usb, tcp), for warnings. */
  transports?: string[];
}

/** The Settings tab: curated quick settings and a raw `settings` editor. */
export function SettingsPanel({ deviceId, transports }: Props) {
  const [view, setView] = useState<"quick" | "raw">("quick");
  return (
    <div class="stage-scroll">
      <div class="settings-wrap">
        <div class="segmented settings-views" role="tablist">
          <button class={view === "quick" ? "seg-btn active" : "seg-btn"} onClick={() => setView("quick")}>
            <span>Quick settings</span>
          </button>
          <button class={view === "raw" ? "seg-btn active" : "seg-btn"} onClick={() => setView("raw")}>
            <span>All settings</span>
          </button>
        </div>
        <InstallPrefs />
        {view === "quick" ? <QuickSettings deviceId={deviceId} transports={transports} /> : <RawSettings deviceId={deviceId} />}
      </div>
    </div>
  );
}
