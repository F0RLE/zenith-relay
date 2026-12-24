import { useEffect, useMemo, useState, type Dispatch, type SetStateAction } from "react";
import { connectionActions } from "@shared/connections/connectionActions";
import { ArrowUpDown, Cloud, DollarSign, ExternalLink, ListMinus, ListPlus, Pause, Pencil, RefreshCw, X } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { relayCommands } from "@/features/relay/api/commands";
import type { CandidateRuntimeSnapshot, SourceSummary } from "@/features/relay/api/types";
import { ApplicationPickerDialog } from "@/features/relay/components/ApplicationPickerDialog";
import { SourceStatsPanel } from "@/features/relay/components/sources/SourceStatsPanel";
import { ActionMenu, ActionMenuItem, EmptyState, IconButton, OptionMenu, StatusIcon, useConfirm } from "@/features/relay/components/Ui";
import { ErrorDetailsDialog } from "@/features/relay/components/ui/ErrorDetailsDialog";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { clearPendingValues, reconcilePendingValues, rememberPendingValues } from "@/features/relay/state/pendingValues";
import { rowsInScope, selectionState } from "@shared/collections/collectionHelpers";
import { useIdSelection } from "@shared/hooks/useIdSelection";
import { sourceCardTone } from "@shared/connections/connectionStatus";
import { cardIndicatorTone } from "@/features/relay/accountStatus";
import { candidateRetryHint } from "@/features/relay/poolFormatting";
import { NoResults } from "./connectionHelpers";
import { ConnectionInventorySummary, ConnectionToolbar } from "./ConnectionControls";
import { upcomingModelRetries } from "@/features/relay/routingOrder";
import { indexRuntimeCandidates } from "@/features/relay/runtimeCandidateIndex";
import { poolMemberKey } from "@shared/pool/poolRotation";
import { updatePoolMembership } from "@/features/relay/poolMembership";
import { useRelativeTimeClock } from "@shared/hooks/useRelativeTimeClock";
import { useSourceStats } from "@/features/relay/hooks/useSourceStats";
import { ConnectionCard } from "./ConnectionCard";
import { filterAndSortSources, sourceListProtocols, sourceStatus, type SourceSortKey, type SourceSortDirection } from "./sourceListModel";
import { sourceErrorDetails } from "@/features/relay/components/sources/sourceError";
import { inventoryCounts, inventoryFilters, isInventoryFilter, matchesInventoryFilter, type InventoryFilter } from "@shared/connections/connectionInventory";

const EMPTY_SOURCES: SourceSummary[] = [];
const EMPTY_RUNTIME_ORDER: CandidateRuntimeSnapshot[] = [];

