import { lazy, startTransition, Suspense, useCallback, useEffect, useMemo, useState } from "react";
import { CircleAlert, ExternalLink, Models, Users } from "@shared/ui/Icons";
import { OverviewPlaceholder } from "@shared/usage/OverviewChart";
import { useTranslation } from "react-i18next";
import { OverviewToolbar } from "@shared/usage/OverviewToolbar";
import { relayCommands } from "@/features/relay/api/commands";
import { accountRouteGroup, visibleAccounts } from "@/features/relay/accountRoutes";
import { Button } from "@/features/relay/components/ui/buttons";
import { PageHeader } from "@/features/relay/components/ui/chrome";
import { OptionMenu } from "@/features/relay/components/ui/menus";
import { GatewayToggleButton } from "@/features/relay/components/GatewayToggleButton";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { useGatewayToggle } from "@/features/relay/state/useGatewayToggle";
import { useRelayUsageContext } from "@/features/relay/state/relayStateContext";
import { readRelayPreference, writeRelayPreference } from "@/features/relay/state/relayPreferences";
import { formatCompactNumber } from "@/features/relay/usageTotals";
import { getCachedOverviewAnalytics, isOverviewAnalyticsFresh, loadOverviewAnalytics } from "./overviewAnalyticsCache";
import { analyticsFromReport, chartWindows, DAY_MS, HOUR_MS, type Analytics, type AnalyticsScope, type Range } from "./overviewAnalyticsModel";
import AnalyticsPanel from "./OverviewAnalytics";
import { OverviewMetrics } from "./OverviewMetrics";
import { OverviewPeriodTabs } from "./OverviewPeriodTabs";
const WeeklyCapacityChart = lazy(() => import("./WeeklyCapacityChart"));
const OverviewActions = lazy(() => import("./OverviewActions"));

