import type { ComponentChildren, JSX } from "preact";
import { useIconGeneration } from "./declaroidShared";
import { Icon } from "./AppAdmin";
import { AppIcon, SOURCE_INFO } from "./declaroidShared";
import { DialogShell } from "./DeclaroidDetail";
import "./DeclaroidDetail.css";
import { BtnIcon } from "../icons";

export interface ConfirmRow {
  package: string;
  label: string;
  iconSrc: string | null;
  /** Right-hand text: the store, a version change, the installed version. */
  side: string;
}

export const sourceName = (source: string): string => (source && source !== "?" ? (SOURCE_INFO[source.toLowerCase()]?.short ?? source) : "");

/** The confirmation of a bulk action: a list of the apps with icons and checkboxes, a summary and icon buttons. */
export function ConfirmList(props: {
  deviceId: string;
  deviceLabel: string;
  title: string;
  /** Icon of the title and the confirm button (a key of AppAdmin's ICONS). */
  icon: string;
  verb: string;
  danger: boolean;
  /** What is said after the count: "cannot be undone". */
  tail: string;
  note?: ComponentChildren;
  rows: ConfirmRow[];
  off: Record<string, boolean>;
  onToggle: (pkg: string) => void;
  busy: boolean;
  /** Confirmable with nothing listed (an Apply that only converges settings). */
  allowEmpty?: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}): JSX.Element {
  useIconGeneration(props.deviceId);
  const ticked = props.rows.filter((r) => !props.off[r.package]).length;
  return (
    <DialogShell labelId="cf-title" onClose={props.onCancel} returnKey="" opener={null} cardClass="cf-card" focusSelector=".cf-cancel">
      <div class="cf-head">
        <span class={props.danger ? "admin-title-icon danger" : "admin-title-icon"}>
          <Icon name={props.icon as never} />
        </span>
        <h2 id="cf-title">{props.title}</h2>
      </div>
      <div class="cf-summary" role="status">
        <b>
          {ticked} app{ticked === 1 ? "" : "s"}
        </b>{" "}
        on <b>{props.deviceLabel}</b> · {props.tail}
      </div>
      {props.note && <div class="cf-note">{props.note}</div>}
      <ul class={`cf-list${props.rows.length === 0 ? " empty" : ""}`}>
        {props.rows.map((r) => (
          <li key={r.package}>
            <label class={`cf-row${props.off[r.package] ? " off" : ""}`}>
              <input
                type="checkbox"
                class="dp-pick"
                checked={!props.off[r.package]}
                onChange={() => props.onToggle(r.package)}
                aria-label={`Include ${r.label}`}
              />
              <AppIcon src={r.iconSrc} label={r.label} />
              <span class="cf-text">
                <span class="cf-name" title={r.label}>
                  {r.label}
                </span>
                <span class="cf-pkg" title={r.package}>
                  {r.package}
                </span>
              </span>
              {r.side && (
                <span class="cf-side" title={r.side}>
                  {r.side}
                </span>
              )}
            </label>
          </li>
        ))}
      </ul>
      <div class="cf-actions">
        <button type="button" class="btn cf-cancel" onClick={props.onCancel}>
          <BtnIcon name="x" />
          Cancel
        </button>
        <button
          type="button"
          class={props.danger ? "btn solid-danger" : "btn primary"}
          disabled={props.busy || (ticked === 0 && !props.allowEmpty)}
          onClick={props.onConfirm}
        >
          <Icon name={props.icon as never} />
          {props.verb}
          {props.rows.length > 0 ? ` ${ticked}` : ""}
        </button>
      </div>
    </DialogShell>
  );
}
