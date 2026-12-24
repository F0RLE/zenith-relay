import { useCallback, useEffect, useMemo, useState } from "react";
import { useSelectionBar } from "@shared/connections/useSelectionBar";
import { Coins, Cpu, DollarSign, Loader, RefreshCw, SlidersHorizontal } from "@shared/ui/Icons";
import { poolSummaryStats } from "@shared/connections/summaryStats";
import { useTranslation } from "react-i18next";
import { relayCommands } from "@/features/relay/api/commands";
import { isCodexOauthAccountEligible } from "@/features/relay/accountStatus";
import { accountCardRoutes } from "@/features/relay/components/accounts/AccountRouteSelector";
import { useRowAction } from "@shared/hooks/useRowAction";
import type { AccountSummary, CandidateRuntimeSnapshot, DefaultServiceTier } from "@/features/relay/api/types";
import { poolRefreshTargets } from "./poolSelectionModel";
import { hasPendingCard } from "@shared/accounts/useCardRefreshes";
import { QuotaEditOrder, useQuotaEditOrder } from "@/features/relay/hooks/useQuotaEditOrder";
import { AccountIdentityToggle } from "@/features/relay/components/accounts/AccountIdentityToggle";
import { PoolMemberEditor } from "@/features/relay/components/PoolMemberEditor";
import { EmptyState, IconButton, useConfirm } from "@/features/relay/components/Ui";
import { formatProviderCreditsSummary } from "@/features/relay/providerCredits";
import { activeRequestCount } from "@/features/relay/routingOrder";
import { memberName, type PoolMember } from "@/features/relay/poolHelpers";
import { updatePoolMembership } from "@/features/relay/poolMembership";
import { useSourceStats } from "@/features/relay/hooks/useSourceStats";
import { useLastActivityMemberKey, useRelayState } from "@/features/relay/state/relayStateContext";
import { rowsInScope, selectionState } from "@shared/collections/collectionHelpers";
import { useIdSelection } from "@shared/hooks/useIdSelection";
import { SelectionControl } from "@shared/ui/SelectionCheck";
import { AccountErrorDialog } from "@/features/relay/components/accounts/AccountErrorDialog";
import { ErrorDetailsDialog } from "@/features/relay/components/ui/ErrorDetailsDialog";
import type { SourceFailure } from "@/features/relay/components/sources/sourceError";
import { PoolSpeedControl } from "./PoolSpeedControl";
import { PoolMemberCard } from "./PoolMemberCard";
import { PoolEconomicsStrip } from "./PoolEconomicsStrip";
import { PoolSelectionActions } from "./PoolSelectionActions";
import { poolMemberKey } from "@shared/pool/poolRotation";
import {
  orderedPoolMembers,
  poolActivityState,
  poolMemberRuntimeStates,
  poolMembersFromRuntime,
  poolMemberStatusCounts,
  poolProviderCreditsSummary,
  poolRoutingAvailability,
} from "./poolMembersModel";

type Member = PoolMember;
const EMPTY_POOL_MEMBERS: Member[] = [];
const EMPTY_RUNTIME_ORDER: CandidateRuntimeSnapshot[] = [];
const EMPTY_VISIBLE_MODELS: string[] = [];

