import { Power, Square } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import type { useGatewayToggle } from "../state/useGatewayToggle";
import { Button } from "./ui/buttons";

export function GatewayToggleButton({ running, toggling, toggle, disabled = false, secondary = false, compact = false }:
  ReturnType<typeof useGatewayToggle> & { disabled?: boolean; secondary?: boolean; compact?: boolean }) {
  const { t } = useTranslation();
  const label = running ? t("gateway.stop") : t("gateway.start");
  return <Button
    data-action="gateway"
    variant={running || secondary ? "secondary" : "primary"}
    busy={toggling}
    disabled={disabled}
    aria-label={label}
    data-relay-tooltip={disabled ? undefined : label}
    title={disabled ? t("common.unsupported") : undefined}
    icon={running ? <Square /> : <Power />}
    onClick={toggle}
  >
    {compact ? t(running ? "gateway.stopShort" : "gateway.startShort") : label}
  </Button>;
}