export function SourcesList({ query, onQuery, onEdit }: {
  query: string;
  onQuery: (query: string) => void;
  onEdit: (source: SourceSummary) => void;
}) {
  const { t } = useTranslation();
  const { mode, runtime, perform, activateCodexProfile, busy } = useRelayState();
  const confirm = useConfirm();
  const [sort, setSort] = useState<{ key: SourceSortKey; direction: SourceSortDirection }>({ key: "runtime", direction: "asc" });
  const [filter, setFilter] = useState<InventoryFilter>("all");
  const [financeVisible, setFinanceVisible] = useState(true);
  const [pendingPool, setPendingPool] = useState<Record<string, boolean>>({});
  const [pendingEnabled, setPendingEnabled] = useState<Record<string, boolean>>({});
  const [launchSourceId, setLaunchSourceId] = useState<string | null>(null);
  const { selectedIds, clear, setInScope, deselect, retain, toggle } = useIdSelection();
  const [errorDetails, setErrorDetails] = useState<ReturnType<typeof sourceErrorDetails>>(null);
  const sourcesSnapshot = runtime?.sources ?? EMPTY_SOURCES;
  const { stats: sourceStats, refreshSources } = useSourceStats(mode, sourcesSnapshot);
  const refreshData = (sources: readonly SourceSummary[], operation = "sources-refresh-all") =>
    perform(operation, () => refreshSources(sources, true), undefined, { backgroundRefresh: true, refreshOnError: true });
  useEffect(() => {
    clear();
    setFilter("all");
    setErrorDetails(null);
    setLaunchSourceId(null);
    setPendingPool({});
    setPendingEnabled({});
  }, [clear, mode]);
  const membershipSignature = sourcesSnapshot.map((source) => `${source.id}:${source.inPool}:${source.enabled}`).join("|");
  useEffect(() => {
    const options = { dropMissing: true };
    setPendingPool(previous => reconcilePendingValues(previous, sourcesSnapshot, source => source.inPool, options));
    setPendingEnabled(previous => reconcilePendingValues(previous, sourcesSnapshot, source => source.enabled, options));
  }, [membershipSignature]);
  const runtimeOrder = runtime?.gateway.routingOrder ?? EMPTY_RUNTIME_ORDER;
  const { get: runtimeFor, positions: runtimePosition } = indexRuntimeCandidates(runtimeOrder);
  const retryTimestamps = useMemo(() => runtimeOrder
    .flatMap((candidate) => candidate.kind === "api_source" ? [candidate.nextRetryAtMs] : []), [runtimeOrder]);
  const nowMs = useRelativeTimeClock(retryTimestamps);
  const sourceStates = useMemo(() => new Map(sourcesSnapshot.map(source => {
    const inPool = pendingPool[source.id] ?? source.inPool;
    const enabled = pendingEnabled[source.id] ?? source.enabled;
    const runtimeState = inPool ? runtimeFor(poolMemberKey({ kind: "source", id: source.id })) : undefined;
    const status = sourceStatus(source, runtimeState, nowMs, enabled);
    return [source.id, { inPool, enabled, runtimeState, status, paused: !enabled, error: status.tone === "error" }] as const;
  })), [nowMs, pendingEnabled, pendingPool, runtimeFor, sourcesSnapshot]);
  const filteredSources = useMemo(() => filter === "all" ? sourcesSnapshot
    : sourcesSnapshot.filter(source => matchesInventoryFilter(sourceStates.get(source.id)!, filter)),
  [filter, sourceStates, sourcesSnapshot]);
  const sources = useMemo(
    () => filterAndSortSources(filteredSources, query, sort.key, sort.direction, runtimePosition),
    [filteredSources, query, runtimePosition, sort.direction, sort.key],
  );
  useEffect(() => {
    // Bulk source actions are scoped to the filtered list.
    retain(sources);
  }, [retain, sources]);
  const selectedSources = useMemo(
    () => rowsInScope(sources, selectedIds, source => source.id),
    [selectedIds, sources],
  );
  const { checked, mixed } = selectionState(sources.length, selectedSources.length);
  if (!runtime?.sources.length) {
    return <EmptyState title={t("sources.emptyTitle")} description={t("sources.emptyDescription")} />;
  }
  const localSource = mode === "local";
  const { inPool: inPoolCount, disabled: disabledCount, withErrors: errorCount } = inventoryCounts(sourceStates.values(), state => state);
  const launchSource = launchSourceId ? sourcesSnapshot.find((source) => source.id === launchSourceId) ?? null : null;
  const stateLabels = { all: t("sources.allStates"), pool: t("accounts.summary.inPool"), outside: t("sources.outsidePool"),
    error: t("accounts.summary.errors"), disabled: t("accounts.summary.disabled") } satisfies Record<InventoryFilter, string>;
  const sortLabels: Record<SourceSortKey, string> = {
    runtime: t("sources.sortDefault"), status: t("common.status"), name: t("common.name"), server: t("sources.host"), models: t("common.models"),
  };
  const sortOptions = Object.entries(sortLabels).map(([value, label]) => ({ value, label }));
  if (sort.key !== "runtime") sortOptions.push({
    value: "reverse",
    label: t(sort.direction === "asc" ? "sources.sortDescending" : "sources.sortAscending", { column: sortLabels[sort.key] }),
  });
  const saveSourceFlags = (
    setPending: Dispatch<SetStateAction<Record<string, boolean>>>,
    sourceIds: readonly string[],
    value: boolean,
    operation: string,
    save: () => Promise<unknown>,
  ) => {
    setPending(previous => rememberPendingValues(previous, sourceIds, value));
    return perform(operation, save, "feedback.saved", { backgroundRefresh: true }).then(ok => {
      if (!ok) setPending(previous => clearPendingValues(previous, sourceIds, value));
      return ok;
    });
  };
  const updateParticipation = (sourceIds: string[], inPool: boolean, operation: string) => saveSourceFlags(
    setPendingPool, sourceIds, inPool, operation,
    () => updatePoolMembership(mode, { accountIds: [], sourceIds, inPool }),
  );
  const updateEnabled = (source: SourceSummary, enabled: boolean) => saveSourceFlags(
    setPendingEnabled, [source.id], enabled, `toggle-${source.id}`,
    () => relayCommands.setSourceEnabled(source.id, enabled),
  );
  const updateSelectedParticipation = (inPool: boolean) => {
    const sourceIds = selectedSources
      .filter((source) => (pendingPool[source.id] ?? source.inPool) !== inPool)
      .map((source) => source.id);
    if (sourceIds.length) void updateParticipation(sourceIds, inPool, "sources-pool-selected");
  };
  const updateSelectedEnabled = (enabled: boolean) => {
    const targets = selectedSources.filter(source => (pendingEnabled[source.id] ?? source.enabled) !== enabled);
    if (targets.length) void perform("sources-enabled-selected", async () => {
      for (const { id } of targets) await relayCommands.setSourceEnabled(id, enabled);
    }, "feedback.saved", { refreshOnError: true });
  };
  const deleteSelected = async () => {
    if (!selectedSources.length || !await confirm(t("sources.deleteSelectedConfirm", { count: selectedSources.length }), { danger: true })) return;
    await perform("sources-delete-selected", async () => {
      for (const { id } of selectedSources) {
        await relayCommands.deleteSource(id);
        deselect([id]);
      }
    }, "feedback.deleted", { refreshOnError: true });
  };
  return (
    <div className="sources-workspace">
      <div className="connection-controls sources-controls">
        <ConnectionInventorySummary
          label={t("sources.summaryLabel")}
          totalIcon={<Cloud aria-hidden />}
          totalCount={sourcesSnapshot.length}
          inPoolCount={inPoolCount}
          errorCount={errorCount}
          disabledCount={disabledCount}
        />
        <ConnectionToolbar
          query={query}
          onQuery={onQuery}
          selectAll={{
            label: t("sources.selectVisible"),
            checked,
            mixed,
            disabled: !sources.length || Boolean(busy),
            onChange: (value) => setInScope(sources.map(source => source.id), value),
          }}
          filters={<OptionMenu className="source-state-menu" label={t("common.status")} value={filter}
            options={inventoryFilters.map(value => ({ value, label: stateLabels[value] }))}
            onChange={value => { if (isInventoryFilter(value)) setFilter(value); }} fitContent />}
          actions={<>
            <OptionMenu className="source-order-menu connection-icon-menu" label={t("sources.sortLabel")} value={sort.key}
              icon={<ArrowUpDown />} iconOnly fitContent options={sortOptions}
              onChange={(value) => setSort(previous => value === "reverse"
                ? { ...previous, direction: previous.direction === "asc" ? "desc" : "asc" }
                : { key: value as SourceSortKey, direction: "asc" })} />
            <IconButton label={t("sources.sourceFinances")}
              title={t(financeVisible ? "sources.hideSourceFinances" : "sources.sourceFinances")}
              icon={<DollarSign aria-hidden />} aria-pressed={financeVisible} onClick={() => setFinanceVisible(visible => !visible)} />
            <IconButton label={t("sources.refreshData")} icon={<RefreshCw aria-hidden />} busy={busy === "sources-refresh-all"} disabled={Boolean(busy)} onClick={() => void refreshData(sourcesSnapshot)} />
          </>}
          selection={selectedSources.length ? {
            count: selectedSources.length,
            actions: <>
              <IconButton label={t("sources.addToPoolAction")} icon={<ListPlus aria-hidden />} disabled={Boolean(busy) || selectedSources.every((source) => sourceStates.get(source.id)!.inPool)} onClick={() => void updateSelectedParticipation(true)} />
              <IconButton label={t("sources.removeFromPoolAction")} icon={<ListMinus aria-hidden />} disabled={Boolean(busy) || selectedSources.every((source) => !sourceStates.get(source.id)!.inPool)} onClick={() => void updateSelectedParticipation(false)} />
              <ActionMenu label={t("common.actions")}>
                <ActionMenuItem icon={connectionActions.refresh} disabled={Boolean(busy)} onClick={() => void refreshData(selectedSources)}>{t("sources.refreshData")}</ActionMenuItem>
                <ActionMenuItem icon={connectionActions.resume} disabled={Boolean(busy) || selectedSources.every((source) => sourceStates.get(source.id)!.enabled)} onClick={() => updateSelectedEnabled(true)}>{t("common.enable")}</ActionMenuItem>
                <ActionMenuItem icon={connectionActions.pause} disabled={Boolean(busy) || selectedSources.every((source) => !sourceStates.get(source.id)!.enabled)} onClick={() => updateSelectedEnabled(false)}>{t("common.disable")}</ActionMenuItem>
                <ActionMenuItem danger icon={connectionActions.trash} disabled={Boolean(busy)} onClick={() => void deleteSelected()}>{t("common.delete")}</ActionMenuItem>
              </ActionMenu>
              <IconButton label={t("accounts.clearSelection")} icon={<X aria-hidden />} disabled={Boolean(busy)} onClick={clear} />
            </>,
          } : null}
        />
      </div>
        {!sources.length ? <NoResults /> : null}
        <div className="account-list source-cards" role="list">{sources.map((source) => {
          const sourceState = sourceStats[source.id];
          const { inPool, enabled, runtimeState, status } = sourceStates.get(source.id)!;
          const isSelected = selectedIds.has(source.id);
          const supportsNative = localSource && sourceListProtocols(source).nativeProtocols.size > 0;
          const launchDisabled = !supportsNative || !enabled || !source.secretAvailable || Boolean(busy);
          const launchTitle = !supportsNative ? t("sources.launchNativeOnly")
            : !enabled || !source.secretAvailable ? t("sources.launchUnavailable") : t("sources.launch");
          const modelRetries = upcomingModelRetries(runtimeState, nowMs);
          const runtimeHint = candidateRetryHint(runtimeState, modelRetries, nowMs, t);
          const failure = sourceErrorDetails(source.lastErrorCode, t, source.catalogIssue);
          const indicatorTone = cardIndicatorTone(sourceCardTone(status.tone, inPool), runtimeState, nowMs, modelRetries.length > 0);
          const statusLabel = status.key === "catalogRefreshFailed" ? t("errors.source_refresh_partial")
            : t(indicatorTone === "saved" ? "sources.status.saved" : `sources.status.${status.key}`);
          const skipSummary = (status.key === "paymentRequired" && runtimeHint) || failure?.summary === statusLabel;
          const indicatorLabel = [statusLabel, runtimeHint, skipSummary ? null : failure?.summary].filter(Boolean).join(" · ");
          return <ConnectionCard
            key={source.id}
            className="source-card"
            data-source-id={source.id}
            data-enabled={enabled}
            data-in-pool={inPool}
            data-selected={isSelected}
            label={source.name}
            selected={isSelected}
            selectionDisabled={Boolean(busy)}
            onToggleSelected={() => toggle(source.id)}
            icon={failure
              ? <IconButton
                className="account-kind-icon connection-card-indicator"
                data-status={indicatorTone}
                label={`${t("feedback.errorDetails")}: ${status.key === "paymentRequired" ? statusLabel : failure.summary}`}
                title={indicatorLabel}
                icon={<Cloud aria-hidden />}
                onClick={() => setErrorDetails(failure)}
              />
              : <StatusIcon className="account-kind-icon connection-card-indicator" status={indicatorTone} label={indicatorLabel}>
                {indicatorTone === "disabled" ? <Pause aria-hidden /> : <Cloud aria-hidden />}
              </StatusIcon>}
            details={<div className="source-card-host" data-relay-tooltip={source.baseUrl}><span>{source.baseUrl}</span></div>}
            menu={
              <ActionMenu className="account-row-menu">
                <ActionMenuItem icon={<Pencil aria-hidden />} disabled={Boolean(busy)}
                  aria-haspopup="dialog" onClick={(event) => {
                    event.currentTarget.closest("details")?.querySelector("summary")?.focus({ preventScroll: true });
                    onEdit(source);
                  }}>
                  {t("common.edit")}
                </ActionMenuItem>
                <ActionMenuItem
                  icon={enabled ? connectionActions.pause : connectionActions.resume}
                  disabled={Boolean(busy)}
                  onClick={() => void updateEnabled(source, !enabled)}
                >
                  {enabled ? t("common.disable") : t("common.enable")}
                </ActionMenuItem>
                <ActionMenuItem
                  danger
                  icon={connectionActions.trash}
                  disabled={Boolean(busy)}
                  onClick={() => void confirm(t("sources.deleteConfirm"), { danger: true }).then((accepted) => accepted && perform(
                    `delete-${source.id}`,
                    () => relayCommands.deleteSource(source.id),
                    "feedback.deleted",
                    { backgroundRefresh: true },
                  ))}
                >
                  {t("common.delete")}
                </ActionMenuItem>
              </ActionMenu>
            }
            actions={<>
              <IconButton
                className="source-membership-button"
                label={t(inPool ? "sources.removeFromPoolAction" : "sources.addToPoolAction")}
                icon={inPool ? <ListMinus aria-hidden /> : <ListPlus aria-hidden />}
                disabled={Boolean(busy)}
                onClick={() => void updateParticipation([source.id], !inPool, `source-pool-${source.id}`)}
              />
              <IconButton
                label={t("sources.refreshData")}
                icon={<RefreshCw aria-hidden />}
                busy={busy === `source-refresh-${source.id}`}
                disabled={Boolean(busy) || !source.secretAvailable}
                onClick={() => void refreshData([source], `source-refresh-${source.id}`)}
              />
              {localSource && <IconButton
                label={t("sources.launch")}
                title={launchTitle}
                icon={<ExternalLink />}
                aria-haspopup="dialog"
                disabled={launchDisabled}
                onClick={() => setLaunchSourceId(source.id)}
              />}
            </>}
          >
            <SourceStatsPanel source={source} {...(sourceState ? { state: sourceState } : {})} connectionCard={{ financeVisible }} />
          </ConnectionCard>;
        })}</div>
      {errorDetails ? <ErrorDetailsDialog error={errorDetails.error} message={errorDetails.summary} hint={errorDetails.hint}
        onClose={() => setErrorDetails(null)} /> : null}
      {launchSource ? <ApplicationPickerDialog
        title={t("sources.launchPickerTitle")}
        chatGPTDisabled={!sourceListProtocols(launchSource).nativeProtocols.has("responses")}
        onClose={() => setLaunchSourceId(null)}
        onChatGPT={() => {
          void activateCodexProfile(`launch-source-${launchSource.id}`, () => relayCommands.launchCodexSource(launchSource.id), true)
            .then((activated) => { if (activated) localStorage.setItem("relay.directSourceId", launchSource.id); });
        }}
        onOpenCode={() => {
          void perform(`launch-source-${launchSource.id}`, () => relayCommands.launchOpenCodeSource(launchSource.id), "feedback.launched", { backgroundRefresh: true })
            .then((launched) => { if (launched) localStorage.setItem("relay.directSourceId", launchSource.id); });
        }}
      /> : null}
    </div>
  );
}
