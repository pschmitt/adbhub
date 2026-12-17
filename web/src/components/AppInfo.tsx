import { appIconUrl } from "../appsLive";
import { createPortal } from "preact/compat";
import { useEffect, useState } from "preact/hooks";
import { CopyButton } from "./DeviceInfo";
import { portalRoot } from "../portal";
import { BtnIcon } from "../icons";

interface Permission {
  name: string;
  granted: boolean | null;
  runtime: boolean;
}

export interface Details {
  package: string;
  version_name: string | null;
  version_code: string | null;
  min_sdk: number | null;
  target_sdk: number | null;
  first_install: string | null;
  last_update: string | null;
  installer: string | null;
  uid: number | null;
  code_path: string | null;
  data_dir: string | null;
  abi: string | null;
  splits: string[];
  system: boolean;
  updated_system: boolean;
  installed: boolean;
  enabled: string | null;
  stopped: boolean;
  suspended: boolean;
  hidden: boolean;
  apk_bytes: number | null;
  data_bytes: number | null;
  cache_bytes: number | null;
  external_bytes: number | null;
  permissions: Permission[];
}

const SVG = {
  width: 16,
  height: 16,
  viewBox: "0 0 24 24",
  fill: "none",
  stroke: "currentColor",
  "stroke-width": 2,
  "stroke-linecap": "round",
  "stroke-linejoin": "round",
} as const;

export const INSTALLERS: Record<string, string> = {
  "com.android.vending": "Google Play",
  "org.fdroid.fdroid": "F-Droid",
  "org.fdroid.basic": "F-Droid",
  "com.looker.droidify": "Droid-ify",
  "com.machiav3lli.fdroid": "Neo Store",
  "dev.imranr.obtainium": "Obtainium",
  "com.aurora.store": "Aurora Store",
  "com.google.android.packageinstaller": "Package installer",
  "com.android.packageinstaller": "Package installer",
  "com.android.shell": "adb",
};

const ENABLED: Record<string, string> = {
  default: "Enabled",
  enabled: "Enabled",
  disabled: "Disabled",
  disabled_user: "Disabled by the user",
  disabled_until_used: "Disabled until used",
};

/** Android SDK level to version name, for the common ones. */
const ANDROID: Record<number, string> = {
  21: "5.0", 22: "5.1", 23: "6", 24: "7.0", 25: "7.1", 26: "8.0", 27: "8.1", 28: "9", 29: "10",
  30: "11", 31: "12", 32: "12L", 33: "13", 34: "14", 35: "15", 36: "16", 37: "17",
};

const sdk = (n: number | null) => (n == null ? undefined : `${n}${ANDROID[n] ? ` (Android ${ANDROID[n]})` : ""}`);

