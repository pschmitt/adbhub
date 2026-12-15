import type { ComponentChildren } from "preact";
import { useEffect, useState } from "preact/hooks";

interface InfoField {
  key: string;
  label: string;
  value?: string;
  note?: string;
}

interface InfoSection {
  id: string;
  title: string;
  fields: InfoField[];
}

interface Info {
  sections: InfoSection[];
  error?: string | null;
}

interface Props {
  deviceId: string;
  deviceLabel: string;
  avatar: ComponentChildren;
  onClose: () => void;
}

const SVG = {
  width: 14,
  height: 14,
  viewBox: "0 0 24 24",
  fill: "none",
  stroke: "currentColor",
  "stroke-width": 2,
  "stroke-linecap": "round" as const,
  "stroke-linejoin": "round" as const,
};

async function copyText(text: string) {
  try {
    await navigator.clipboard.writeText(text);
    return;
  } catch {
    // Not a secure context: fall back to a hidden textarea.
  }
  const ta = document.createElement("textarea");
  ta.value = text;
  ta.style.position = "fixed";
  ta.style.opacity = "0";
  document.body.appendChild(ta);
  ta.select();
  document.execCommand("copy");
  ta.remove();
}

export function CopyButton({ value }: { value: string }) {
  const [done, setDone] = useState(false);
  return (
    <button
      class="btn icon-only info-copy"
      title="Copy"
      aria-label="Copy"
      onClick={() => {
        void copyText(value).then(() => {
          setDone(true);
          setTimeout(() => setDone(false), 1200);
        });
      }}
    >
      {done ? (
        <svg {...SVG}><path d="M20 6 9 17l-5-5" /></svg>
      ) : (
        <svg {...SVG}>
          <rect x="9" y="9" width="12" height="12" rx="2" />
          <path d="M5 15V5a2 2 0 0 1 2-2h10" />
        </svg>
      )}
    </button>
  );
}

export function DeviceInfo({ deviceId, deviceLabel, avatar, onClose }: Props) {
  const [info, setInfo] = useState<Info | null>(null);
  const [loading, setLoading] = useState(true);
  const [failure, setFailure] = useState<string | null>(null);

  const load = async () => {
    setLoading(true);
    setFailure(null);
    try {
      const res = await fetch(`/api/devices/${encodeURIComponent(deviceId)}/info`);
      const data = await res.json();
      if (!res.ok) throw new Error(data.error || `HTTP ${res.status}`);
      setInfo(data as Info);
    } catch (err) {
      setFailure(String(err));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void load();
  }, [deviceId]);

  return (
    <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && onClose()}>
      <div class="modal-card info-card">
        <div class="modal-header">
          <div class="info-head">
            {avatar}
            <h2>{deviceLabel}</h2>
          </div>
          <div class="info-head-actions">
            <button class="btn icon-only" title="Refresh" aria-label="Refresh" disabled={loading} onClick={() => void load()}>
              <svg {...SVG} class={loading ? "spin" : undefined}>
                <path d="M3 12a9 9 0 0 1 15-6.7L21 8M21 3v5h-5M21 12a9 9 0 0 1-15 6.7L3 16M3 21v-5h5" />
              </svg>
            </button>
            <button class="btn icon-only" title="Close" aria-label="Close" onClick={onClose}>
              <svg {...SVG}><path d="M18 6 6 18M6 6l12 12" /></svg>
            </button>
          </div>
        </div>
        <div class="info-body">
          {failure && <div class="modal-msg">{failure}</div>}
          {!info && loading && <div class="modal-msg">Loading…</div>}
          {info?.error && <div class="modal-msg">Device did not answer: {info.error}</div>}
          {info?.sections
            .filter((s) => s.fields.length > 0)
            .map((s) => (
              <div class="info-section" key={s.id}>
                <h3>{s.title}</h3>
                {s.fields.map((f, i) => (
                  <div class="info-row" key={`${f.key}-${i}`}>
                    <span class="info-label">{f.label}</span>
                    {f.value ? (
                      <>
                        <span class="info-value">{f.value}</span>
                        <CopyButton value={f.value} />
                      </>
                    ) : (
                      <span class="info-value info-na">{f.note}</span>
                    )}
                    {f.value && f.note && <span class="info-note">{f.note}</span>}
                  </div>
                ))}
              </div>
            ))}
        </div>
      </div>
    </div>
  );
}
