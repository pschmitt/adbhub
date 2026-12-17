import { createPortal } from "preact/compat";
import { useState } from "preact/hooks";
import { CopyButton } from "./DeviceInfo";
import "./AdbCommands.css";
import { portalRoot } from "../portal";
import { BtnIcon } from "../icons";

const HOST_KEY = "adbhub.proxyHost";

/**
 * How to reach a device through adbhub's ADB proxy port from another
 * machine. The proxy listens on the hub itself, so the page's host is the
 * default; it can be changed (e.g. to a LAN or mesh name) and is
 * remembered in this browser.
 */
export function AdbCommands({
  label,
  port,
  onClose,
}: {
  label: string;
  port: number;
  onClose: () => void;
}) {
  const [host, setHost] = useState(
    () => localStorage.getItem(HOST_KEY) || window.location.hostname,
  );
  const target = `${host}:${port}`;
  const commands: [string, string][] = [
    ["Connect", `adb connect ${target}`],
    ["Shell", `adb -s ${target} shell`],
    ["Mirror with scrcpy", `scrcpy -s ${target}`],
    ["Disconnect", `adb disconnect ${target}`],
  ];
  return createPortal(
    <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && onClose()}>
      <div class="modal-card adbcmd-card" role="dialog" aria-label={`ADB access to ${label}`}>
        <div class="modal-header">
          <h2>ADB access · {label}</h2>
          <button class="btn icon-only" title="Close" aria-label="Close" onClick={onClose}>
            <BtnIcon name="x" />
          </button>
        </div>
        <label class="adbcmd-host">
          <span>Hub address</span>
          <input
            value={host}
            spellcheck={false}
            onInput={(e) => {
              const v = (e.target as HTMLInputElement).value.trim();
              setHost(v);
              if (v && v !== window.location.hostname) localStorage.setItem(HOST_KEY, v);
              else localStorage.removeItem(HOST_KEY);
            }}
          />
        </label>
        <div class="adbcmd-list">
          {commands.map(([what, cmd]) => (
            <div class="adbcmd-row" key={what}>
              <span class="adbcmd-what">{what}</span>
              <code class="adbcmd-cmd">{cmd}</code>
              <CopyButton value={cmd} />
            </div>
          ))}
        </div>
        <p class="adbcmd-hint">
          The port speaks plain ADB. If adbhub has adb_keys configured, your adb client's key
          must be listed there.
        </p>
      </div>
    </div>,
    portalRoot(),
  );
}
