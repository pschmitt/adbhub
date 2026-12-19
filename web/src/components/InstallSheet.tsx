import { useEffect, useRef, useState } from "preact/hooks";
import "./InstallSheet.css";
import { BtnIcon } from "../icons";
import { baseVersion, iconUrl, rejectIcon, settingsUrl, type IconFit, type IconSettings } from "../pwaIcon";
import { toast, withToast } from "../toast";
import { effectiveAudio, saveEffectiveAudio } from "../audio";

interface BeforeInstallPromptEvent extends Event {
  prompt(): Promise<void>;
  userChoice: Promise<{ outcome: "accepted" | "dismissed" }>;
}

type State = "waiting" | "ready" | "manual" | "installing" | "installed";

/** Where the install option lives when the browser offers no prompt. */
function manualSteps(): string {
  const ua = navigator.userAgent;
  if (/iPhone|iPad|iPod/.test(ua)) return "Tap Share, then “Add to Home Screen”.";
  if (/Firefox/.test(ua)) {
    return /Android/.test(ua)
      ? "Open the ⋮ menu and choose “Add to home screen”."
      : "Firefox on the desktop cannot install web apps; use Chrome or Edge.";
  }
  if (/Android/.test(ua)) return "Open Chrome's ⋮ menu and choose “Add to home screen” → Install.";
  return "Use the install icon at the right end of the address bar, or the browser menu → “Install page as app”.";
}

/**
 * Shown on a remote app's (or a whole device's, with no `pkg`) page opened
 * with `?install=1` ("Install as app"):
 * the browser only offers to install the page it shows, so this page asks
 * for the tap Chrome's install dialog needs, before any stream starts.
 */
