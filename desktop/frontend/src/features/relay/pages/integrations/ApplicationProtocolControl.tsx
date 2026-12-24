import { useState } from "react";
import { useTranslation } from "react-i18next";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { relayCommands } from "@/features/relay/api/commands";
import type { ApplicationProtocolSetting, LaunchApplication, OpenCodeTransport } from "@/features/relay/api/types";
import { Button, OptionMenu } from "@/features/relay/components/Ui";
import { captureOperationResult } from "@/features/relay/state/relayOperationModel";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { useApplicationSetting } from "./useApplicationSetting";

type Choice = ApplicationProtocolSetting["policy"] | OpenCodeTransport;

export function ApplicationProtocolControl({ application }: { application: LaunchApplication }) {
  const { t } = useTranslation();
  const { perform } = useRelayState();
  const [edited, setEdited] = useState<"protocol" | "transport">("protocol");
  const { setting, failure, saving, reload, saveSetting } = useApplicationSetting(
    application,
    relayCommands.getApplicationUpstreamProtocol,
  );

  function row<T extends Choice>(
    field: typeof edited, selected: T | undefined, choices: readonly T[],
    write: (next: T, expected: T) => Promise<ApplicationProtocolSetting>,
  ) {
    const title = t(`integrations.${field}Title`);
    const hint = t(`integrations.${field}Description`);
    const values = new Set<Choice>(choices);
    if (selected) values.add(selected);
    const options = [...values].map(value => ({
      value, label: t(value === "http" || value === "websocket" ? `usage.transports.${value}` : `integrations.protocols.${value}`),
    }));
    const save = (value: string) => {
      const next = choices.find(choice => choice === value);
      if (!selected || !next || next === selected) return;
      setEdited(field);
      void saveSetting(() => captureOperationResult(
        (work) => perform(`application-${field}-${application}`, work, "feedback.saved", { skipRefresh: true, uiLock: false }),
        () => write(next, selected),
      ));
    };
    const reconnect = setting?.reconnectRequired && selected !== "auto" && (field === "protocol" || setting.policy === "auto");
    return <section className="gateway-setting-row" {...{ [`data-application-${field}`]: application }}>
      <h4 className="codex-feature-heading" data-relay-tooltip={hint} aria-description={hint}>{title}</h4>
      <div className="application-protocol-options">
        <OptionMenu className="field-option-menu" label={title} value={selected ?? "auto"}
          options={options} disabled={!selected || saving || !!failure} onChange={save} />
        {reconnect ? <small role="status">{t("integrations.protocolReconnect")}</small> : null}
        {failure && field === (failure.phase === "load" ? "protocol" : edited) ?
          <FailureNotice message={t(failure.phase === "load" ? "integrations.protocolLoadFailed" : `integrations.${field}SaveFailed`)}>
            <Button disabled={saving} onClick={reload}>{t("common.refresh")}</Button>
          </FailureNotice> : null}
      </div>
    </section>;
  }
  return <>
    {row("protocol", setting?.policy, setting?.available ?? [],
      (policy, expected) => relayCommands.setApplicationUpstreamProtocol(application, policy, expected))}
    {application === "opencode" && row("transport", setting?.opencodeTransport,
      ["auto", "websocket", "http"] as const, relayCommands.setOpenCodeTransport)}
  </>;
}
