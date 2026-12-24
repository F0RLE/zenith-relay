import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import { readRelayPreference, writeRelayPreference } from "@/features/relay/state/relayPreferences";
import {
  Check,
  ChevronDown,
  CloudUpload,
  DollarSign,
  Download,
  GroupByPlan,
  ListMinus,
  ListPlus,
  Loader,
  Network,
  RefreshCw,
  Trash,
  UserRound,
  X,
} from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import type { AccountSummary, CandidateRuntimeSnapshot } from "@/features/relay/api/types";
import {
  refreshAllAccountQuotas,
  type AccountQuotaRefreshReport,
} from "@/features/relay/accountQuotaRefresh";
import { QuotaEditOrder, useQuotaEditOrder } from "@/features/relay/hooks/useQuotaEditOrder";
import { AccountIdentityToggle } from "@/features/relay/components/accounts/AccountIdentityToggle";
import {
  Button,
  EmptyState,
  IconButton,
  OptionMenu,
  AccountPlanBadge,
} from "@/features/relay/components/Ui";
import { formatProviderCreditsSummary, providerCreditsSummary } from "@/features/relay/providerCredits";
import { indexRuntimeCandidates } from "@/features/relay/runtimeCandidateIndex";
import { poolMemberKey } from "@shared/pool/poolRotation";
import { canAccountJoinPool, updatePoolMembership } from "@/features/relay/poolMembership";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { hasPendingCard } from "@shared/accounts/useCardRefreshes";
import { useIdSelection } from "@shared/hooks/useIdSelection";
import { accountMoveTooLarge } from "@shared/accounts/transfer/accountMove";
import { activeInventoryFilterCount } from "@shared/connections/connectionInventory";
import { NoResults } from "./connectionHelpers";
import { ConnectionInventorySummary, ConnectionToolbar } from "./ConnectionControls";
import { AccountErrorDialog } from "@/features/relay/components/accounts/AccountErrorDialog";
import { AccountCard } from "./AccountCard";
import { accountCardRoutes } from "@/features/relay/components/accounts/AccountRouteSelector";
import { accountPlanCounts, accountPlanOptions, accountPlanRows, type AccountPlanRow } from "@/features/relay/accountPlanModel";
import { accountRouteConnections, accountRouteNames, visibleAccounts } from "@/features/relay/accountRoutes";
import { useConnectionAccountRemoval } from "./accountRemoval";
import { useAccountMove } from "./useAccountMove";
import {
  accountCounts,
  accountSelectionState,
  activeAccountPlan,
  filterAndSortAccountRows,
  type AccountAuthFilter,
  type ParticipationFilter,
} from "./accountTableModel";

const EMPTY_ACCOUNTS: AccountSummary[] = [];

