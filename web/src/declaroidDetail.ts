/** Pure helpers of the Declaroid detail dialog: links, wording, which actions a row offers. */

/** `GET /api/devices/{id}/declaroid/app/{pkg}` (see src/declaroid/detail.rs). */
export interface AppDetailDoc {
  supported: boolean;
  ok: boolean;
  no_config?: boolean;
  detail?: {
    configured?: boolean;
    config?: Record<string, unknown> | null;
    lock?: Record<string, unknown> | null;
    lock_file?: string;
    keep?: boolean;
    origin?: string | null;
  } | null;
  bundle?: {
    label?: string | null;
    version_name?: string | null;
    version_code?: number | null;
    files: { path: string; name: string; bytes: number }[];
  } | null;
  logs?: string[];
}

export type RowAction = "install" | "update" | "remove" | "keep" | "kept" | "extra";

export type ActionId =
  | "install"
  | "update"
  | "remove_cfg"
  | "enforce"
  | "launch"
  | "force_stop"
  | "clear_cache"
  | "enable"
  | "disable"
  | "clear_data"
  | "uninstall";

/** Actions that run as a declaroid job (the panel's own path) instead of an app-admin job. */
export const DECLAROID_ACTIONS: ReadonlySet<ActionId> = new Set(["install", "update", "remove_cfg", "enforce"]);

/** Actions that destroy something and are confirmed first. */
export const DESTRUCTIVE: ReadonlySet<ActionId> = new Set(["remove_cfg", "enforce", "clear_data", "uninstall", "disable"]);

export interface ActionSet {
  /** The main buttons, left of the footer. */
  primary: ActionId[];
  /** The "More" menu: harmless device actions. */
  more: ActionId[];
  /** Separated and red. */
  danger: ActionId[];
}

export interface ActionContext {
  action: string;
  installed: boolean;
  /** The device reports the package as disabled. */
  disabled: boolean;
  /** adbhub's own helper: nothing here may touch it. */
  protectedPkg: boolean;
}

/** Which actions the dialog offers for an app row. Respects keep: (never a declaroid removal) and the helper. */
export function actionsFor(c: ActionContext): ActionSet {
  const none: ActionSet = { primary: [], more: [], danger: [] };
  if (c.protectedPkg) return none;
  if (c.action === "install" && !c.installed) return { ...none, primary: ["install"] };
  const set: ActionSet = { primary: [], more: [], danger: [] };
  if (c.action === "update") set.primary.push("update");
  if (c.installed) {
    set.primary.push("launch");
    set.more.push("force_stop", "clear_cache", c.disabled ? "enable" : "disable");
    set.danger.push("clear_data");
    // Config-marked removals and apps outside the config go through declaroid
    // (the same job path as the section buttons); everything else through the hub.
    if (c.action === "remove") set.danger.push("remove_cfg");
    else if (c.action === "extra") set.danger.push("enforce");
    else set.danger.push("uninstall");
  }
  // "disable" is destructive-confirmed but lives in the menu; "enable" is harmless.
  return set;
}

export interface Link {
  label: string;
  href: string;
}

/** Only web addresses ever become links. */
export function safeUrl(u: unknown): string | null {
  if (typeof u !== "string") return null;
  try {
    const url = new URL(u);
    return url.protocol === "https:" || url.protocol === "http:" ? url.href : null;
  } catch {
    return null;
  }
}

const str = (o: Record<string, unknown> | null | undefined, k: string): string | null => {
  const v = o?.[k];
  return typeof v === "string" && v !== "" ? v : null;
};

/** `owner/name` of a GitHub repo: the config's `repo`, else the locked release URL. */
export function githubRepo(cfg: Record<string, unknown> | null | undefined, lock: Record<string, unknown> | null | undefined): string | null {
  const repo = str(cfg, "repo");
  if (repo && /^[\w.-]+\/[\w.-]+$/.test(repo)) return repo;
  const m = /^https:\/\/github\.com\/([\w.-]+)\/([\w.-]+)\//.exec(str(lock, "url") ?? "");
  return m ? `${m[1]}/${m[2]}` : null;
}

/** Base of the F-Droid repo the app comes from: a custom `fdroid_repo:`, else the locked download's directory. */
export function fdroidRepoUrl(store: string, cfg: Record<string, unknown> | null | undefined, lock: Record<string, unknown> | null | undefined): string | null {
  const own = cfg?.fdroid_repo;
  const url = typeof own === "string" ? own : own && typeof own === "object" ? str(own as Record<string, unknown>, "url") : null;
  const safe = safeUrl(url);
  if (safe) return safe.replace(/\/$/, "");
  if (store !== "fdroid" && store !== "izzyondroid") return null;
  const lu = safeUrl(str(lock, "url"));
  return lu ? lu.slice(0, lu.lastIndexOf("/")) : null;
}

