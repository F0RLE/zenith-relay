import { Link, RefreshCw, TriangleAlert } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { relayCommands } from "@/features/relay/api/commands";
import { CopyButton, EmptyState, IconButton, PageHeader } from "@/features/relay/components/Ui";
import { GatewayToggleButton } from "@/features/relay/components/GatewayToggleButton";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { useGatewayToggle } from "@/features/relay/state/useGatewayToggle";
import { GatewayKeyField } from "./GatewayKeyField";

export function GatewaySettings() {
  const { t } = useTranslation();
  const relay = useRelayState();
  const { mode, runtime, busy, perform } = relay;
  const gateway = useGatewayToggle(relay, "gateway-toggle");
  const endpoint = runtime?.gateway.baseUrl ?? "";
  const canManage = mode === "local";
  const title = t(canManage ? "integrations.localApi" : "gateway.connection");
  const local = canManage && relay.runtimeReady ? runtime : null;
  // A confirmed toggle can arrive just before its refreshed native snapshot.
  const lifecycle = local?.gateway.running === gateway.running ? local.gateway.lifecycle : undefined;
  const status = lifecycle?.state ?? (gateway.running ? "running" : "stopped");
  const issues = [
    lifecycle && "reason" in lifecycle && lifecycle.reason,
    local?.warnings.includes("usage_persistence_failed") && "usageHistory",
    local?.warnings.includes("response_affinity_persistence_failed") && "responseHistory",
  ] as const;

  const restart = () => perform("gateway-restart", relayCommands.restartGateway, "feedback.restarted", { backgroundRefresh: true, refreshOnError: true });

  const summary = endpoint && runtime ? <div className="gateway-api-overview">
    <span className={`gateway-api-status ${status}`} role="status">
      {t(`gateway.runtime.${status}`, { api: title })}
    </span>
    <span className="gateway-api-metrics">
      <span>{t("gateway.modelCount", { count: runtime.gateway.visibleModelIds.length })}</span>
      <span>{t("gateway.memberCount", { count: runtime.gateway.candidateCount })}</span>
    </span>
  </div> : null;

  const apiActions = <div className="gateway-api-controls">
    {gateway.running && canManage ? <IconButton icon={<RefreshCw />} label={t("gateway.restart")}
      busy={busy === "gateway-restart"} disabled={gateway.toggling} onClick={restart} /> : null}
    <GatewayToggleButton {...gateway} compact disabled={!canManage || busy === "gateway-restart"} />
  </div>;

  return <>
    <PageHeader title={t("nav.integrations")} controls={summary} actions={apiActions} workspace />
    <section className="gateway-page" aria-label={title}>
      {endpoint ? <div className="gateway-api-fields gateway-api-local">
        <CopyButton value={endpoint} label={t("gateway.copyEndpoint")}>
          <Link aria-hidden /><span>{t("gateway.endpoint")}</span>
          <code className="gateway-api-address">{endpoint}</code>
        </CopyButton>
        <GatewayKeyField />
      </div> : <EmptyState title={t("gateway.emptyTitle")} description={t("gateway.emptyDescription")} />}
      {issues.map(issue => issue && <p key={issue} className="gateway-api-issue">
        <TriangleAlert aria-hidden />{t(`gateway.issue.${issue}`)}
      </p>)}
    </section>
  </>;
}
