import { useEffect, useState } from "preact/hooks";

/** An admin action running (or recently finished) on the hub. */
export interface AppJobItem {
  package: string;
  state: "pending" | "running" | "done";
  ok: boolean;
  /** Was already in the wanted state; counts as done. */
  already?: boolean;
  output: string;
}

export interface AppJob {
  id: string;
  device: string;
  action: string;
  items: AppJobItem[];
  done: boolean;
  started: number;
}

const jobs = new Map<string, AppJob>();
/** Jobs whose end was shown (or that ended before this page opened). */
const handled = new Set<string>();
/** Jobs the user dismissed from the progress toast. */
const dismissed = new Set<string>();
const listeners = new Set<() => void>();
let timer: number | undefined;

const notify = () => {
  for (const l of [...listeners]) l();
  schedulePoll();
};

export const jobProgress = (j: AppJob) => j.items.filter((i) => i.state === "done").length;
export const jobOk = (j: AppJob) => j.items.every((i) => i.ok);

/** The hub pushes every change of a job; the last state wins. */
export function upsertJob(job: AppJob) {
  jobs.set(job.id, job);
  notify();
}

/** The jobs the hub knows on connect. Finished ones are old news. */
export function initJobs(list: AppJob[]) {
  for (const j of list) {
    if (j.done && !jobs.has(j.id)) {
      handled.add(j.id);
      dismissed.add(j.id);
    }
    jobs.set(j.id, j);
  }
  notify();
}

export function dismissJob(id: string) {
  dismissed.add(id);
  notify();
}

export const isDismissed = (id: string) => dismissed.has(id);

/** Finished jobs of `device` whose end was not processed yet; marks them processed. */
export function takeFinished(device: string, except: string | null): AppJob[] {
  const out = [...jobs.values()].filter(
    (j) => j.done && j.device === device && j.id !== except && !handled.has(j.id),
  );
  for (const j of out) handled.add(j.id);
  return out;
}

/** Marks the end of `id` as processed (its dialog showed it). */
export function markHandled(id: string) {
  handled.add(id);
}

/** Polls running jobs: the fallback when the event stream is down. */
function schedulePoll() {
  if (typeof window === "undefined") return;
  const running = [...jobs.values()].some((j) => !j.done);
  if (running && timer === undefined) {
    timer = window.setInterval(async () => {
      for (const j of [...jobs.values()].filter((j) => !j.done)) {
        try {
          const res = await fetch(`/api/apps/jobs/${encodeURIComponent(j.id)}`);
          if (res.status === 404) {
            jobs.delete(j.id);
          } else if (res.ok) {
            jobs.set(j.id, (await res.json()) as AppJob);
          }
        } catch {
          // The hub is away for a moment: try again.
        }
      }
      for (const l of [...listeners]) l();
      if (![...jobs.values()].some((j) => !j.done)) {
        window.clearInterval(timer);
        timer = undefined;
      }
    }, 1500);
  }
}

/** Starts an action on the hub and returns its job at once. */
export async function submitJob(device: string, action: string, packages: string[]): Promise<AppJob> {
  const res = await fetch(`/api/devices/${encodeURIComponent(device)}/apps/actions`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ action, packages }),
  });
  const body = await res.json();
  if (!res.ok) throw new Error(body?.error ?? `HTTP ${res.status}`);
  const job = body as AppJob;
  // A deduplicated request returns the running job: show it again.
  dismissed.delete(job.id);
  upsertJob(job);
  return job;
}

export function useJobs(): AppJob[] {
  const [, setTick] = useState(0);
  useEffect(() => {
    const l = () => setTick((n) => n + 1);
    listeners.add(l);
    return () => {
      listeners.delete(l);
    };
  }, []);
  return [...jobs.values()];
}
