import { useEffect, useMemo, useState } from "preact/hooks";
import { settingsCall, settingsUrl } from "./settingsApi";
import { BtnIcon } from "../icons";

type Ns = "system" | "secure" | "global";
const NAMESPACES: Ns[] = ["system", "secure", "global"];
const KEY_RE = /^[A-Za-z0-9_.:-]+$/;
const MAX_SHOWN = 300;

interface Entry {
  key: string;
  value: string;
}

interface Dialog {
  mode: "edit" | "add" | "delete";
  key: string;
  orig: string | null;
  value: string;
  step: "form" | "confirm";
}

interface Props {
  deviceId: string;
}

export function RawSettings({ deviceId }: Props) {
  const [ns, setNs] = useState<Ns>("system");
  const [entries, setEntries] = useState<Entry[]>([]);
  const [filter, setFilter] = useState("");
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [busy, setBusy] = useState(false);
  const [dialogError, setDialogError] = useState<string | null>(null);

  const load = async () => {
    setLoading(true);
    try {
      setEntries(await settingsCall<Entry[]>(settingsUrl(deviceId, ns)));
      setError(null);
    } catch (err) {
      setEntries([]);
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void load();
  }, [deviceId, ns]);

  const shown = useMemo(() => {
    const q = filter.trim().toLowerCase();
    return q
      ? entries.filter((e) => e.key.toLowerCase().includes(q) || e.value.toLowerCase().includes(q))
      : entries;
  }, [entries, filter]);

  const open = (d: Dialog) => {
    setDialogError(null);
    setDialog(d);
  };

  const keyProblem =
    dialog?.mode === "add" && dialog.key !== ""
      ? !KEY_RE.test(dialog.key) || dialog.key.startsWith("-")
        ? "Keys may only contain letters, digits and _ . : -"
        : entries.some((e) => e.key === dialog.key)
          ? "This key exists already; edit it instead"
          : null
      : null;

  const commit = async () => {
    if (!dialog) return;
    setBusy(true);
    setDialogError(null);
    try {
      const url = settingsUrl(deviceId, `${ns}/${encodeURIComponent(dialog.key)}`);
      if (dialog.mode === "delete") {
        await settingsCall(url, "DELETE");
      } else {
        await settingsCall(url, "PUT", { value: dialog.value });
      }
      setDialog(null);
      await load();
    } catch (err) {
      setDialogError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const verb = dialog?.mode === "delete" ? "Delete" : dialog?.mode === "add" ? "Add" : "Change";

  return (
    <div class="settings-section">
      <div class="modal-msg settings-warn">
        These are the raw Android settings tables. A wrong value can break the device (boot loops, lost
        connectivity, an unusable screen). Change only what you understand.
      </div>
      <div class="segmented settings-ns" role="tablist">
        {NAMESPACES.map((n) => (
          <button key={n} class={ns === n ? "seg-btn active" : "seg-btn"} onClick={() => setNs(n)}>
            <span>{n}</span>
          </button>
        ))}
      </div>
      <div class="settings-toolbar">
        <input
          class="search-input"
          placeholder="Filter keys and values"
          value={filter}
          onInput={(e) => setFilter(e.currentTarget.value)}
        />
        <button class="btn" disabled={loading} onClick={() => void load()}>
          <BtnIcon name="rotate" busy={loading} />
          Refresh
        </button>
        <button class="btn primary" onClick={() => open({ mode: "add", key: "", orig: null, value: "", step: "form" })}>
          <BtnIcon name="plus" />
          Add
        </button>
      </div>
      {error && <div class="modal-msg err">{error}</div>}
      {loading && <div class="modal-msg">Loading…</div>}
      {!loading && !error && (
        <div class="apps-count">
          {shown.length} of {entries.length} keys in {ns}
        </div>
      )}
      <div class="settings-card raw-list">
        {shown.slice(0, MAX_SHOWN).map((e) => (
          <div key={e.key} class="raw-row">
            <div class="raw-text">
              <div class="raw-key">{e.key}</div>
              <div class="raw-val" title={e.value}>
                {e.value === "" ? <em>empty</em> : e.value}
              </div>
            </div>
            <div class="raw-actions">
              <button
                class="btn"
                onClick={() => open({ mode: "edit", key: e.key, orig: e.value, value: e.value, step: "form" })}
              >
                <BtnIcon name="pencil" />
                Edit
              </button>
              <button
                class="btn danger"
                onClick={() => open({ mode: "delete", key: e.key, orig: e.value, value: "", step: "confirm" })}
              >
                <BtnIcon name="trash" />
                Delete
              </button>
            </div>
          </div>
        ))}
        {shown.length > MAX_SHOWN && (
          <div class="raw-more">{shown.length - MAX_SHOWN} more, refine the filter to see them</div>
        )}
      </div>

      {dialog && (
        <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && !busy && setDialog(null)}>
          <div class="modal-card settings-dialog">
            <div class="modal-header">
              <h2>
                {dialog.step === "confirm" ? `${verb} setting?` : dialog.mode === "add" ? "Add setting" : "Edit setting"}
              </h2>
              <button class="btn icon-only" title="Close" disabled={busy} onClick={() => setDialog(null)}>
                <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M18 6 6 18M6 6l12 12" /></svg>
              </button>
            </div>
            {dialog.step === "form" ? (
              <div class="modal-form">
                <label class="field">
                  Key ({ns})
                  <input
                    class="search-input"
                    value={dialog.key}
                    readOnly={dialog.mode !== "add"}
                    placeholder="my_setting_key"
                    autocapitalize="off"
                    autocorrect="off"
                    spellcheck={false}
                    onInput={(e) => setDialog({ ...dialog, key: e.currentTarget.value })}
                  />
                </label>
                {keyProblem && <div class="modal-msg err">{keyProblem}</div>}
                <label class="field">
                  Value
                  <textarea
                    class="search-input settings-textarea"
                    rows={4}
                    value={dialog.value}
                    spellcheck={false}
                    onInput={(e) => setDialog({ ...dialog, value: e.currentTarget.value })}
                  />
                </label>
                <div class="notify-actions">
                  <button class="btn" onClick={() => setDialog(null)}>
                    <BtnIcon name="x" />
                    Cancel
                  </button>
                  <button
                    class="btn primary"
                    disabled={dialog.key === "" || !!keyProblem || (dialog.mode === "edit" && dialog.value === dialog.orig)}
                    onClick={() => setDialog({ ...dialog, step: "confirm" })}
                  >
                    <BtnIcon name="eye" />
                    Review
                  </button>
                </div>
              </div>
            ) : (
              <div class="modal-form">
                <div class="modal-msg settings-warn">
                  {dialog.mode === "delete"
                    ? "Deleting a key can make the device or an app misbehave until it is set again."
                    : "A wrong value can break the device."}
                </div>
                <div class="confirm-diff">
                  <div class="raw-key">
                    {ns} / {dialog.key}
                  </div>
                  {dialog.mode !== "add" && (
                    <div class="diff-old">
                      <span>was</span> {dialog.orig === "" ? <em>empty</em> : dialog.orig}
                    </div>
                  )}
                  {dialog.mode !== "delete" && (
                    <div class="diff-new">
                      <span>new</span> {dialog.value === "" ? <em>empty</em> : dialog.value}
                    </div>
                  )}
                </div>
                {dialogError && <div class="modal-msg err">{dialogError}</div>}
                <div class="notify-actions">
                  <button
                    class="btn"
                    disabled={busy}
                    onClick={() => (dialog.mode === "delete" ? setDialog(null) : setDialog({ ...dialog, step: "form" }))}
                  >
                    <BtnIcon name={dialog.mode === "delete" ? "x" : "arrowLeft"} />
                    {dialog.mode === "delete" ? "Cancel" : "Back"}
                  </button>
                  <button class={dialog.mode === "delete" ? "btn danger" : "btn primary"} disabled={busy} onClick={() => void commit()}>
                    <BtnIcon name={dialog.mode === "delete" ? "trash" : "check"} busy={busy} />
                    {busy ? "Working…" : verb}
                  </button>
                </div>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