export function PoolMembersView({ offerNewSource, onRoutingPolicy, supportsRoutingSettings }: {
  offerNewSource: boolean; onRoutingPolicy: () => void;
  supportsRoutingSettings: boolean;
}) {
  const { t, i18n } = useTranslation();
  const { mode, runtime, perform, busy, cardRefreshes, accountValueVisible, setAccountValueVisible, codexPoolOauthSelection } = useRelayState();
  const lastActivityMemberKey = useLastActivityMemberKey();
  const confirm = useConfirm();
  const canRefreshQuota = mode === "local";
  const [pendingServiceTier, setPendingServiceTier] = useState<DefaultServiceTier | null>(null);
  const serviceTier = pendingServiceTier ?? runtime?.gateway.defaultServiceTier ?? "standard";
  useEffect(() => {
    if (pendingServiceTier !== null && pendingServiceTier === runtime?.gateway.defaultServiceTier) {
      setPendingServiceTier(null);
    }
  }, [pendingServiceTier, runtime?.gateway.defaultServiceTier]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [focusCost, setFocusCost] = useState(false);
  const openEditor = useCallback((id: string, cost = false) => {
    setFocusCost(cost);
    setSelectedId(id);
  }, []);
  const { selectedIds, clear, deselect, setInScope, retain, toggle } = useIdSelection();
  const [errorDetails, setErrorDetails] = useState<AccountSummary | SourceFailure | null>(null);
  const closeError = () => setErrorDetails(null);
  const poolMembers: Member[] = useMemo(
    () => runtime ? poolMembersFromRuntime(runtime) : EMPTY_POOL_MEMBERS,
    [runtime?.accounts, runtime?.sources],
  );
  const runtimeOrder = runtime?.gateway.routingOrder ?? EMPTY_RUNTIME_ORDER;
  const runtimeByMember = useMemo(
    () => poolMemberRuntimeStates(poolMembers, runtimeOrder),
    [poolMembers, runtimeOrder],
  );
  const memberOrder = runtime?.gateway.poolRotation?.memberOrder;
  const rotationMode = runtime?.gateway.poolRouting?.mode ?? null;
  const members = useMemo(
    () => orderedPoolMembers(poolMembers, memberOrder),
    [poolMembers, memberOrder],
  );
  const { displayItems, holdOrder } = useQuotaEditOrder(members, poolMemberKey);
  const selectedMembers = useMemo(
    () => rowsInScope(members, selectedIds, poolMemberKey),
    [members, selectedIds],
  );
  const { checked, mixed } = selectionState(members.length, selectedMembers.length);
  useEffect(() => retain(poolMembers, poolMemberKey), [poolMembers, retain]);
  useEffect(() => {
    clear();
    setSelectedId(null);
  }, [clear, mode]);
  const providerCredits = useMemo(() => poolProviderCreditsSummary(members), [members]);
  const providerCreditsValue = formatProviderCreditsSummary(providerCredits, i18n.resolvedLanguage ?? i18n.language);
  const visibleModelIds = runtime?.gateway.visibleModelIds ?? EMPTY_VISIBLE_MODELS;
  // Statistics follow inventory facts, not the activity-driven display order.
  const sourceMembers = useMemo(() => poolMembers.filter((member): member is Extract<Member, { kind: "source" }> => member.kind === "source"), [poolMembers]);
  const { stats: sourceStats, refreshSources } = useSourceStats(mode, sourceMembers);
  const {
    activeMembers,
    activeRequestTotal,
    activeModels,
    lastUsedMember,
    lastActivityMember,
  } = useMemo(() => poolActivityState(members, runtimeByMember, runtimeOrder, lastActivityMemberKey), [members, runtimeByMember, runtimeOrder, lastActivityMemberKey]);
  const activeModelList = activeModels
    .map(({ model, requestCount }) => requestCount > 1 ? t("pool.activeModelCount", { model, count: requestCount }) : model)
    .join(" · ");
  const activeRequestSummary = activeRequestTotal > 0
    ? activeModelList
      ? t("pool.activeRequests", { count: activeRequestTotal, models: activeModelList })
      : t("pool.activeRequestsUnknown", { count: activeRequestTotal })
    : null;
  const availability = poolRoutingAvailability(members, visibleModelIds, activeRequestTotal);
  const noAvailableModels = availability === "noModels";
  const stats = poolSummaryStats(poolMemberStatusCounts(members, runtimeByMember), {
    rotation: "pool.memberStatus.rotation", waiting: "pool.waiting",
    errors: "accounts.summary.errors", disabled: "pool.memberStatus.disabled",
  });
  const firstActiveMember = activeMembers[0];
  const idleRouteSummary = noAvailableModels
    ? t("pool.noAvailableModels")
    : (lastActivityMember ?? lastUsedMember)
      ? `${t("pool.lastRoute")}: ${memberName(lastActivityMember ?? lastUsedMember!)}`
      : t(availability === "ready" ? "pool.awaitingRoute" : "pool.priorityEmpty");
  const routingSummary = firstActiveMember
    ? activeMembers.length === 1
      ? `${t("pool.currentRoute")}: ${memberName(firstActiveMember)}`
      : activeMembers.length > 1
        ? t("pool.activeRoutes", { count: activeMembers.length })
        : idleRouteSummary
    : activeMembers.length > 1
      ? t("pool.activeRoutes", { count: activeMembers.length })
      : idleRouteSummary;
  const selected = members.find((member) => poolMemberKey(member) === selectedId) ?? null;
  const remove = useCallback(async (member: Member, ask: boolean) => {
    if (ask) {
      const name = member.kind === "source" ? member.name : member.label;
      if (!await confirm(t("pool.removeMemberConfirm", { name }), { danger: true, confirmLabel: t("pool.removeMember") })) return;
    }
    const ok = await perform(`pool-remove-${member.id}`, () => updatePoolMembership(mode, {
      accountIds: member.kind === "account" ? [member.id] : [],
      sourceIds: member.kind === "source" ? [member.id] : [],
      inPool: false,
    }), "feedback.saved", { backgroundRefresh: true });
    if (ok) setSelectedId(null);
  }, [confirm, mode, perform, t]);
  const refreshable = useMemo(() => poolRefreshTargets(poolMembers), [poolMembers]);
  const refreshableMemberCount = refreshable.accountIds.length + refreshable.sourceIds.length;
  const refreshMembers = useCallback(async (targets: ReturnType<typeof poolRefreshTargets>) => {
    const ids = new Set(targets.sourceIds);
    const sources = sourceMembers.filter(source => source.secretAvailable && ids.has(source.id));
    const results = await Promise.allSettled([
      targets.accountIds.length && mode === "local"
        ? relayCommands.refreshAccountQuotas(targets.accountIds).then(items => {
          const failure = items.find(item => item.status === "failed");
          if (failure) throw failure.error ?? { code: "quota_refresh_failed" };
        }) : undefined,
      refreshSources(sources),
    ]);
    for (const result of results) if (result.status === "rejected") throw result.reason;
  }, [mode, sourceMembers, refreshSources]);
  const refreshSource = useRowAction((id: string) => {
    void perform(`source-data-refresh-${id}`, () => refreshMembers({ accountIds: [], sourceIds: [id] }),
      "feedback.refreshed", { backgroundRefresh: true, refreshOnError: true });
  });
  const refreshQuotas = () => perform("pool-quota-refresh", () => refreshMembers(refreshable), undefined,
    { backgroundRefresh: true, refreshOnError: true });
  const updateServiceTier = async (defaultServiceTier: DefaultServiceTier) => {
    if (mode !== "local" || defaultServiceTier === serviceTier) return;
    setPendingServiceTier(defaultServiceTier);
    const ok = await perform("pool-service-tier",
      () => relayCommands.updateRoutingSettings(runtime?.gateway.maxRetryCandidates ?? 3, defaultServiceTier),
      "feedback.saved", { backgroundRefresh: true, uiLock: false });
    if (!ok) setPendingServiceTier((previousServiceTier) => previousServiceTier === defaultServiceTier ? null : previousServiceTier);
  };
  const selectionBar = useSelectionBar(selectedMembers.length > 0);
  if (!members.length) {
    return (
      <EmptyState
        title={t("pool.emptyTitle")}
        description={t(offerNewSource ? "pool.noAvailableMembersHint" : "pool.emptyDescription")}
      />
    );
  }
  return <>
    <div className="pool-controls workspace-controls" role="group" aria-label={t("pool.controls")}>
      <div className="pool-summary-band">
        <div className="pool-summary relay-status-summary" data-has-provider-credits={providerCreditsValue != null ? "true" : "false"}>
          {stats.map(({ id, label, value, icon, tone }) => (
            <div key={id} role="group" tabIndex={0} aria-label={t(label)} data-relay-tooltip={t(label)} data-tone={tone}>
              {icon}<strong>{value}</strong><span>{t(id === "disabled" ? "accounts.summary.disabled" : label)}</span>
            </div>
          ))}
          {providerCreditsValue != null ? (
            <div role="group" tabIndex={0} aria-label={t("pool.totalProviderCredits")} data-summary="provider-credits" data-relay-tooltip={t("pool.totalProviderCreditsHint")}>
              <Coins aria-hidden />
              <strong>{providerCreditsValue}</strong>
              <span>{t("pool.totalProviderCredits")}</span>
            </div>
          ) : null}
        </div>
        {accountValueVisible ? <PoolEconomicsStrip members={poolMembers} accounts={runtime?.accounts ?? []} /> : null}
      </div>
      <div ref={selectionBar} className="pool-member-toolbar" data-selection={selectedMembers.length > 0}>
        <div className="pool-selection-context">
          <SelectionControl label={t("pool.selectAll")} tooltip={t("pool.selectAllShort")}
            checked={checked} mixed={mixed} disabled={Boolean(busy)}
            onChange={next => setInScope(members.map(poolMemberKey), next)} />
          {selectedMembers.length ? <span className="pool-selected-count" role="status"
            aria-label={t("pool.selectionCount", { count: selectedMembers.length })}
            data-relay-tooltip={t("pool.selectionCount", { count: selectedMembers.length })}>
            <span className="pool-selected-count-full">{t("pool.selectionCount", { count: selectedMembers.length })}</span>
            <span className="pool-selected-count-short" aria-hidden>{selectedMembers.length}</span>
          </span> : <div className="pool-runtime-strip">
            <div className="pool-route-summary">
              <strong className="pool-current-route" data-active={activeRequestTotal > 0} data-relay-tooltip={routingSummary}>{routingSummary}</strong>
            </div>
            <span
              className="pool-active-models"
              aria-hidden={!activeRequestSummary}
              data-active-request-count={activeRequestTotal}
              data-active-models={activeModels.map(({ model, requestCount }) => `${model}:${requestCount}`).join(",")}
              data-relay-tooltip={activeRequestSummary ?? undefined}
            >
              <Cpu aria-hidden />
              <span>{activeRequestSummary}</span>
            </span>
          </div>}
        </div>
        {selectedMembers.length ? <PoolSelectionActions
          members={selectedMembers}
          onClear={clear}
          onRemoved={(removed) => {
            const keys = removed.map(poolMemberKey);
            deselect(keys);
            setSelectedId(id => id && keys.includes(id) ? null : id);
          }}
          onRefresh={refreshMembers}
        /> : <div className="pool-quota-actions">
          <div className="pool-control-group" data-toolbar-group="routing">
            <PoolSpeedControl
              key={mode}
              value={serviceTier}
              disabled={!supportsRoutingSettings}
              saving={pendingServiceTier !== null || busy === "pool-service-tier"}
              onChange={(serviceTier) => void updateServiceTier(serviceTier)}
            />
            <IconButton
              label={t("pool.routingSettings")}
              icon={<SlidersHorizontal aria-hidden />}
              disabled={!supportsRoutingSettings}
              title={!supportsRoutingSettings ? t("common.unsupported") : undefined}
              onClick={onRoutingPolicy}
            />
          </div>
          <div className="pool-control-group" data-toolbar-group="refresh">
            {members.length > 0 ? (
              <IconButton
                className="account-calculation-toggle"
                label={t(accountValueVisible ? "pool.hideCalculation" : "pool.showCalculation")}
                icon={<DollarSign aria-hidden />}
                aria-pressed={accountValueVisible}
                onClick={() => setAccountValueVisible(!accountValueVisible)}
              />
            ) : null}
            {members.some((member) => member.kind === "account" && member.secretAvailable) ? <AccountIdentityToggle /> : null}
            <IconButton
              label={t("pool.refreshQuotas")}
              icon={busy === "pool-quota-refresh" ? <Loader className="spin" /> : <RefreshCw aria-hidden />}
              aria-busy={busy === "pool-quota-refresh"}
              disabled={Boolean(busy) || !canRefreshQuota || !refreshableMemberCount || hasPendingCard(cardRefreshes, refreshable.accountIds)}
              title={!refreshableMemberCount
                ? t("pool.noQuotaMembers")
                : !canRefreshQuota
                  ? t("common.unsupported")
                  : undefined}
              onClick={() => void refreshQuotas()}
            />
          </div>
        </div>}
      </div>
    </div>
    <QuotaEditOrder.Provider value={holdOrder}>
    <div className="pool-member-list" role="list" aria-label={t("pool.members")}>
      {displayItems.map((member) => {
        const memberId = poolMemberKey(member);
        const runtimeState = runtimeByMember.get(memberId);
        const isCurrent = activeRequestCount(runtimeState) > 0;
        const isLastUsed = !isCurrent && lastUsedMember === member;
        return <PoolMemberCard
          key={memberId}
          member={member}
          codexInterface={member.kind === "account" && codexPoolOauthSelection === member.id && isCodexOauthAccountEligible(member)}
          {...(member.kind === "account" ? accountCardRoutes(member, runtime) : {})}
          runtimeState={runtimeState}
          selected={selectedId === memberId}
          checked={selectedIds.has(memberId)}
          onToggleSelected={toggle}
          isLastUsed={isLastUsed}
          sourceState={member.kind === "source" ? sourceStats[member.id] : undefined}
          rotationMode={rotationMode}
          onShowError={setErrorDetails}
          onEdit={openEditor}
          onRemove={remove}
          onRefreshSource={member.kind === "source" ? refreshSource : undefined}
        />;
      })}
    </div>
    </QuotaEditOrder.Provider>
    {selected ? <PoolMemberEditor key={poolMemberKey(selected)} member={selected} focusCost={focusCost} onClose={() => setSelectedId(null)} /> : null}
    {errorDetails && ("summary" in errorDetails
      ? <ErrorDetailsDialog error={errorDetails.error} message={errorDetails.summary} hint={errorDetails.hint} onClose={closeError} />
      : <AccountErrorDialog account={errorDetails} onClose={closeError} />)}
  </>;
}