export function AccountsTable({
  query,
  onQuery,
  onImport,
  onSignIn,
  onProxy,
  onBulkProxies,
  onExport,
}: {
  query: string;
  onQuery: (queryText: string) => void;
  onImport: (anchor: HTMLElement) => void;
  onSignIn: () => void;
  onProxy: (account: AccountSummary) => void;
  onBulkProxies: (accountIds: string[]) => void;
  onExport: (accountIds: string[], anchor: HTMLElement) => void;
}) {
  const { t, i18n } = useTranslation();
  const membershipPending = useRef(false);
  const {
    mode,
    runtime,
    perform,
    busy,
    cardRefreshes,
    accountValueVisible,
    setAccountValueVisible,
  } = useRelayState();
  const { remove, openDeleteMenu, permanentDeleteMenu } = useConnectionAccountRemoval();
  const move = useAccountMove();
  const { selectedIds: selectedSet, clear, replace, retain, deselect, toggle } = useIdSelection();
  const [planFilter, setPlanFilter] = useState("all");
  const [errorsOnly, setErrorsOnly] = useState(false);
  const [participationFilter, setParticipationFilter] = useState<ParticipationFilter>("all");
  const [authFilter, setAuthFilter] = useState<AccountAuthFilter>("all");
  const [groupByPlan, setGroupByPlan] = useState(() => readRelayPreference("relay.accountsGroupByPlan", "false") === "true");
  const [errorDetails, setErrorDetails] = useState<AccountSummary | null>(null);
  const [quotaReport, setQuotaReport] = useState<AccountQuotaRefreshReport | null>(null);
  const inventory = runtime?.accounts ?? EMPTY_ACCOUNTS;
  const allAccounts = useMemo(() => visibleAccounts(inventory), [inventory]);
  const { get: runtimeFor, positions: runtimePosition } = indexRuntimeCandidates(runtime?.gateway.routingOrder);
  const unknownPlanLabel = t("common.unknown");
  const rows = useMemo(() => accountPlanRows(allAccounts, inventory, unknownPlanLabel), [allAccounts, inventory, unknownPlanLabel]);
  const plans = useMemo(() => accountPlanOptions(rows), [rows]);
  const { errorCount, inPoolCount, disabledCount, authCounts } = useMemo(() => accountCounts(allAccounts), [allAccounts]);
  const providerCredits = useMemo(() => providerCreditsSummary(allAccounts), [allAccounts]);
  const providerCreditsValue = formatProviderCreditsSummary(providerCredits, i18n.resolvedLanguage ?? i18n.language);
  const runtimeByAccount = useMemo(() => new Map(allAccounts.map((account) => [
    account.id,
    account.inPool ? runtimeFor(poolMemberKey({ kind: "account", id: account.id })) : undefined,
  ])), [allAccounts, runtimeFor]);
  const activePlan = useMemo(() => activeAccountPlan(planFilter, plans), [planFilter, plans]);
  useEffect(() => retain(allAccounts), [allAccounts, retain]);
  useEffect(() => { clear(); setPlanFilter("all"); setErrorsOnly(false); setParticipationFilter("all"); setAuthFilter("all"); }, [clear, mode]);
  useEffect(() => {
    if (errorsOnly && !errorCount) {
      clear();
      setErrorsOnly(false);
    }
  }, [clear, errorCount, errorsOnly]);
  const canRefreshQuota = mode === "local";
  const visibleRows = useMemo(() => filterAndSortAccountRows(
    rows,
    query,
    activePlan,
    participationFilter,
    groupByPlan,
    runtimePosition,
    authFilter,
    errorsOnly,
  ), [activePlan, authFilter, errorsOnly, groupByPlan, participationFilter, query, rows, runtimePosition]);
  const accounts = useMemo(() => visibleRows.map(({ account }) => account), [visibleRows]);
  const activeFilters = activeInventoryFilterCount([participationFilter, activePlan, authFilter]);
  const filtersActive = errorsOnly || Boolean(query.trim()) || activeFilters > 0;
  const filtersHideAccounts = filtersActive && accounts.length !== allAccounts.length;
  const {
    selectedAccounts,
    selectedCount,
    selectedRecoveryRequired,
    selectedIds,
    canIncludeSelected,
    canExcludeSelected,
    allSelected,
  } = useMemo(() => accountSelectionState(accounts, selectedSet), [accounts, selectedSet]);
  const moveTooLarge = move.available && accountMoveTooLarge(selectedAccounts,
    account => accountRouteConnections(account, inventory).length);
  const visiblePlanCounts = useMemo(() => groupByPlan ? accountPlanCounts(visibleRows) : null, [groupByPlan, visibleRows]);
  const authFilterOptions = useMemo(() => (["all", "codex", "excel_bps", "siwc"] as const).map((value) => {
    const method = value === "all" ? t("accounts.allMethods") : accountRouteNames[value];
    const count = value === "all" ? allAccounts.length : authCounts.get(value) ?? 0;
    return { value, label: t("accounts.authFilterOption", { method, count }), shortLabel: `${t("accounts.authMethod")}: ${method}` };
  }), [allAccounts.length, authCounts, t]);
  const participationOptions = useMemo(() => (["all", "included", "excluded"] as const).map((participationFilterValue) => {
    const count = participationFilterValue === "all" ? allAccounts.length : participationFilterValue === "included" ? inPoolCount : allAccounts.length - inPoolCount;
    const participationLabel = t(`accounts.participation.${participationFilterValue}`);
    return { value: participationFilterValue, label: t("accounts.participationFilterOption", { state: participationLabel, count }), shortLabel: `${t("accounts.poolParticipation")}: ${participationLabel}` };
  }), [allAccounts.length, inPoolCount, t]);
  const planFilterOptions = useMemo(() => [
    { value: "all", label: t("accounts.planFilterOption", { plan: t("accounts.allPlans"), count: allAccounts.length }), shortLabel: `${t("accounts.plan")}: ${t("accounts.allPlans")}` },
    ...plans.map((plan) => ({ value: plan.id, label: t("accounts.planFilterOption", { plan: plan.label, count: plan.count }), shortLabel: `${t("accounts.plan")}: ${plan.label}` })),
  ], [allAccounts.length, plans, t]);
  const resumeMove = move.pending ? (
    <Button variant="secondary" disabled={Boolean(busy)} onClick={() => void (move.canResume ? move.run([]) : move.reload())}>
      {t(move.canResume ? "accountMove.resume" : "accountMove.reconnect", { server: move.pending.origin })}
    </Button>
  ) : null;
  if (!runtime?.accounts.length) {
    return (
      <EmptyState
        title={t("accounts.emptyTitle")}
        description={t("accounts.emptyDescription")}
        action={(
          <div className="inline-actions">
            {resumeMove}
            {mode === "local" ? <Button variant="primary" onClick={onSignIn}>{t("accounts.signIn")}</Button> : null}
            <Button
              variant={mode === "local" ? "secondary" : "primary"}
              aria-haspopup="menu"
              onClick={event => onImport(event.currentTarget)}
            >
              {t("accounts.import")}
            </Button>
          </div>
        )}
      />
    );
  }
  const toggleAllVisible = (checked: boolean) => replace(checked ? accounts.map(account => account.id) : []);
  const togglePlanGrouping = () => setGroupByPlan((previousGroupByPlan) => {
    writeRelayPreference("relay.accountsGroupByPlan", String(!previousGroupByPlan));
    return !previousGroupByPlan;
  });
  const updateSelectedParticipation = async (participate: boolean) => {
    if (membershipPending.current) return;
    membershipPending.current = true;
    const accountsToUpdate = [...selectedAccounts];
    try {
      const accountIds = accountsToUpdate
        .filter((account) => (!participate || canAccountJoinPool(account)) && account.inPool !== participate)
        .map((account) => account.id);
      if (!accountIds.length) return;
      const ok = await perform("pool-membership-bulk", () => updatePoolMembership(mode, { accountIds, sourceIds: [], inPool: participate }), "feedback.saved", { backgroundRefresh: true });
      if (ok) deselect(accountIds);
    } finally {
      membershipPending.current = false;
    }
  };
  const deleteSelected = async (permanently = false) => {
    const accountIds = selectedAccounts.map((account) => account.id);
    if (await remove(accountIds, permanently, "delete-selected-accounts", Boolean(selectedRecoveryRequired))) deselect(accountIds);
  };
  const refreshAllQuotas = async () => {
    let report: AccountQuotaRefreshReport | null = null;
    const ok = await perform("quota-all", async () => {
      report = await refreshAllAccountQuotas(mode);
    }, undefined, { backgroundRefresh: true });
    if (ok && report) setQuotaReport(report);
  };
  return (
    <>
    <div className="connection-controls connections-account-controls" data-layout="accounts">
      <ConnectionInventorySummary
        className="connections-account-summary"
        label={t("accounts.summary.label")}
        totalIcon={<UserRound aria-hidden />}
        totalCount={allAccounts.length}
        inPoolCount={inPoolCount}
        errorCount={errorCount}
        errorFilter={{ active: errorsOnly, toggle: () => { clear(); setErrorsOnly(!errorsOnly); } }}
        disabledCount={disabledCount}
        credits={providerCreditsValue}
      />
      <ConnectionToolbar
        query={query}
        onQuery={onQuery}
        selectAll={{
          label: t("accounts.selectAll"),
          checked: allSelected,
          mixed: selectedCount > 0 && !allSelected,
          disabled: !accounts.length,
          onChange: toggleAllVisible,
        }}
        filterToggle={{ label: t("usage.moreFilters"), active: activeFilters }}
        filters={
          <>
            <OptionMenu
              className="account-filter-menu" fitContent
              label={t("accounts.filterByParticipation")}
              value={participationFilter}
              options={participationOptions}
              onChange={(participationValue) => {
                clear();
                setParticipationFilter(participationValue as ParticipationFilter);
              }}
            />
            {plans.length > 1 ? (
              <OptionMenu
                className="account-filter-menu" fitContent
                label={t("accounts.filterByPlan")}
                value={activePlan}
                options={planFilterOptions}
                onChange={(planId) => {
                  clear();
                  setPlanFilter(planId);
                }}
              />
            ) : null}
            <OptionMenu
              className="account-filter-menu" fitContent
              label={t("accounts.filterByAuthMethod")}
              value={authFilter}
              options={authFilterOptions}
              onChange={(value) => {
                clear();
                setAuthFilter(value as AccountAuthFilter);
              }}
            />
          </>
        }
        selection={selectedCount ? {
          count: selectedCount,
          actions: <>
            {canIncludeSelected ? (
              <IconButton
                label={t("accounts.includeSelectedInPool")}
                icon={busy === "pool-membership-bulk" ? <Loader className="spin" /> : <ListPlus aria-hidden />}
                disabled={busy === "pool-membership-bulk"}
                onClick={() => void updateSelectedParticipation(true)}
              />
            ) : null}
            {canExcludeSelected ? (
              <IconButton
                label={t("accounts.excludeSelectedFromPool")}
                icon={busy === "pool-membership-bulk" ? <Loader className="spin" /> : <ListMinus aria-hidden />}
                disabled={busy === "pool-membership-bulk"}
                onClick={() => void updateSelectedParticipation(false)}
              />
            ) : null}
            <Button
              className="transfer-trigger transfer-export-trigger"
              variant="ghost"
              aria-label={t("accounts.exportSelected", { count: selectedCount })}
              icon={<Download aria-hidden />}
              aria-haspopup="menu"
              onClick={event => onExport(selectedIds, event.currentTarget)}
            >{t("common.export")} · {selectedCount}<ChevronDown aria-hidden /></Button>
            {move.available && <IconButton
              label={t("accountMove.toServer")}
              icon={move.moving ? <Loader className="spin" /> : <CloudUpload aria-hidden />}
              aria-haspopup="dialog"
              title={moveTooLarge ? t("errors.account_move_invalid") : t("accountMove.toServer")}
              disabled={Boolean(busy) || moveTooLarge || selectedRecoveryRequired}
              onClick={() => void move.run(selectedIds).then(ok => { if (ok) deselect(selectedIds); })}
            />}
            <IconButton
              label={t("proxies.assignBulk")}
              icon={<Network aria-hidden />}
              aria-haspopup="dialog"
              onClick={() => onBulkProxies(selectedIds)}
            />
            <IconButton
              className="danger"
              data-relay-context-action
              label={t("accounts.deleteSelected")}
              icon={busy === "delete-selected-accounts" ? <Loader className="spin" /> : <Trash />}
              disabled={Boolean(busy)}
              title={t("trash.deleteHint")}
              onClick={() => void deleteSelected()}
              onContextMenu={(event) => openDeleteMenu(event, () => void deleteSelected(true))}
            />
            <IconButton label={t("accounts.clearSelection")} icon={<X aria-hidden />} onClick={clear} />
          </>,
        } : null}
        actions={
          <>
            {allAccounts.length > 1 ? (
              <IconButton
                label={t("accounts.groupByPlan")}
                icon={<GroupByPlan />}
                aria-pressed={groupByPlan}
                onClick={togglePlanGrouping}
              />
            ) : null}
            <IconButton
              label={t(accountValueVisible ? "pool.hideCalculation" : "pool.showCalculation")}
              icon={<DollarSign aria-hidden />}
              aria-pressed={accountValueVisible}
              onClick={() => setAccountValueVisible(!accountValueVisible)}
            />
            {allAccounts.some((account) => account.secretAvailable) ? <AccountIdentityToggle /> : null}
            {canRefreshQuota ? (
              <IconButton
                label={t("accounts.refreshAll")}
                icon={busy === "quota-all" ? <Loader className="spin" /> : <RefreshCw aria-hidden />}
                aria-busy={busy === "quota-all"}
                disabled={Boolean(busy) || hasPendingCard(cardRefreshes)}
                onClick={() => void refreshAllQuotas()}
              />
            ) : null}
          </>
        }
      />
    </div>
    {resumeMove && <div className="inline-actions">{resumeMove}</div>}
    {quotaReport ? <AccountQuotaReport report={quotaReport} onClose={() => setQuotaReport(null)} /> : null}
    {filtersHideAccounts ? (
      <div className="account-filter-summary" role="status" aria-live="polite">
        <span>{t("accounts.filterSummary", { visible: accounts.length, total: allAccounts.length })}</span>
        <button
          type="button"
          onClick={() => {
            clear();
            onQuery("");
            setPlanFilter("all");
            setErrorsOnly(false);
            setParticipationFilter("all");
            setAuthFilter("all");
          }}
        >
          <X aria-hidden />
          <span>{t("accounts.clearFilters")}</span>
        </button>
      </div>
    ) : null}
    {accounts.length ? (
      <AccountList
        rows={visibleRows}
        planCounts={visiblePlanCounts}
        selected={selectedSet}
        runtimeByAccount={runtimeByAccount}
        onToggleSelected={toggle}
        onShowError={setErrorDetails}
        onProxy={onProxy}
        onExport={onExport}
      />
    ) : <NoResults />}
    {permanentDeleteMenu}
    {errorDetails ? <AccountErrorDialog account={errorDetails} onClose={() => setErrorDetails(null)} /> : null}
    </>
  );
}

