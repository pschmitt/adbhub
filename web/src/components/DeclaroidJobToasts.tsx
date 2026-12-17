import { createPortal } from "preact/compat";
import { useEffect, useState } from "preact/hooks";
import {
  type DeclaroidJob,
  dismissDeclaroidJob,
  isDeclaroidDismissed,
  jobFailed,
  jobProgress,
  useDeclaroidJobs,
} from "../declaroidJobs";
import { portalRoot } from "../portal";
import { toastRoomRef } from "../toast";
import "./AppAdmin.css";
import { BtnIcon } from "../icons";

const PART_WORDS: Record<string, string> = {
  install: "Installing",
  update: "Updating",
  remove: "Removing",
  enforce: "Removing",
};

/** What the run does, in a word. */
function doing(j: DeclaroidJob): string {
  const only = j.spec.only;
  return only.length === 1 ? (PART_WORDS[only[0]] ?? "Applying") : "Applying";
}

function shortReason(text: string): string {
  const line = (text.split("\n").find((l) => l.trim()) ?? "failed").trim();
  return line.length > 90 ? `${line.slice(0, 89)}...` : line;
}

interface Props {
  deviceLabel: (device: string) => string;
  /** The device whose declaroid panel is open: it shows its own run, no toast. */
  shownDevice: string | null;
  onOpen: (job: DeclaroidJob) => void;
}

/** Progress and outcome of declaroid runs whose panel is not open. */
export function DeclaroidJobToasts({ deviceLabel, shownDevice, onOpen }: Props) {
  const jobs = useDeclaroidJobs();
  const [open, setOpen] = useState<string | null>(null);
  const visible = jobs.filter((j) => j.device !== shownDevice && (!j.done || !isDeclaroidDismissed(j.id)));

  // A fully successful run's toast goes by itself.
  const okIds = visible.filter((j) => j.done && j.ok).map((j) => j.id).join(",");
  useEffect(() => {
    if (!okIds) return;
    const timers = okIds.split(",").map((id) => window.setTimeout(() => dismissDeclaroidJob(id), 3500));
    return () => timers.forEach((t) => window.clearTimeout(t));
  }, [okIds]);

  if (visible.length === 0) return null;
  return createPortal(
    <div class="job-toasts" role="status" aria-live="polite" ref={toastRoomRef("declaroid")}>
      {visible.map((j) => {
        const n = j.items.length;
        const failed = jobFailed(j);
        const ok = j.done && j.ok && failed.length === 0;
        const where = deviceLabel(j.device);
        const what = n === 1 ? j.items[0].label : n > 1 ? `${n} apps` : "the config";
        return (
          <div key={j.id} class={`job-toast ${j.done ? (ok ? "ok" : "err") : "running"}`}>
            <div class="job-toast-row">
              {!j.done && <span class="admin-status spinner small" />}
              {ok && (
                <svg class="admin-status ok" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12.5l4.5 4.5L19 7.5" /></svg>
              )}
              {j.done && !ok && (
                <svg class="admin-status err" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><path d="M6 6l12 12M18 6L6 18" /></svg>
              )}
              <span class="job-toast-text">
                {!j.done
                  ? `${doing(j)} ${what} on ${where}...${n > 0 ? ` ${jobProgress(j)}/${n}` : ""}`
                  : ok
                    ? `Declaroid: ${what} applied on ${where}`
                    : failed.length > 0
                      ? `Declaroid: ${n - failed.length} of ${n} succeeded on ${where}`
                      : `Declaroid failed on ${where}`}
              </span>
              {failed.length > 0 && (
                <button class="job-toast-btn" onClick={() => setOpen(open === j.id ? null : j.id)}>
                  <BtnIcon name={open === j.id ? "chevronUp" : "info"} />
                  {open === j.id ? "Hide" : "Failures"}
                </button>
              )}
              <button class="job-toast-btn" onClick={() => onOpen(j)}><BtnIcon name="info" />Details</button>
              {j.done && (
                <button class="job-toast-btn" aria-label="Dismiss" onClick={() => dismissDeclaroidJob(j.id)}>
                  <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18" /></svg>
                </button>
              )}
            </div>
            {open === j.id && failed.length > 0 && (
              <ul class="job-toast-fails">
                {failed.map((i) => (
                  <li key={i.package}>
                    <strong>{i.label}</strong>: {shortReason(i.error)}
                  </li>
                ))}
              </ul>
            )}
          </div>
        );
      })}
    </div>,
    portalRoot(),
  );
}
