import { Copy, KeyRound, RefreshCw } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { relayCommands } from "@/features/relay/api/commands";
import { Button, IconButton, copyText, useConfirm } from "@/features/relay/components/Ui";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";

function useGatewayKey(network: boolean) {
  const { t } = useTranslation();
  const { mode, busy, perform } = useRelayState();
  const confirm = useConfirm();
  const disabled = mode !== "local" || Boolean(busy);
  const key = network ? "network-key" : "gateway-api-key";
  const rotateLabel = t(network ? "network.rotateKey" : "gateway.regenerateApiKey");

  async function copy(rotate: boolean) {
    if (disabled) return;
    if (rotate && !await confirm(t(network ? "network.rotateConfirm" : "gateway.regenerateApiKeyConfirm"), {
      title: network ? t("network.key") : rotateLabel, confirmLabel: t("gateway.regenerateApiKey"), danger: true,
    })) return;
    const command = rotate ? relayCommands.rotateLocalGatewayApiKey : relayCommands.revealLocalGatewayApiKey;
    await perform(rotate ? `${key}-rotate` : key, async () => {
      await copyText(await command(network));
    }, "feedback.copied", { skipRefresh: !rotate, backgroundRefresh: rotate });
  }

  return { disabled, rotateLabel, rotating: busy === `${key}-rotate`, copying: busy === key, copy };
}

export function RotateGatewayKey() {
  const { disabled, rotateLabel, rotating, copy } = useGatewayKey(false);
  return <Button variant="ghost" icon={<KeyRound aria-hidden />} busy={rotating} disabled={disabled}
    aria-label={rotateLabel} data-relay-tooltip={rotateLabel} aria-haspopup="dialog"
    onClick={() => void copy(true)}>{rotateLabel}</Button>;
}

export function GatewayKeyField({ network = false }: { network?: boolean }) {
  const { t } = useTranslation();
  const { disabled, rotateLabel, rotating, copying, copy } = useGatewayKey(network);
  const field = <Button aria-label={t(network ? "network.copyKey" : "gateway.copyApiKey")}
    icon={<Copy aria-hidden />} busy={copying} disabled={disabled} onClick={() => void copy(false)}>
    <KeyRound aria-hidden /><span>{t(network ? "network.key" : "gateway.apiKey")}</span>
    <span className="gateway-api-secret" aria-label={t("gateway.keyHidden")}>••••••••••••</span>
  </Button>;
  return network ? <div className="gateway-api-value inline-actions">
    {field}
    <IconButton label={rotateLabel} icon={<RefreshCw aria-hidden />} busy={rotating} disabled={disabled} onClick={() => void copy(true)} />
  </div> : field;
}
