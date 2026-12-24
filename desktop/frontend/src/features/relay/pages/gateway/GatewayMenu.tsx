import { useState } from "react";
import { Network, Save, SlidersHorizontal } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { relayCommands } from "@/features/relay/api/commands";
import { RoutePolicyControl } from "@/features/relay/components/RoutePolicyControl";
import { Button, Dialog, IconButton } from "@/features/relay/components/Ui";
import { sourcePort } from "@/features/relay/sourceUrl";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { useRefreshSafeDraft } from "@/features/relay/hooks/useRefreshSafeDraft";
import { NetworkAccessControl } from "./NetworkAccessControl";
import { RotateGatewayKey } from "./GatewayKeyField";

export function GatewayMenu() {
  const { t } = useTranslation();
  const { mode, runtime, busy, perform } = useRelayState();
  const [dialog, setDialog] = useState<"network" | "rules" | null>(null);
  const endpoint = mode === "local" ? runtime?.gateway.baseUrl : undefined;
  const currentPort = endpoint ? sourcePort(endpoint) : "";
  const [port, setPort] = useRefreshSafeDraft(currentPort, mode);

  if (!endpoint || !runtime) return null;

  const running = runtime.gateway.running;
  const numericPort = Number(port);
  const portValid = Number.isInteger(numericPort) && numericPort >= 1024 && numericPort <= 65535;
  const portChanged = numericPort !== Number(currentPort);
  const savingPort = busy === "gateway-port";
  const canSavePort = portValid && portChanged && !busy;
  const close = () => setDialog(null);
  const savePort = () => {
    if (canSavePort) void perform("gateway-port", () => relayCommands.updateGatewayPort(numericPort), "feedback.saved", { backgroundRefresh: true, refreshOnError: true });
  };

  return <>
    <div className="gateway-menu">
      <h2>{t("integrations.localApi")}</h2>
      <Button variant="ghost" icon={<Network aria-hidden />} aria-haspopup="dialog" aria-label={t("gateway.portNetwork")}
        data-relay-tooltip={t("gateway.portNetwork")} onClick={() => setDialog("network")}>
        {t("gateway.portNetwork")}
      </Button>
      <Button variant="ghost" icon={<SlidersHorizontal aria-hidden />} aria-haspopup="dialog" aria-label={t("gateway.rules")}
        data-relay-tooltip={t("gateway.rules")} onClick={() => setDialog("rules")}>
        {t("gateway.rules")}
      </Button>
      <RotateGatewayKey />
    </div>
    {dialog === "network" ? <Dialog className="gateway-network-dialog" title={t("gateway.portNetwork")} onClose={close}>
      <form className="gateway-api-settings" onSubmit={(event) => { event.preventDefault(); savePort(); }}>
        <label htmlFor="gateway-api-port">{t("gateway.port")}</label>
        <div className="gateway-api-port-control">
          <input id="gateway-api-port" aria-describedby="gateway-api-port-hint" type="number" min="1024" max="65535" required disabled={savingPort} value={port} onChange={(event) => setPort(event.target.value)} />
          <IconButton type="submit" icon={<Save aria-hidden />} label={running ? t("gateway.applyRestart") : t("common.save")} disabled={!canSavePort} busy={savingPort} />
        </div>
        <p id="gateway-api-port-hint">{portChanged && running ? t("gateway.portRestartHint") : t("gateway.portHint")}</p>
      </form>
      <NetworkAccessControl port={currentPort} running={running} />
    </Dialog> : null}
    <RoutePolicyControl open={dialog === "rules"} onClose={close} />
  </>;
}