function size(b: number | null): string | undefined {
  if (b == null) return undefined;
  const u = ["B", "KB", "MB", "GB"];
  let v = b;
  let i = 0;
  while (v >= 1024 && i < u.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v < 10 && i > 0 ? v.toFixed(1) : Math.round(v)} ${u[i]}`;
}

const short = (perm: string) => perm.replace(/^android\.permission\./, "");

function Row({ label, value, note, copy }: { label: string; value?: string; note?: string; copy?: boolean }) {
  return (
    <div class="info-row">
      <span class="info-label">{label}</span>
      {value ? (
        <>
          <span class="info-value">{value}</span>
          {copy && <CopyButton value={value} />}
        </>
      ) : (
        <span class="info-value info-na">{note ?? "—"}</span>
      )}
    </div>
  );
}

/** Android's "App info" page, read from the device and shown here. */
export function AppInfoDialog({
  deviceId,
  app,
  onClose,
  onOpen,
  onOpenOnDevice,
}: {
  deviceId: string;
  app: { package: string; label: string };
  onClose: () => void;
  onOpen: () => void;
  onOpenOnDevice: () => void;
}) {
  const [info, setInfo] = useState<Details | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [allPerms, setAllPerms] = useState(false);

  const load = async () => {
    setLoading(true);
    setError(null);
    try {
      const res = await fetch(
        `/api/devices/${encodeURIComponent(deviceId)}/apps/${encodeURIComponent(app.package)}/details`,
      );
      const data = await res.json().catch(() => ({}));
      if (!res.ok) throw new Error(data.error || `HTTP ${res.status}`);
      setInfo(data as Details);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void load();
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [deviceId, app.package]);

  const runtime = info?.permissions.filter((p) => p.runtime) ?? [];
  const other = info?.permissions.filter((p) => !p.runtime) ?? [];
  const state = info
    ? [
        !info.installed && "Not installed for this user",
        info.enabled && ENABLED[info.enabled],
        info.stopped && "Stopped",
        info.suspended && "Suspended",
        info.hidden && "Hidden",
      ]
        .filter(Boolean)
        .join(" · ")
    : "";
  const rooted = info && info.data_bytes != null;

  return createPortal(
    <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && onClose()}>
      <div class="modal-card info-card" role="dialog" aria-label={`App info: ${app.label}`}>
        <div class="modal-header">
          <div class="info-head">
            <img
              class="appinfo-icon"
              src={appIconUrl(deviceId, app.package)}
              alt=""
            />
            <div class="appinfo-title">
              <h2>{app.label}</h2>
              <span class="appinfo-sub">
                {info?.version_name ? `${info.version_name} · ` : ""}
                {app.package}
              </span>
            </div>
          </div>
          <div class="info-head-actions">
            <button class="btn icon-only" title="Refresh" aria-label="Refresh" disabled={loading} onClick={() => void load()}>
              <svg {...SVG} class={loading ? "spin" : undefined}>
                <path d="M3 12a9 9 0 0 1 15-6.7L21 8M21 3v5h-5M21 12a9 9 0 0 1-15 6.7L3 16M3 21v-5h5" />
              </svg>
            </button>
            <button class="btn icon-only" title="Close" aria-label="Close" onClick={onClose}>
              <svg {...SVG}>
                <path d="M18 6 6 18M6 6l12 12" />
              </svg>
            </button>
          </div>
        </div>
        <div class="info-body">
          {error && <div class="modal-msg">Could not read the app info: {error}</div>}
          {!info && loading && <div class="modal-msg">Loading…</div>}
          {info && (
            <>
              <div class="info-section">
                <h3>App</h3>
                <Row label="Version" value={info.version_name ?? undefined} copy />
                <Row label="Version code" value={info.version_code ?? undefined} />
                <Row label="State" value={state || undefined} />
                <Row
                  label="Type"
                  value={info.system ? (info.updated_system ? "System app (updated)" : "System app") : "User app"}
                />
                <Row label="Target SDK" value={sdk(info.target_sdk)} />
                <Row label="Min SDK" value={sdk(info.min_sdk)} />
                <Row label="ABI" value={info.abi ?? undefined} note="No native code" />
              </div>
              <div class="info-section">
                <h3>Install</h3>
                <Row
                  label="Installed by"
                  value={info.installer ? (INSTALLERS[info.installer] ?? info.installer) : undefined}
                  note="Unknown (preinstalled or sideloaded)"
                />
                <Row label="First installed" value={info.first_install ?? undefined} />
                <Row label="Last updated" value={info.last_update ?? undefined} />
                <Row label="Split APKs" value={info.splits.length ? info.splits.join(", ") : undefined} note="None" />
              </div>
              <div class="info-section">
                <h3>Storage</h3>
                <Row label="App" value={size(info.apk_bytes)} />
                <Row label="Data" value={size(info.data_bytes)} note="Needs root" />
                <Row label="Cache" value={size(info.cache_bytes)} note={rooted ? "None" : "Needs root"} />
                <Row label="Android/data" value={size(info.external_bytes)} note={rooted ? "None" : "Needs root"} />
                <Row label="Code path" value={info.code_path ?? undefined} copy />
                <Row label="Data folder" value={info.data_dir ?? undefined} copy />
                <Row label="UID" value={info.uid != null ? String(info.uid) : undefined} />
              </div>
              <div class="info-section">
                <h3>
                  Permissions
                  {runtime.length > 0 && (
                    <span class="appinfo-count">
                      {runtime.filter((p) => p.granted).length}/{runtime.length} allowed
                    </span>
                  )}
                </h3>
                {runtime.length === 0 && <div class="info-row info-na">No permissions that need the user's consent.</div>}
                {runtime.map((p) => (
                  <div class="info-row" key={p.name} title={p.name}>
                    <span class="info-label">{short(p.name)}</span>
                    <span class={p.granted ? "appinfo-perm on" : "appinfo-perm"}>{p.granted ? "Allowed" : "Not allowed"}</span>
                  </div>
                ))}
                {other.length > 0 && (
                  <button class="btn appinfo-more" onClick={() => setAllPerms(!allPerms)}>
                    <BtnIcon name={allPerms ? "chevronUp" : "chevronDown"} />
                    {allPerms ? "Hide" : "Show"} {other.length} other permission{other.length === 1 ? "" : "s"}
                  </button>
                )}
                {allPerms &&
                  other.map((p) => (
                    <div class="info-row" key={p.name} title={p.name}>
                      <span class="info-label">{short(p.name)}</span>
                      <span class={p.granted ? "appinfo-perm on" : "appinfo-perm"}>
                        {p.granted == null ? "Requested" : p.granted ? "Granted" : "Not granted"}
                      </span>
                    </div>
                  ))}
              </div>
            </>
          )}
        </div>
        <div class="modal-actions appinfo-actions">
          <button class="btn" onClick={onOpenOnDevice} title="Open Android's App info page on the device">
            <svg {...SVG}>
              <rect x="7" y="2" width="10" height="20" rx="2" />
              <path d="M11 18h2" />
            </svg>
            Show on device
          </button>
          <button class="btn primary" onClick={onOpen}>
            <svg {...SVG}>
              <path d="M14 3h7v7M21 3l-9 9M19 14v5a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h5" />
            </svg>
            Open app
          </button>
        </div>
      </div>
    </div>,
    portalRoot(),
  );
}