export function InstallSheet({ device, pkg, onOpen }: { device: string; pkg?: string; onOpen: () => void }) {
  const [event, setEvent] = useState<BeforeInstallPromptEvent | null>(null);
  const [state, setState] = useState<State>("waiting");
  // A remote app's title is "Label (device)"; a device's is its own name.
  const label = pkg ? document.title.replace(/\s*\([^)]*\)\s*$/, "") || pkg : document.title || device;
  const [icon, setIcon] = useState<IconSettings | null>(null);
  // Whether the installed app streams the device's sound (this browser keeps it).
  const [sound, setSound] = useState(() => effectiveAudio(device, pkg));
  const changeSound = (on: boolean) => {
    saveEffectiveAudio(device, pkg, on);
    setSound(on);
    toast(on ? "The app streams the device's sound" : "The app streams no sound", "ok");
  };
  const [busy, setBusy] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const picker = useRef<HTMLInputElement>(null);
  const preview = iconUrl(device, pkg, icon?.version ?? baseVersion(pkg));

  useEffect(() => {
    let live = true;
    fetch(settingsUrl(device, pkg))
      .then((r) => (r.ok ? (r.json() as Promise<IconSettings>) : Promise.reject(new Error(r.statusText))))
      .then((s) => live && setIcon(s))
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [device, pkg]);

  /** Run one settings request; its answer holds the new settings (and version). */
  const change = (what: string, run: () => Promise<Response>) => {
    setBusy(what);
    void withToast(
      `Saving the icon…`,
      async () => {
        const r = await run();
        if (!r.ok) throw new Error((await r.text()) || r.statusText);
        setIcon((await r.json()) as IconSettings);
      },
      () => ({ ok: true, text: "Icon updated" }),
    ).finally(() => setBusy(null));
  };
  const patch = (body: { badge?: boolean; fit?: IconFit }) =>
    change("settings", () =>
      fetch(settingsUrl(device, pkg), {
        method: "PUT",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
      }),
    );
  const upload = (file: File | undefined) => {
    if (!file) return;
    const why = rejectIcon(file);
    if (why) return void toast(why, "err");
    change("upload", () => fetch(settingsUrl(device, pkg, "/image"), { method: "POST", body: file }));
  };
  const reset = () => change("reset", () => fetch(settingsUrl(device, pkg, "/image"), { method: "DELETE" }));

  useEffect(() => {
    const onPrompt = (e: Event) => {
      e.preventDefault();
      setEvent(e as BeforeInstallPromptEvent);
      setState((s) => (s === "installed" ? s : "ready"));
    };
    const onInstalled = () => setState("installed");
    window.addEventListener("beforeinstallprompt", onPrompt);
    window.addEventListener("appinstalled", onInstalled);
    // Chrome fires the event shortly after load, or not at all (already
    // installed, or a browser without it).
    const timer = window.setTimeout(() => setState((s) => (s === "waiting" ? "manual" : s)), 2500);
    return () => {
      window.removeEventListener("beforeinstallprompt", onPrompt);
      window.removeEventListener("appinstalled", onInstalled);
      window.clearTimeout(timer);
    };
  }, []);

  const install = async () => {
    if (!event) return;
    setState("installing");
    await event.prompt();
    const { outcome } = await event.userChoice;
    setEvent(null);
    setState(outcome === "accepted" ? "installed" : "manual");
  };

  return (
    <div class="install-sheet">
      <div class="install-card">
        <div
          class={dragging ? "install-icon-drop dragging" : "install-icon-drop"}
          onDragOver={(e) => {
            e.preventDefault();
            setDragging(true);
          }}
          onDragLeave={() => setDragging(false)}
          onDrop={(e) => {
            e.preventDefault();
            setDragging(false);
            upload(e.dataTransfer?.files?.[0]);
          }}
        >
          <img class="install-icon" src={preview} alt="" />
        </div>
        <h1>{label}</h1>
        <p class="install-sub">
          {pkg ? `${device} · ${pkg}` : device}
        </p>
        {state === "installed" ? (
          <p class="install-done">Installed. Open it from your home screen or app list.</p>
        ) : (
          <>
            <p class="install-text">
              {pkg
                ? `Install it as an app: it opens straight into ${label} on ${device}, in its own window and with its own icon.`
                : `Install it as an app: it opens straight into the screen of ${label}, in its own window and with its own icon.`}
            </p>
            <button
              class="btn primary install-btn"
              disabled={state !== "ready"}
              onClick={() => void install()}
            >
              <BtnIcon name="download" busy={state === "waiting" || state === "installing"} />
              {state === "waiting" || state === "installing" ? "Preparing…" : "Install"}
            </button>
            {state === "manual" && (
              <p class="install-manual">
                The browser did not offer an install prompt (already installed?). {manualSteps()}
              </p>
            )}
          </>
        )}
        {state !== "installed" && (
          <section class="install-icon-settings" aria-label="Sound">
            <h2>Sound</h2>
            <label class="install-row">
              <span>Stream the device's sound</span>
              <span class="switch">
                <input type="checkbox" checked={sound} onChange={(e) => changeSound(e.currentTarget.checked)} />
                <span class="switch-track" />
              </span>
            </label>
            <p class="install-hint">
              {pkg
                ? "Off: this app never asks the device for audio (no data spent on it). Its Stream settings change it later; the device's other pages keep their own."
                : "Off: the device's page never asks for audio. Its Stream settings change it later."}
            </p>
          </section>
        )}
        {state !== "installed" && (
          <section class="install-icon-settings" aria-label="Icon">
            <h2>Icon</h2>
            <label class="install-row">
              <span>Show adbhub badge</span>
              <span class="switch">
                <input
                  type="checkbox"
                  checked={icon?.badge ?? true}
                  disabled={!icon || busy !== null}
                  onChange={(e) => patch({ badge: e.currentTarget.checked })}
                />
                <span class="switch-track" />
              </span>
            </label>
            {(!pkg || icon?.custom) && (
              <div class="install-row">
                <span>Picture fit</span>
                <div class="segmented">
                  {(["contain", "cover"] as const).map((f) => (
                    <button
                      key={f}
                      class={(icon?.fit ?? "contain") === f ? "seg-btn active" : "seg-btn"}
                      disabled={!icon || busy !== null}
                      onClick={() => icon?.fit !== f && patch({ fit: f })}
                    >
                      {f === "contain" ? "Contain" : "Cover"}
                    </button>
                  ))}
                </div>
              </div>
            )}
            <div class="install-icon-actions">
              <button class="btn" disabled={busy !== null} onClick={() => picker.current?.click()}>
                <BtnIcon name="upload" busy={busy === "upload"} />
                Upload icon…
              </button>
              {icon?.custom && (
                <button class="btn" disabled={busy !== null} onClick={reset}>
                  <BtnIcon name="undo" busy={busy === "reset"} />
                  {pkg ? "Reset to app icon" : "Reset to device photo"}
                </button>
              )}
              <input
                ref={picker}
                type="file"
                accept="image/*"
                hidden
                onChange={(e) => {
                  upload(e.currentTarget.files?.[0]);
                  e.currentTarget.value = "";
                }}
              />
            </div>
            <p class="install-hint">
              Drop an image on the icon above, too (PNG, JPEG, WebP or GIF, up to 2 MB). Installed apps pick up a
              changed icon on their next manifest update; Chrome refreshes on its own schedule, so reinstall the app
              if it does not.
            </p>
          </section>
        )}
        <button class="install-link" onClick={onOpen}>
          <BtnIcon name="external" />
          {state === "installed" ? "Open it here" : "Open without installing"}
        </button>
      </div>
    </div>
  );
}
