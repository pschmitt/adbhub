import { useEffect, useState } from "preact/hooks";

/** Where a package is in a declaroid run. */
export type StepState = "waiting" | "running" | "ok" | "error";

export interface DeclaroidJobItem {
  package: string;
  label: string;
  phase: string;
  state: StepState;
  /** Why it failed. */
  error: string;
}

/** A declaroid apply running (or recently finished) on the hub. */
export interface DeclaroidJob {
  id: string;
  device: string;
  spec: { only: string[]; packages: string[]; enforce_only: string[] };
  items: DeclaroidJobItem[];
  done: boolean;
  ok: boolean;
  started: number;
}

const jobs = new Map<string, DeclaroidJob>();
/** Jobs the user dismissed from the toast (or that ended before this page opened). */
const dismissed = new Set<string>();
const listeners = new Set<() => void>();
let timer: number | undefined;

const notify = () => {
  for (const l of [...listeners]) l();
  schedulePoll();
};

export const jobProgress = (j: DeclaroidJob) =>
  j.items.filter((i) => i.state === "ok" || i.state === "error").length;
export const jobFailed = (j: DeclaroidJob) => j.items.filter((i) => i.state === "error");

/** The hub pushes every change of a job; the last state wins. */
export function upsertDeclaroidJob(job: DeclaroidJob) {
  jobs.set(job.id, job);
  notify();
}

/** The jobs the hub knows on connect. Finished ones are old news. */
export function initDeclaroidJobs(list: DeclaroidJob[]) {
  for (const j of list) {
    if (j.done && !jobs.has(j.id)) dismissed.add(j.id);
    jobs.set(j.id, j);
  }
  notify();
}

export function dismissDeclaroidJob(id: string) {
  dismissed.add(id);
  notify();
}

export const isDeclaroidDismissed = (id: string) => dismissed.has(id);

/** What a running job would still do to `pkg`, for the per-row status. */
export function runningItem(device: string, pkg: string): DeclaroidJobItem | undefined {
  const j = runningJob(device);
  return j?.items.find((i) => i.package === pkg);
}

/** The action a job item belongs to in the plan's sections. */
export function itemAction(job: DeclaroidJob, item: DeclaroidJobItem): "install" | "remove" | "extra" {
  const phase = item.phase || (job.spec.only.includes("enforce") ? "enforce" : job.spec.only.includes("remove") ? "uninstall" : "install");
  return phase === "enforce" ? "extra" : phase === "uninstall" ? "remove" : "install";
}

/** What the panel shows for a device with a run going and no plan yet: the run's own items. */
export function jobRows(job: DeclaroidJob): { package: string; label: string; action: "install" | "remove" | "extra" }[] {
  return job.items.map((i) => ({ package: i.package, label: i.label, action: itemAction(job, i) }));
}

/** The jobs of one device the hub knows (the panel asks first, before the event stream has said anything). */
export async function loadDeviceJobs(device: string): Promise<DeclaroidJob[]> {
  try {
    const res = await fetch(`/api/devices/${encodeURIComponent(device)}/declaroid/jobs`);
    if (!res.ok) return [];
    const list = (await res.json()) as DeclaroidJob[];
    for (const j of list) upsertDeclaroidJob(j);
    return list;
  } catch {
    return [];
  }
}

/** The run going on a device, if any. */
export function runningJob(device: string): DeclaroidJob | undefined {
  return [...jobs.values()].find((j) => j.device === device && !j.done);
}

/** The newest run of a device, finished or not. */
export function latestJob(device: string): DeclaroidJob | undefined {
  return [...jobs.values()]
    .filter((j) => j.device === device)
    .sort((a, b) => b.started - a.started)[0];
}

/** Polls running jobs: the fallback when the event stream is down. */
function schedulePoll() {
  if (typeof window === "undefined") return;
  const running = [...jobs.values()].some((j) => !j.done);
  if (running && timer === undefined) {
    timer = window.setInterval(async () => {
      for (const j of [...jobs.values()].filter((j) => !j.done)) {
        try {
          const res = await fetch(`/api/declaroid/jobs/${encodeURIComponent(j.id)}`);
          if (res.status === 404) jobs.delete(j.id);
          else if (res.ok) jobs.set(j.id, (await res.json()) as DeclaroidJob);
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

export interface SubmitResult {
  /** The run the request started or joined. */
  job?: DeclaroidJob;
  /** Another, different run is going on the device. */
  busy?: DeclaroidJob;
  error?: string;
}

/** Starts an apply on the hub; resolves at once, the run goes on by itself. */
export async function submitDeclaroidApply(device: string, body: Record<string, unknown>): Promise<SubmitResult> {
  const res = await fetch(`/api/devices/${encodeURIComponent(device)}/declaroid/apply`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  let data: Record<string, unknown> = {};
  try {
    data = await res.json();
  } catch {
    /* no body */
  }
  if (res.status === 409 && data.job) {
    const busy = data.job as DeclaroidJob;
    upsertDeclaroidJob(busy);
    return { busy, error: String(data.error ?? "another run is going on this device") };
  }
  if (!res.ok) return { error: String(data.error ?? `HTTP ${res.status}`) };
  const job = data as unknown as DeclaroidJob;
  // A joined run shows its toast again.
  dismissed.delete(job.id);
  upsertDeclaroidJob(job);
  return { job };
}

export function useDeclaroidJobs(): DeclaroidJob[] {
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
