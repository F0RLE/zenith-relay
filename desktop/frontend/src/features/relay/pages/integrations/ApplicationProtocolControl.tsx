import { Network } from "lucide-react";
import { useTranslation } from "react-i18next";
import { relayCommands } from "../../api/commands";
import type { LaunchApplication } from "../../api/types";
import { Button, OptionMenu } from "../../components/Ui";
import { captureOperationResult } from "../../state/relayOperationModel";
import { useRelayState } from "../../state/RelayStateProvider";
import { useApplicationSetting } from "./useApplicationSetting";

export function ApplicationProtocolControl({ application }: { application: LaunchApplication }) {
  const { t } = useTranslation();
  const { mode, perform } = useRelayState();
  const { setting, failure, saving, reload, saveSetting } = useApplicationSetting(
    mode === "local" ? application : null,
    relayCommands.getApplicationUpstreamProtocol,
  );

  if (mode !== "local") return null;
  const policies = [...(setting?.available ?? [])];
  if (setting && !policies.includes(setting.policy)) policies.push(setting.policy);
  const options = policies.map((policy) => ({ value: policy, label: t(`integrations.protocols.${policy}`) }));
  const save = (value: string) => {
    if (!setting || value === setting.policy) return;
    const policy = setting.available.find((candidate) => candidate === value);
    if (!policy) return;
    void saveSetting(() => captureOperationResult(
      (work) => perform(`application-protocol-${application}`, work, "feedback.saved", { skipRefresh: true, uiLock: false }),
      () => relayCommands.setApplicationUpstreamProtocol(application, policy, setting.policy),
    ));
  };
  return <section className="gateway-setting-row application-protocol-control" data-application-protocol={application}>
    <header className="codex-feature-heading">
      <span className="gateway-config-icon"><Network aria-hidden /></span>
      <div><h2>{t("integrations.protocolTitle")}</h2><p>{t("integrations.protocolDescription")}</p></div>
    </header>
    <div className="application-protocol-options">
      <OptionMenu className="field-option-menu" label={t("integrations.protocolTitle")} value={setting?.policy ?? "auto"}
        options={options} disabled={!setting || saving} onChange={save} />
      {setting?.reconnectRequired && setting.policy !== "auto" ? <small role="status">{t("integrations.protocolReconnect")}</small> : null}
      {failure ? <div className="application-launch-path-feedback" role="alert">
        <span>{t(failure.phase === "load" ? "integrations.protocolLoadFailed" : "integrations.protocolSaveFailed")}</span>
        <Button disabled={saving} onClick={reload}>{t("common.retry")}</Button>
      </div> : null}
    </div>
  </section>;
}
