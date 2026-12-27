import { Icon } from "../icons";

/** Marks a rooted device on the dashboard. */
export function RootBadge() {
  return (
    <span class="root-badge" title="Rooted: this device has su, or adb runs as root">
      <Icon name="hash" size={11} />
      root
    </span>
  );
}