function AccountQuotaReport({ report, onClose }: { report: AccountQuotaRefreshReport; onClose: () => void }) {
  const { t } = useTranslation();
  return (
    <div className={`account-quota-report${report.failed ? " has-errors" : ""}`} role="status">
      <Check aria-hidden />
      <span>{t(report.skipped ? "accounts.quotaRefreshReportSkipped" : "accounts.quotaRefreshReport", report)}</span>
      <button type="button" aria-label={t("common.close")} onClick={onClose}>
        <X aria-hidden />
      </button>
    </div>
  );
}

const accountRowKey = ({ account }: AccountPlanRow) => account.id;

function AccountList({
  rows,
  planCounts,
  selected,
  runtimeByAccount,
  onToggleSelected,
  onShowError,
  onProxy,
  onExport,
}: {
  rows: readonly AccountPlanRow[];
  planCounts: ReturnType<typeof accountPlanCounts> | null;
  selected: ReadonlySet<string>;
  runtimeByAccount: ReadonlyMap<string, CandidateRuntimeSnapshot | undefined>;
  onToggleSelected: (accountId: string) => void;
  onShowError: (account: AccountSummary) => void;
  onProxy: (account: AccountSummary) => void;
  onExport: (accountIds: string[], anchor: HTMLElement) => void;
}) {
  const { t } = useTranslation();
  const unknownPlan = t("common.unknown");
  const { runtime } = useRelayState();
  const { displayItems, holdOrder } = useQuotaEditOrder(rows, accountRowKey);
  return (
    <QuotaEditOrder.Provider value={holdOrder}>
    <div className="account-list" role="list" aria-label={t("connections.accounts")}>
      {displayItems.map(({ account, plan, planType }, index) => (
        <Fragment key={account.id}>
          {planCounts && plan.id !== displayItems[index - 1]?.plan.id ? (
            <div className="account-plan-group-heading" role="presentation">
              <AccountPlanBadge planType={planType} unknown={unknownPlan} />
              <span>{t("accounts.groupCount", { count: planCounts.get(plan.id)?.count ?? 0 })}</span>
            </div>
          ) : null}
          <AccountCard
            account={account}
            {...accountCardRoutes(account, runtime)}
            selected={selected.has(account.id)}
            runtimeState={account.inPool ? runtimeByAccount.get(account.id) : undefined}
            onToggleSelected={onToggleSelected}
            onShowError={onShowError}
            onProxy={onProxy}
            onExport={onExport}
          />
        </Fragment>
      ))}
    </div>
    </QuotaEditOrder.Provider>
  );
}
