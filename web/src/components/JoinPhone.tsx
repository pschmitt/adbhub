import { useEffect, useState } from "preact/hooks";
import { BtnIcon } from "../icons";
import { renderQrSvg } from "../qr";
import { toast, withToast } from "../toast";
import "./JoinPhone.css";

/** A phone that joined with the helper app (`GET /api/joins`). */
export interface Joined {
  id: string;
  name: string;
  model: string;
  device: string | null;
  joined: number;
  last_seen: number | null;
  connected: boolean;
  serial: string | null;
}

interface Code {
  code: string;
  url: string;
  expires_in: number;
}

const POLL_MS = 3000;

const errorOf = async (res: Response) => {
  const data = (await res.json().catch(() => ({}))) as { error?: string };
  return data.error || `HTTP ${res.status}`;
};

/** "9:05" */
export function countdown(seconds: number): string {
  const s = Math.max(0, Math.round(seconds));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

/** The QR code of `url`; null when the hub's address is too long for one. */
function qrOf(url: string): string | null {
  try {
    return renderQrSvg(url);
  } catch {
    return null;
  }
}

/** What the list says under a phone's name. */
export function joinedDetail(j: Joined, ago: (unix: number) => string): string {
  const state = j.connected ? "connected" : j.last_seen ? `last seen ${ago(j.last_seen)}` : "never connected";
  return [j.model && j.model !== j.name ? j.model : null, j.device ? `is ${j.device}` : null, state]
    .filter(Boolean)
    .join(" · ");
}

/** Join a phone with the helper app: a one-time QR code, and the phones that joined. */
export function JoinPhone({ ago }: { ago: (unix: number) => string }) {
  const [phones, setPhones] = useState<Joined[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [devices, setDevices] = useState<string[]>([]);
  const [device, setDevice] = useState("");
  const [code, setCode] = useState<(Code & { until: number; before: string[] }) | null>(null);
  const [now, setNow] = useState(Date.now());
  const [busy, setBusy] = useState(false);
  const [removing, setRemoving] = useState<string | null>(null);

  const load = async () => {
    try {
      const res = await fetch("/api/joins");
      if (!res.ok) throw new Error(await errorOf(res));
      setPhones((await res.json()) as Joined[]);
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  useEffect(() => {
    void load();
    void fetch("/api/devices")
      .then((r) => (r.ok ? r.json() : []))
      .then((all: { id: string; configured: boolean }[]) => setDevices(all.filter((d) => d.configured).map((d) => d.id)))
      .catch(() => undefined);
    const timer = window.setInterval(() => void load(), POLL_MS);
    return () => window.clearInterval(timer);
  }, []);

  useEffect(() => {
    if (!code) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [code?.code]);

  // The phone that used the code: its entry is new.
  useEffect(() => {
    if (!code || !phones) return;
    const fresh = phones.find((p) => !code.before.includes(p.id));
    if (fresh) {
      setCode(null);
      toast(`${fresh.name} joined`, "ok");
    }
  }, [phones, code]);

  const create = async () => {
    setBusy(true);
    try {
      const res = await fetch("/api/joins/codes", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ device: device || null }),
      });
      if (!res.ok) throw new Error(await errorOf(res));
      const c = (await res.json()) as Code;
      setNow(Date.now());
      setCode({ ...c, until: Date.now() + c.expires_in * 1000, before: (phones ?? []).map((p) => p.id) });
    } catch (err) {
      toast(`No join code: ${err instanceof Error ? err.message : String(err)}`, "err");
    } finally {
      setBusy(false);
    }
  };

  const remove = async (p: Joined) => {
    setRemoving(null);
    await withToast(
      `Removing ${p.name}…`,
      async () => {
        const res = await fetch(`/api/joins/${encodeURIComponent(p.id)}`, { method: "DELETE" });
        if (!res.ok) throw new Error(await errorOf(res));
      },
      () => ({ ok: true, text: `${p.name} can no longer connect` }),
    );
    await load();
  };

  const copy = async (url: string) => {
    try {
      await navigator.clipboard.writeText(url);
      toast("Copied the join link", "ok");
    } catch {
      toast("Cannot copy here", "err");
    }
  };

  const qr = code ? qrOf(code.url) : null;
  const left = code ? (code.until - now) / 1000 : 0;

  return (
    <div class="join-phone">
      <p class="scan-meta">
        Scan a one-time code with the phone. It installs the helper app, which keeps the phone connected from any network.
      </p>
      {code && left > 0 ? (
        <div class="join-code">
          {qr && <div class="qr-box" role="img" aria-label="Join QR code" dangerouslySetInnerHTML={{ __html: qr }} />}
          <div class="join-steps">
            <strong>{qr ? "Scan this with the phone's camera" : "Open the link on the phone"}</strong>
            <span>
              Or type into the helper: hub <code>{new URL(code.url).host}</code>, code <code>{code.code}</code>
            </span>
            <span class="scan-meta">Works once, for {countdown(left)} more</span>
            <div class="join-actions">
              <button class="btn" onClick={() => void copy(code.url)}>
                <BtnIcon name="link" />
                Copy link
              </button>
              <button class="btn" onClick={() => setCode(null)}>
                Close
              </button>
            </div>
          </div>
        </div>
      ) : (
        <div class="join-new">
          <label class="field">
            <span>This phone is</span>
            <select class="search-input" value={device} onChange={(e) => setDevice(e.currentTarget.value)}>
              <option value="">a new device</option>
              {devices.map((d) => (
                <option key={d} value={d}>
                  {d}
                </option>
              ))}
            </select>
          </label>
          <button class="btn primary" disabled={busy} onClick={() => void create()}>
            <BtnIcon name="qr" busy={busy} />
            {code ? "New QR code" : "Show QR code"}
          </button>
        </div>
      )}
      {error && <div class="modal-msg err">{error}</div>}
      {phones && phones.length > 0 && (
        <ul class="join-list" aria-label="Joined phones">
          {phones.map((p) => (
            <li key={p.id}>
              <span class={p.connected ? "join-dot on" : "join-dot"} aria-hidden="true" />
              <span class="join-name">
                {p.name}
                <span class="scan-meta">{joinedDetail(p, ago)}</span>
              </span>
              {removing === p.id ? (
                <>
                  <button class="btn danger" onClick={() => void remove(p)}>
                    Remove
                  </button>
                  <button class="btn" onClick={() => setRemoving(null)}>
                    Keep
                  </button>
                </>
              ) : (
                <button class="btn" onClick={() => setRemoving(p.id)}>
                  Remove…
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