/** Where to read about the app: its store page, its repository, its releases. */
export function storeLinks(pkg: string, store: string, cfg: Record<string, unknown> | null | undefined, lock: Record<string, unknown> | null | undefined): Link[] {
  const links: Link[] = [];
  const id = encodeURIComponent(pkg);
  switch (store) {
    case "gplay":
      links.push({ label: "Google Play", href: `https://play.google.com/store/apps/details?id=${id}` });
      break;
    case "fdroid": {
      const repo = fdroidRepoUrl(store, cfg, lock);
      if (!repo || repo === "https://f-droid.org/repo") links.push({ label: "F-Droid", href: `https://f-droid.org/packages/${id}/` });
      else links.push({ label: "F-Droid repository", href: repo });
      break;
    }
    case "izzyondroid":
      links.push({ label: "IzzyOnDroid", href: `https://apt.izzysoft.de/fdroid/index/apk/${id}` });
      break;
    case "github": {
      const repo = githubRepo(cfg, lock);
      if (repo) {
        links.push({ label: "GitHub", href: `https://github.com/${repo}` });
        const tag = str(lock, "version");
        links.push(
          tag
            ? { label: `Release ${tag}`, href: `https://github.com/${repo}/releases/tag/${encodeURIComponent(tag)}` }
            : { label: "Releases", href: `https://github.com/${repo}/releases` },
        );
      }
      break;
    }
    default: {
      const u = safeUrl(str(cfg, "url") ?? str(lock, "url"));
      if (u) links.push({ label: new URL(u).host, href: u });
    }
  }
  return links;
}

/** Heading of the status chip of the dialog. */
export function statusChip(action: string, status: string): { text: string; kind: string } {
  switch (action) {
    case "install":
      return { text: "To install", kind: "install" };
    case "update":
      return { text: "To update", kind: "update" };
    case "remove":
      return { text: "To remove", kind: "remove" };
    case "extra":
      return { text: "Not in config", kind: "extra" };
    case "kept":
      return { text: "Kept", kind: "keep" };
    default:
      return { text: status === "disabled" ? "Disabled" : "Unchanged", kind: "keep" };
  }
}

/** One line of what the dialog's confirmation says, per destructive action. */
export function confirmText(action: ActionId, ctx: { label: string; configured: boolean; device: string }): { title: string; body: string; button: string } {
  const { label, configured, device } = ctx;
  switch (action) {
    case "uninstall":
      return {
        title: `Uninstall ${label}?`,
        body:
          `${label} and its data are removed from ${device}.` +
          (configured ? " The config still lists it, so the next Apply installs it again." : ""),
        button: "Uninstall",
      };
    case "clear_data":
      return {
        title: `Clear data of ${label}?`,
        body: `This permanently deletes everything ${label} stores on ${device}: logins, accounts, settings and files.`,
        button: "Clear data",
      };
    case "disable":
      return {
        title: `Disable ${label}?`,
        body: `${label} disappears from the launcher and cannot run until it is enabled again.`,
        button: "Disable",
      };
    case "remove_cfg":
      return { title: `Remove ${label}?`, body: `The config marks it for removal. It is uninstalled from ${device}. That cannot be undone.`, button: "Remove" };
    case "enforce":
      return { title: `Remove ${label}?`, body: `It is not in the config. It is uninstalled from ${device}. That cannot be undone.`, button: "Remove" };
    default:
      return { title: label, body: "", button: "OK" };
  }
}

/** Bytes as "12 MB". */
export function fmtBytes(b: number | null | undefined): string | null {
  if (b == null) return null;
  const u = ["B", "KB", "MB", "GB"];
  let v = b;
  let i = 0;
  while (v >= 1024 && i < u.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v < 10 && i > 0 ? v.toFixed(1) : Math.round(v)} ${u[i]}`;
}

/** The last path component, for a long store path or file name. */
export const baseName = (p: string): string => p.slice(p.lastIndexOf("/") + 1);

/** Text of what a root module or grant row means. */
export function moduleNote(state: string): string {
  switch (state) {
    case "installed":
      return "Installed and matching the config.";
    case "missing":
      return "In the config but not on the device. Apply installs it; a reboot may be needed to load it.";
    case "extra":
      return "On the device but not in the config. Apply never removes modules.";
    default:
      return "";
  }
}

export function grantNote(state: string): string {
  switch (state) {
    case "granted":
      return "Root (su) access is granted to this app, as the config asks.";
    case "missing":
      return "The config grants this app root (su) access, but it does not have it yet. Apply grants it.";
    case "uninstalled":
      return "The app is not installed, so there is nothing to grant yet.";
    case "extra":
      return "The app has root access that the config does not list.";
    default:
      return "";
  }
}
