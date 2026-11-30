import { useEffect, useMemo, useRef, useState } from "react";
import { ArrowDownUp, CircleAlert, CircleCheck, CirclePause, Cloud, DollarSign, ListMinus, ListPlus, Pencil, Play, Plus, Power, RefreshCw, Search, Trash2, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { relayCommands } from "../../api/commands";
import type { CandidateRuntimeSnapshot, SourceSummary } from "../../api/types";
import { ApplicationPickerDialog } from "../../components/ApplicationPickerDialog";
import { SourceStatsPanel } from "../../components/SourceStatsPanel";
import { ActionMenu, ActionMenuItem, Button, EmptyState, ErrorDetailsDialog, IconButton, OptionMenu, StatusIcon, useConfirm } from "../../components/Ui";
import type { FeedbackError } from "../../state/feedback";
import { useRelayState } from "../../state/RelayStateProvider";
import { retainSelectedIds, setVisibleIdsSelected, toggleSelectedId } from "../../state/selectionModel";
import { candidateRetryHint } from "../../poolFormatting";
import { NoResults } from "./connectionHelpers";
import { routingOrderPositions, upcomingModelRetries } from "../../routingOrder";
import { createRuntimeCandidateLookup } from "../../runtimeCandidateIndex";
import { updatePoolMembership } from "../../poolMembership";
import { useRelativeTimeClock } from "../../hooks/useRelativeTimeClock";
import type { SourceStatsState } from "../../sourceStatsModel";
import { AccountCardLayout } from "./AccountCard";
import { filterAndSortSources, sourceListProtocols, sourceStatus, type SourceSortKey, type SourceSortDirection } from "./sourceListModel";
import { sourceErrorDetails } from "./sourceError";

const EMPTY_SOURCES: SourceSummary[] = [];
const EMPTY_RUNTIME_ORDER: CandidateRuntimeSnapshot[] = [];
const SOURCE_FILTERS = ["all", "pool", "outside", "error", "disabled"] as const;
type SourceFilter = typeof SOURCE_FILTERS[number];

export function SourcesList({ query, onQuery, sourceStats, onAdd, onEdit, onRefresh, onRefreshSelected, onRefreshAll }: {
  query: string;
  onQuery: (query: string) => void;
  sourceStats: Record<string, SourceStatsState>;
  onAdd: () => void;
  onEdit: (source: SourceSummary) => void;
  onRefresh: (sourceId: string) => void;
  onRefreshSelected: (sourceIds: readonly string[]) => void;
  onRefreshAll: () => void;
}) {
  const { t } = useTranslation();
  const { mode, runtime, perform, refresh, activateCodexProfile, busy } = useRelayState();
  const confirm = useConfirm();
  const [sort, setSort] = useState<{ key: SourceSortKey; direction: SourceSortDirection }>({ key: "runtime", direction: "asc" });
  const [filter, setFilter] = useState<SourceFilter>("all");
  const [financeVisible, setFinanceVisible] = useState(true);
  const [pendingPool, setPendingPool] = useState<Record<string, boolean>>({});
  const [pendingEnabled, setPendingEnabled] = useState<Record<string, boolean>>({});
  const [launchSourceId, setLaunchSourceId] = useState<string | null>(null);
  const [selected, setSelected] = useState<string[]>([]);
  const [errorDetails, setErrorDetails] = useState<FeedbackError | null>(null);
  const selectAllRef = useRef<HTMLInputElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const wasSelecting = useRef(false);
  const sourcesSnapshot = runtime?.sources ?? EMPTY_SOURCES;
  useEffect(() => {
    setSelected([]);
    setFilter("all");
    setErrorDetails(null);
    setLaunchSourceId(null);
    setPendingPool({});
    setPendingEnabled({});
  }, [mode]);
  const membershipSignature = sourcesSnapshot.map((source) => `${source.id}:${source.inPool}:${source.enabled}`).join("|");
  useEffect(() => {
    const savedPool = new Map(sourcesSnapshot.map((source) => [source.id, source.inPool]));
    const savedEnabled = new Map(sourcesSnapshot.map((source) => [source.id, source.enabled]));
    setPendingPool((previousPendingPool) => dropConfirmedFlags(previousPendingPool, savedPool));
    setPendingEnabled((previousPendingEnabled) => dropConfirmedFlags(previousPendingEnabled, savedEnabled));
  }, [membershipSignature]);
  const runtimeOrder = runtime?.gateway.routingOrder ?? EMPTY_RUNTIME_ORDER;
  const runtimeBySource = useMemo(() => {
    const runtimeFor = createRuntimeCandidateLookup(runtimeOrder);
    return new Map(sourcesSnapshot.map((source) => [source.id, runtimeFor(source.id, "api_source", "all", source.wireApi)]));
  }, [runtimeOrder, sourcesSnapshot]);
  const retryTimestamps = useMemo(() => runtimeOrder
    .flatMap((candidate) => candidate.kind === "api_source" ? [candidate.nextRetryAtMs] : []), [runtimeOrder]);
  const nowMs = useRelativeTimeClock(retryTimestamps);
  const runtimePosition = useMemo(() => routingOrderPositions(runtimeOrder), [runtimeOrder]);
  const sourceStates = useMemo(() => new Map(sourcesSnapshot.map(source => {
    const inPool = pendingPool[source.id] ?? source.inPool;
    const enabled = pendingEnabled[source.id] ?? source.enabled;
    const runtimeState = inPool ? runtimeBySource.get(source.id) : undefined;
    return [source.id, { inPool, enabled, runtimeState, status: sourceStatus(source, runtimeState, nowMs, enabled) }] as const;
  })), [nowMs, pendingEnabled, pendingPool, runtimeBySource, sourcesSnapshot]);
  const filteredSources = useMemo(() => filter === "all" ? sourcesSnapshot : sourcesSnapshot.filter(source => {
    const { inPool, enabled, status } = sourceStates.get(source.id)!;
    return filter === "pool" ? inPool : filter === "outside" ? !inPool : filter === "error" ? status.tone === "error" : !enabled;
  }), [filter, sourceStates, sourcesSnapshot]);
  const sources = useMemo(
    () => filterAndSortSources(filteredSources, query, sort.key, sort.direction, runtimePosition),
    [filteredSources, query, runtimePosition, sort.direction, sort.key],
  );
  useEffect(() => {
    setSelected((previous) => retainSelectedIds(previous, sources));
  }, [sources]);
  const selectedSet = useMemo(() => new Set(selected), [selected]);
  const selectedSources = useMemo(
    () => selectedSet.size ? sources.filter((source) => selectedSet.has(source.id)) : [],
    [selectedSet, sources],
  );
  const selecting = selectedSources.length > 0;
  const allVisibleSelected = selecting && selectedSources.length === sources.length;
  useEffect(() => {
    if (selectAllRef.current) selectAllRef.current.indeterminate = selecting && !allVisibleSelected;
  }, [selecting, allVisibleSelected]);
  useEffect(() => {
    if (wasSelecting.current && !selecting && document.activeElement === document.body) {
      searchRef.current?.focus({ preventScroll: true });
    }
    wasSelecting.current = selecting;
  }, [selecting]);
  if (!runtime?.sources.length) {
    return <EmptyState title={t("sources.emptyTitle")} description={t("sources.emptyDescription")}
      action={<Button variant="primary" icon={<Plus aria-hidden />} aria-haspopup="dialog" disabled={Boolean(busy)} onClick={onAdd}>{t("sources.add")}</Button>} />;
  }
  const localSource = mode === "local";
  let inPoolCount = 0, disabledCount = 0, errorCount = 0;
  for (const { inPool, enabled, status } of sourceStates.values()) {
    if (inPool) inPoolCount++;
    if (!enabled) disabledCount++;
    if (status.tone === "error") errorCount++;
  }
  const launchSource = launchSourceId ? sourcesSnapshot.find((source) => source.id === launchSourceId) ?? null : null;
  const stateLabels = [t("sources.allStates"), t("accounts.summary.inPool"), t("sources.outsidePool"), t("accounts.summary.errors"), t("accounts.summary.disabled")];
  const sortLabels: Record<SourceSortKey, string> = {
    runtime: t("sources.sortDefault"), status: t("common.status"), name: t("common.name"), server: t("sources.host"), models: t("common.models"),
  };
  const sortOptions = Object.entries(sortLabels).map(([value, label]) => ({ value, label }));
  if (sort.key !== "runtime") sortOptions.push({
    value: "reverse",
    label: t(sort.direction === "asc" ? "sources.sortDescending" : "sources.sortAscending", { column: sortLabels[sort.key] }),
  });
  const rememberFlag = (
    setFlag: (update: (previousFlags: Record<string, boolean>) => Record<string, boolean>) => void,
    id: string,
    flagValue: boolean,
  ) => {
    setFlag((previousFlags) => ({ ...previousFlags, [id]: flagValue }));
  };
  const rollbackFlag = (
    setFlag: (update: (previousFlags: Record<string, boolean>) => Record<string, boolean>) => void,
    id: string,
    flagValue: boolean,
  ) => {
    setFlag((previousFlags) => {
      if (previousFlags[id] !== flagValue) return previousFlags;
      const remainingFlags = { ...previousFlags };
      delete remainingFlags[id];
      return remainingFlags;
    });
  };
  const updateParticipation = (source: SourceSummary, inPool: boolean) => {
    rememberFlag(setPendingPool, source.id, inPool);
    void perform(
      `source-pool-${source.id}`,
      () => updatePoolMembership(mode, { accountIds: [], sourceIds: [source.id], inPool }),
      "feedback.saved",
      { backgroundRefresh: true },
    ).then((ok) => {
      if (!ok) rollbackFlag(setPendingPool, source.id, inPool);
    });
  };
  const updateEnabled = (source: SourceSummary, enabled: boolean) => {
    rememberFlag(setPendingEnabled, source.id, enabled);
    void perform(
      `toggle-${source.id}`,
      () => relayCommands.setSourceEnabled(source.id, enabled),
      "feedback.saved",
      { backgroundRefresh: true },
    ).then((ok) => {
      if (!ok) rollbackFlag(setPendingEnabled, source.id, enabled);
    });
  };
  const updateSelectedParticipation = async (inPool: boolean) => {
    const sourceIds = selectedSources
      .filter((source) => (pendingPool[source.id] ?? source.inPool) !== inPool)
      .map((source) => source.id);
    if (!sourceIds.length) return;
    for (const id of sourceIds) rememberFlag(setPendingPool, id, inPool);
    const ok = await perform(
      "sources-pool-selected",
      () => updatePoolMembership(mode, { accountIds: [], sourceIds, inPool }),
      "feedback.saved",
      { backgroundRefresh: true },
    );
    if (!ok) for (const id of sourceIds) rollbackFlag(setPendingPool, id, inPool);
  };
  const updateSelectedEnabled = (enabled: boolean) => {
    const sourceIds = selectedSources
      .filter((source) => (pendingEnabled[source.id] ?? source.enabled) !== enabled)
      .map((source) => source.id);
    if (!sourceIds.length) return;
    void perform("sources-enabled-selected", async () => {
      try {
        for (const id of sourceIds) {
          await relayCommands.setSourceEnabled(id, enabled);
        }
      } catch (cause) {
        // Earlier commands may have succeeded; show the saved state before reporting the failure.
        await refresh().catch(() => undefined);
        throw cause;
      }
    }, "feedback.saved");
  };
  const deleteSelected = async () => {
    const sourceIds = selectedSources.map((source) => source.id);
    if (!sourceIds.length || !await confirm(t("sources.deleteSelectedConfirm", { count: sourceIds.length }), { danger: true })) return;
    await perform("sources-delete-selected", async () => {
      try {
        for (const id of sourceIds) {
          await relayCommands.deleteSource(id);
          setSelected((previous) => previous.filter((selectedId) => selectedId !== id));
        }
      } catch (cause) {
        await refresh().catch(() => undefined);
        throw cause;
      }
    }, "feedback.deleted");
  };
  return (
    <div className="sources-workspace">
      <div className="workspace-controls sources-controls">
        <div className="relay-status-summary" aria-label={t("sources.summaryLabel")}>
          <div><Cloud aria-hidden /><strong>{sourcesSnapshot.length}</strong><span>{t("accounts.summary.total")}</span></div>
          <div data-tone={inPoolCount ? "ready" : "muted"}><CircleCheck aria-hidden /><strong>{inPoolCount}</strong><span>{t("accounts.summary.inPool")}</span></div>
          <div data-tone={errorCount ? "error" : "muted"}><CircleAlert aria-hidden /><strong>{errorCount}</strong><span>{t("accounts.summary.errors")}</span></div>
          <div data-tone="muted"><CirclePause aria-hidden /><strong>{disabledCount}</strong><span>{t("accounts.summary.disabled")}</span></div>
        </div>
        <div className="connection-command-bar source-command-bar" data-selection={selecting}>
          <label className="source-select-visible">
            <span className="sr-only">{t("sources.selectVisible")}</span>
            <input
              ref={selectAllRef}
              type="checkbox"
              checked={allVisibleSelected}
              disabled={!sources.length || Boolean(busy)}
              onChange={(event) => setSelected((selectedIds) => setVisibleIdsSelected(
                selectedIds, sources.map((source) => source.id), event.target.checked,
              ))}
            />
          </label>
          <div className="source-command-content">
            <div className="source-command-standard" inert={selecting} aria-hidden={selecting || undefined}>
              <label className="search-field source-search">
                <Search aria-hidden />
                <span className="sr-only">{t("common.search")}</span>
                <input ref={searchRef} type="search" value={query} onChange={(event) => onQuery(event.target.value)} placeholder={t("common.search")} />
              </label>
              <OptionMenu className="source-state-menu" label={t("common.status")} value={filter}
                options={SOURCE_FILTERS.map((value, index) => ({ value, label: stateLabels[index]! }))}
                onChange={(value) => setFilter(value as SourceFilter)} fitContent />
              <div className="source-command-actions">
                <OptionMenu className="source-order-menu" label={t("sources.sortLabel")} value={sort.key}
                  icon={<ArrowDownUp aria-hidden />} iconOnly fitContent options={sortOptions}
                  onChange={(value) => setSort(previous => value === "reverse"
                    ? { ...previous, direction: previous.direction === "asc" ? "desc" : "asc" }
                    : { key: value as SourceSortKey, direction: "asc" })} />
                <IconButton className="source-finance-button" label={t("sources.sourceFinances")}
                  title={t(financeVisible ? "sources.hideSourceFinances" : "sources.sourceFinances")}
                  icon={<DollarSign aria-hidden />} aria-pressed={financeVisible} onClick={() => setFinanceVisible(visible => !visible)} />
                <IconButton label={t("sources.refreshData")} icon={<RefreshCw aria-hidden />} busy={busy === "sources-refresh-all"} disabled={Boolean(busy)} onClick={onRefreshAll} />
                <IconButton className="source-add-button" label={t("sources.add")} icon={<Plus aria-hidden />} aria-haspopup="dialog" disabled={Boolean(busy)} onClick={onAdd} />
              </div>
            </div>
            {selecting && <div className="source-command-selected">
              <span role="status">{t("sources.selectedCount", { count: selectedSources.length })}</span>
              <div className="source-command-actions">
                <IconButton label={t("sources.addToPoolAction")} icon={<ListPlus aria-hidden />} disabled={Boolean(busy) || selectedSources.every((source) => sourceStates.get(source.id)!.inPool)} onClick={() => void updateSelectedParticipation(true)} />
                <IconButton label={t("sources.removeFromPoolAction")} icon={<ListMinus aria-hidden />} disabled={Boolean(busy) || selectedSources.every((source) => !sourceStates.get(source.id)!.inPool)} onClick={() => void updateSelectedParticipation(false)} />
                <ActionMenu label={t("common.actions")}>
                  <ActionMenuItem icon={<RefreshCw aria-hidden />} disabled={Boolean(busy)} onClick={() => onRefreshSelected(selectedSources.map((source) => source.id))}>{t("sources.refreshData")}</ActionMenuItem>
                  <ActionMenuItem icon={<Power aria-hidden />} disabled={Boolean(busy) || selectedSources.every((source) => sourceStates.get(source.id)!.enabled)} onClick={() => updateSelectedEnabled(true)}>{t("common.enable")}</ActionMenuItem>
                  <ActionMenuItem icon={<Power aria-hidden />} disabled={Boolean(busy) || selectedSources.every((source) => !sourceStates.get(source.id)!.enabled)} onClick={() => updateSelectedEnabled(false)}>{t("common.disable")}</ActionMenuItem>
                  <ActionMenuItem danger icon={<Trash2 aria-hidden />} disabled={Boolean(busy)} onClick={() => void deleteSelected()}>{t("common.delete")}</ActionMenuItem>
                </ActionMenu>
                <IconButton label={t("accounts.clearSelection")} icon={<X aria-hidden />} disabled={Boolean(busy)} onClick={() => setSelected([])} />
              </div>
            </div>}
          </div>
        </div>
      </div>
        {!sources.length ? <NoResults /> : null}
        <div className="account-list source-cards" role="list">{sources.map((source) => {
          const sourceState = sourceStats[source.id];
          const { inPool, enabled, runtimeState, status } = sourceStates.get(source.id)!;
          const isSelected = selectedSet.has(source.id);
          const supportsNative = localSource && sourceListProtocols(source).nativeProtocols.size > 0;
          const launchDisabled = !localSource || !supportsNative || !enabled || !source.secretAvailable || Boolean(busy);
          const launchTitle = !localSource
            ? t("sources.launchLocalOnly")
            : !supportsNative
              ? t("sources.launchNativeOnly")
              : !enabled || !source.secretAvailable
                ? t("sources.launchUnavailable")
                : t("sources.launch");
          const runtimeHint = candidateRetryHint(runtimeState, upcomingModelRetries(runtimeState, nowMs), nowMs, t);
          const failure = sourceErrorDetails(source.lastErrorCode, t);
          const statusLabel = t(`sources.status.${status.key}`);
          const indicatorLabel = [statusLabel, runtimeHint, failure?.summary].filter(Boolean).join(" · ");
          const indicatorTone = status.tone;
          return <AccountCardLayout
            key={source.id}
            className="source-card"
            data-source-id={source.id}
            data-enabled={enabled}
            data-in-pool={inPool}
            data-selected={isSelected}
            label={source.name}
            identityVisible
            selected={isSelected}
            selectionDisabled={Boolean(busy)}
            onToggleSelected={() => setSelected((selectedIds) => toggleSelectedId(selectedIds, source.id))}
            icon={failure
              ? <IconButton
                className="account-kind-icon account-status-button"
                data-status={indicatorTone}
                label={`${t("feedback.errorDetails")}: ${failure.summary}`}
                title={indicatorLabel}
                icon={<Cloud aria-hidden />}
                onClick={() => setErrorDetails(failure.error)}
              />
              : <StatusIcon className="account-kind-icon" status={indicatorTone} label={indicatorLabel}><Cloud aria-hidden /></StatusIcon>}
            details={<div className="source-card-host" data-relay-tooltip={source.baseUrl}><span>{source.baseUrl}</span></div>}
            menu={
              <ActionMenu className="account-row-menu">
                <ActionMenuItem icon={<Play aria-hidden />} disabled={launchDisabled} title={launchDisabled ? launchTitle : undefined}
                  aria-haspopup="dialog" onClick={(event) => {
                    event.currentTarget.closest("details")?.querySelector("summary")?.focus({ preventScroll: true });
                    setLaunchSourceId(source.id);
                  }}>
                  {t("sources.launch")}
                </ActionMenuItem>
                <ActionMenuItem
                  icon={<Power aria-hidden />}
                  disabled={Boolean(busy)}
                  onClick={() => void updateEnabled(source, !enabled)}
                >
                  {enabled ? t("common.disable") : t("common.enable")}
                </ActionMenuItem>
                <ActionMenuItem
                  danger
                  icon={<Trash2 aria-hidden />}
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
                onClick={() => void updateParticipation(source, !inPool)}
              />
              <IconButton
                label={t("sources.refreshData")}
                icon={<RefreshCw aria-hidden />}
                busy={busy === `source-refresh-${source.id}`}
                disabled={Boolean(busy) || !source.secretAvailable}
                onClick={() => onRefresh(source.id)}
              />
              <IconButton
                label={t("common.edit")}
                icon={<Pencil aria-hidden />}
                disabled={Boolean(busy)}
                onClick={() => onEdit(source)}
              />
            </>}
          >
            <SourceStatsPanel source={source} {...(sourceState ? { state: sourceState } : {})} connectionCard={{ financeVisible }} />
          </AccountCardLayout>;
        })}</div>
      {errorDetails ? <ErrorDetailsDialog error={errorDetails} message={errorDetails.message} onClose={() => setErrorDetails(null)} /> : null}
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

function dropConfirmedFlags(pending: Record<string, boolean>, saved: ReadonlyMap<string, boolean>) {
  let changed = false;
  const remainingFlags = { ...pending };
  for (const [id, pendingValue] of Object.entries(pending)) {
    if (!saved.has(id) || saved.get(id) === pendingValue) {
      delete remainingFlags[id];
      changed = true;
    }
  }
  return changed ? remainingFlags : pending;
}