export function OverviewPage() {
  const { t, i18n } = useTranslation();
  const relay = useRelayState();
  const { mode, runtime, runtimeReady, busy } = relay;
  const { usageRevision } = useRelayUsageContext("overview");
  const [applicationDialog, setApplicationDialog] = useState(false);
  const [range, setRange] = useState<Range>("today");
  const [storedScope, setAnalyticsScopeSelection] = useState<AnalyticsScope>(() => {
    const stored = readRelayPreference("relay.overviewAnalyticsScope", "");
    return stored?.startsWith("source:") || stored?.startsWith("account:") ? stored as AnalyticsScope : "";
  });
  const [analyticsLoading, setAnalyticsLoading] = useState(false);
  const [analyticsError, setAnalyticsError] = useState(false);
  const locale = i18n.resolvedLanguage ?? i18n.language;
  const now = new Date();
  const windowRevision = range === "today"
    ? Math.floor(now.getTime() / HOUR_MS)
    : `${now.getFullYear()}-${now.getMonth()}-${now.getDate()}`;
  const windows = useMemo(() => chartWindows(range, locale), [range, locale, windowRevision]);
  const usageAvailable = mode === "local";
  const windowStartMs = windows[0]?.startMs ?? 0;
  const windowEndMs = windows[windows.length - 1]?.endMs ?? windowStartMs;
  // A saved filter may name a method that is no longer selected on the card.
  const accounts = runtime?.accounts ?? [];
  const account = storedScope.startsWith("account:") && accounts.find(item => `account:${item.id}` === storedScope);
  const members = account ? accountRouteGroup(account, accounts) : [];
  const cardId = members.find(member => !member.routeInactive)?.id;
  const analyticsScopeSelection: AnalyticsScope = cardId ? `account:${cardId}` : storedScope;
  const membership = members.map(member => member.id).sort();
  const usageScope = JSON.stringify([mode, range, analyticsScopeSelection, windowStartMs, windowEndMs, ...membership]);
  const [overviewData, setOverviewData] = useState<{ scope: string; data: Analytics }>();
  const sourceId = storedScope.startsWith("source:") && storedScope.slice("source:".length);
  const analyticsScopeOptions = useMemo(() => [
    { value: "", label: t("overview.scopeAll") },
    ...(runtime?.sources ?? []).map((apiSource) => ({ value: `source:${apiSource.id}`, label: `${t("overview.scopeApi")} · ${apiSource.name}` })),
    ...visibleAccounts(accounts).map((account) => ({ value: `account:${account.id}`, label: `${t("overview.scopeAccount")} · ${account.label}` })),
  ], [runtime?.accounts, runtime?.sources, t]);
  const analytics = overviewData?.scope === usageScope ? overviewData.data : getCachedOverviewAnalytics(usageScope);
  const gateway = useGatewayToggle(relay, "gateway");
  const setAnalyticsScope = useCallback((scopeValue: string) => {
    const selectedScope = scopeValue as AnalyticsScope;
    setAnalyticsScopeSelection(selectedScope);
    writeRelayPreference("relay.overviewAnalyticsScope", selectedScope);
  }, []);

  useEffect(() => {
    if (!runtimeReady) return;
    if (storedScope !== analyticsScopeSelection) {
      setAnalyticsScope(analyticsScopeSelection);
    } else if (analyticsScopeSelection && !analyticsScopeOptions.some((option) => option.value === analyticsScopeSelection)) {
      setAnalyticsScope("");
    }
  }, [analyticsScopeOptions, analyticsScopeSelection, storedScope, setAnalyticsScope, runtimeReady]);

  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    setAnalyticsError(false);
    if (!runtimeReady || !usageAvailable || isOverviewAnalyticsFresh(usageScope, usageRevision)) {
      setAnalyticsLoading(false);
      return;
    }
    setAnalyticsLoading(true);
    const usageQuery = {
      page: 1,
      pageSize: 1,
      range: "custom" as const,
      fromMs: windowStartMs,
      toMs: windowEndMs,
      bucketMs: range === "today" ? HOUR_MS : DAY_MS,
      includeEvents: false,
      includeModels: false,
      includePoolMembers: false,
      ...(cardId && { accountCardId: cardId }),
      ...(sourceId && { sourceOrAccountQuery: sourceId }),
    };
    const load = () => relayCommands.localUsagePage(usageQuery).then(analyticsFromReport);
    loadOverviewAnalytics(usageScope, load, usageRevision, signal)
      .then((analyticsResult) => {
        if (!analyticsResult) {
          if (!signal.aborted) setAnalyticsError(true);
          return;
        }
        if (signal.aborted) return;
        startTransition(() => setOverviewData({ scope: usageScope, data: analyticsResult }));
      })
      .catch(() => !signal.aborted && setAnalyticsError(true))
      .finally(() => {
        if (!signal.aborted) setAnalyticsLoading(false);
      });
    return () => controller.abort();
  }, [mode, range, runtimeReady, usageRevision, usageAvailable, usageScope, cardId, sourceId, windowEndMs, windowStartMs, windows]);

  const totals = analytics?.totals;
  const noConnections = runtimeReady && runtime?.accounts.length === 0 && runtime.sources.length === 0;
  const models = runtime?.gateway.visibleModelIds.length ?? 0;
  const healthy = [...(runtime?.sources ?? []), ...visibleAccounts(accounts)].filter((poolMember) => poolMember.enabled).length;

  const launchLabel = t("overview.launchApplication");
  const primary = <>
    <GatewayToggleButton {...gateway} secondary={noConnections} />
    <Button
      variant={gateway.running && !noConnections ? "primary" : "secondary"}
      busy={!!busy?.endsWith("-launch")}
      aria-label={launchLabel}
      data-relay-tooltip={launchLabel}
      icon={<ExternalLink />}
      onClick={() => setApplicationDialog(true)}
    >
      {launchLabel}
    </Button>
  </>;

  return <section className="relay-page">
      <PageHeader title={t("nav.overview")} actions={runtimeReady ? primary : undefined}
        controls={<OverviewToolbar
          filter={!noConnections && <OptionMenu label={t("overview.scopeLabel")} value={analyticsScopeSelection}
            onChange={setAnalyticsScope} options={analyticsScopeOptions} align="start" />}
          periods={<OverviewPeriodTabs value={range} onChange={setRange} />} />} />
      {applicationDialog && <Suspense fallback={null}>
        <OverviewActions onClose={() => setApplicationDialog(false)} />
      </Suspense>}
      <OverviewMetrics items={[
        { icon: <Users aria-hidden />, label: t("overview.healthy"), value: runtime ? healthy : "—" },
        { icon: <Models />, label: t("overview.models"), value: runtime ? models : "—" },
        { icon: <CircleAlert aria-hidden />, label: t("overview.errors"), value: totals ? formatCompactNumber(Math.max(0, totals.requests - totals.successfulRequests), locale) : "—" },
      ]} />
      <AnalyticsPanel
        windows={windows}
        analytics={analytics}
        loading={analyticsLoading || (!analytics && !analyticsError)}
        error={analyticsError}
        capacity={usageAvailable && runtimeReady && !sourceId
          ? <Suspense fallback={totals?.requests ? <OverviewPlaceholder tone="weekly-capacity" /> : null}>
            <WeeklyCapacityChart windows={windows} revision={runtime?.weeklyCapacityRevision ?? 0}
              hideEmpty={!totals?.requests} {...(cardId ? { accountId: cardId, membership } : {})} />
          </Suspense> : null}
      />
  </section>;
}
