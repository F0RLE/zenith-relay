import { ToggleSwitch, useConfirm } from "@/features/relay/components/Ui";
import { usePendingFlag } from "@shared/hooks/usePendingFlag";
import { useTranslation } from "react-i18next";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";

type CodexFeatureToggleControlProps = {
  feature: "websockets" | "backgroundTasks";
};

/** Shared visual shell for Codex runtime feature toggles. */
export function CodexFeatureToggleControl({ feature }: CodexFeatureToggleControlProps) {
  const { t } = useTranslation();
  const relay = useRelayState();
  const confirm = useConfirm();
  const sockets = feature === "websockets";
  const { checked, saving, select } = usePendingFlag(sockets ? relay.codexWebsocketsEnabled : relay.codexBackgroundTasksEnabled);
  const save = sockets ? relay.setCodexWebsocketsEnabled : relay.setCodexBackgroundTasksEnabled;
  const className = sockets ? "codex-websockets-control" : "codex-background-tasks-control";
  const key = `codex.${feature}` as const;
  const hint = t(`${key}Hint`);
  const onChange = async (enabled: boolean) => {
    if (sockets && !await confirm(t("codex.websocketsRestartMessage"), {
      title: t("codex.websocketsRestartTitle"),
      confirmLabel: t("codex.websocketsRestartAction"),
    })) return;
    select(enabled, () => save(enabled));
  };
  return <section className={`gateway-setting-row codex-feature-control ${className}`}>
    <h4 className="codex-feature-heading" data-relay-tooltip={hint} aria-description={hint}>{t(`${key}Title`)}</h4>
    <label className="codex-feature-toggle">
      <ToggleSwitch label={t(key)} aria-description={t(`${key}${checked ? "Enabled" : "Disabled"}`)}
        checked={checked} disabled={!relay.runtime || saving} onChange={onChange} />
    </label>
  </section>;
}
