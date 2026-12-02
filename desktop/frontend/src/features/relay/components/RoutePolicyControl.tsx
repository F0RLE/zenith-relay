import { useId } from "react";
import { useTranslation } from "react-i18next";
import { ToggleSwitch } from "./Ui";
import { useRelayState } from "../state/RelayStateProvider";
import { usePendingFlag } from "../state/usePendingFlag";

const policies = {
  recovery: {
    className: "gateway-api-toggle-setting",
    state: "routeRecoveryEnabled",
    save: "setRouteRecoveryEnabled",
    label: "gateway.routeRecovery",
    description: "gateway.routeRecoveryDescription",
    hint: "gateway.routeRecoveryHint",
  },
  degradedRoutes: {
    className: "integration-account-policy",
    state: "blockDegradedRoutesEnabled",
    save: "setBlockDegradedRoutesEnabled",
    label: "gateway.degradedRoutes",
    description: "gateway.degradedRoutesDescription",
    hint: "gateway.degradedRoutesHint",
  },
} as const;

export function RoutePolicyControl({ policy }: { policy: keyof typeof policies }) {
  const { t } = useTranslation();
  const relay = useRelayState();
  const controlId = useId();
  const setting = policies[policy];
  const { checked, saving, select } = usePendingFlag(relay[setting.state]);
  if (!relay.runtime) return null;
  const label = t(setting.label);
  const descriptionId = `${controlId}-description`;
  return <div className={setting.className}>
    <div className="relay-toggle-setting">
      <label htmlFor={controlId} data-relay-tooltip={t(setting.hint)}>
        <strong>{label}</strong>
        <span id={descriptionId}>{t(setting.description)}</span>
      </label>
      <ToggleSwitch
        id={controlId}
        label={label}
        aria-describedby={descriptionId}
        checked={checked}
        disabled={saving}
        onChange={(enabled) => select(enabled, () => relay[setting.save](enabled))}
      />
    </div>
  </div>;
}
