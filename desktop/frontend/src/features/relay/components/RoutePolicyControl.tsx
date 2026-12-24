import { useId } from "react";
import { useTranslation } from "react-i18next";
import { Dialog, ToggleSwitch } from "./Ui";
import { useRelayState } from "../state/RelayStateProvider";
import { usePendingFlag } from "@shared/hooks/usePendingFlag";

export function RoutePolicyControl({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useTranslation();
  const relay = useRelayState();
  const controlId = useId();
  const { checked, saving, select } = usePendingFlag(relay.routeRecoveryEnabled);
  // Closing the dialog must not drop a pending choice or allow a second write.
  if (!open || !relay.runtime) return null;
  const label = t("gateway.routeRecovery");
  const descriptionId = `${controlId}-description`;
  return <Dialog title={t("gateway.rules")} onClose={onClose}>
    <div className="relay-toggle-setting">
      <label htmlFor={controlId} data-relay-tooltip={t("gateway.routeRecoveryHint")}>
        <strong>{label}</strong>
        <span id={descriptionId}>{t("gateway.routeRecoveryDescription")}</span>
      </label>
      <ToggleSwitch
        id={controlId}
        label={label}
        aria-describedby={descriptionId}
        checked={checked}
        disabled={saving}
        onChange={(enabled) => select(enabled, () => relay.setRouteRecoveryEnabled(enabled))}
      />
    </div>
  </Dialog>;
}
