import { useEffect, useId, useMemo, useRef, useState } from "react";
import { useRefreshSafeDraft } from "@/features/relay/hooks/useRefreshSafeDraft";
import { CircleAlert, CircleCheck, Database, Download, Globe, Loader, Network, Pencil, Plus, RefreshCw, Search, Server, Sparkles, Trash, Users, X, type IconComponent } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { relayCommands } from "@/features/relay/api/commands";
import type { AccountSummary, ProxyPoolEntry, ProxyPoolImportResult, ProxyPoolSummary, StoredProxyAssignmentResult } from "@/features/relay/api/types";
import { accountPlanRows, matchesAccountPlanRow } from "@/features/relay/accountPlanModel";
import { accountRouteGroup } from "@/features/relay/accountRoutes";
import { AccountBadges, ActionMenu, ActionMenuItem, Button, Dialog, EmptyState, IconButton, OptionMenu, SecretField, StatusIcon, useConfirm } from "@/features/relay/components/Ui";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { captureOperationResult, OPERATION_CANCELLED } from "@/features/relay/state/relayOperationModel";
import { exportPasswordReady } from "@shared/accounts/transfer/AccountExportWorkspace";
import { countInScope, createQueryMatcher, selectionState } from "@shared/collections/collectionHelpers";
import { useIdSelection } from "@shared/hooks/useIdSelection";
import { formatShortDateTime } from "@/features/relay/dateFormatting";
import { NoResults } from "../connectionHelpers";
import { ConnectionToolbar } from "../ConnectionControls";
import { useProxyPool } from "@/features/relay/hooks/useProxyPool";
import { ProxyPoolReadNotice, ProxyPoolRetryButton } from "@/features/relay/components/ProxyPoolReadNotice";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { ProxyImportDialog as SharedProxyImportDialog } from "@shared/proxies/ProxyImportDialog";
import { ProxyRouteChoice } from "@shared/proxies/ProxyRouteChoice";
import type { ProxyChecks } from "./useProxyChecks";
import { buildProxyBindings, filterProxyRows, latestProxyCheck, proxyStorageRows, type ProxyCheckState } from "./proxyStorageModel";
import { proxyCheckPresentation } from "./proxyCheckPresentation";
import { ProxySpeedTest } from "./ProxySpeedTest";
import ProxyDiagnostics from "./ProxyDiagnostics";
import { useProxyMeasurements, utcOffset } from "./proxyMeasurements";
import { ProxyExportDialog } from "./ProxyExportDialog";
import { ProxyCardDetails, proxyCardIdentity } from "@shared/proxies/ProxyCardAddress";
import { ConnectionCard } from "../ConnectionCard";

type AccountProxyChoice = "direct" | "automatic" | "stored" | "custom" | "common";

const EMPTY_PROXIES: readonly ProxyPoolEntry[] = [];

export function ProxyStorageView({ revision, diagnostics }: { revision: number; diagnostics: ProxyChecks }) {
  const { t, i18n } = useTranslation();
  const { runtime, busy, perform } = useRelayState();
  const confirm = useConfirm();
  const { pool, setPool, failed, load } = useProxyPool(true, revision);
  const [query, setQuery] = useState("");
  const { ids: selected, selectedIds, retain, clear, setInScope, toggle } = useIdSelection();
  const [managedProxyId, setManagedProxyId] = useState<string | null>(null);
  const [renamedProxyId, setRenamedProxyId] = useState<string | null>(null);
  const [exportIds, setExportIds] = useState<string[] | null>(null);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const entries = pool?.entries ?? EMPTY_PROXIES;
  const speeds = useProxyMeasurements(entries);
  const [diagnostic, setDiagnostic] = useState<{ id: string; tab: "speed" | "network" } | null>(null);
  const accounts = runtime?.accounts;
  const sources = runtime?.sources;
  const commonProxyId = runtime?.gateway.commonProxyId;
  const unknownAccountLabel = t("accounts.importUnknownAccount");
  const accountList = useMemo(() => (accounts ?? []).filter((account) => !account.recoveryRequired), [accounts]);
  const bindings = useMemo(() => buildProxyBindings({
    entries,
    accounts: accountList,
    sources: sources ?? [],
    commonProxyId,
    unknownAccountLabel,
  }), [accountList, commonProxyId, entries, sources, unknownAccountLabel]);
  const assignedCount = useMemo(() => {
    let count = 0;
    for (const binding of bindings.values()) {
      if (binding.accountNames.length || binding.sourceNames.length || binding.isCommon) count += 1;
    }
    return count;
  }, [bindings]);
  const rows = useMemo(() => proxyStorageRows(entries, bindings, diagnostics.checks), [entries, bindings, diagnostics.checks]);
  const visibleRows = useMemo(() => filterProxyRows(rows, query), [rows, query]);
  const { checked, mixed } = selectionState(visibleRows.length, countInScope(visibleRows, selectedIds, ({ entry }) => entry.id));
  useEffect(() => retain(entries), [entries, retain]);
  useEffect(() => setDeleteError(null), [selected, pool]);
  const exportProxies = () => {
    if (busy || failed || !pool?.entries.length) return;
    setExportIds(selected.length ? selected : pool.entries.map(entry => entry.id));
  };
  const clearCommonProxy = async () => {
    if (busy || !await confirm(t("proxies.clearCommonConfirm"), {
      danger: true,
      confirmLabel: t("proxies.clearCommon"),
    })) return;
    setDeleteError(null);
    await perform("proxy-common-clear", () => relayCommands.clearCommonProxy(), "feedback.saved");
  };
  const remove = async (proxyIds: string[]) => {
    if (busy) return;
    setDeleteError(null);
    const removing = new Set(proxyIds);
    const common = commonProxyId && removing.has(commonProxyId);
    const linked = proxyIds.some(id => bindings.get(id)?.sourceNames.length);
    if (common || linked) {
      setDeleteError(common ? linked ? "proxies.deleteBoth" : "proxies.deleteCommon" : "proxies.deleteBlocked");
      return;
    }
    const assignedProxyEntries = entries.filter((entry) => removing.has(entry.id) && entry.assignedAccountIds.length);
    const assignedAccountIds = new Set(assignedProxyEntries.flatMap((proxyEntry) => proxyEntry.assignedAccountIds));
    const message = assignedProxyEntries.length
      ? t("proxies.deleteAssignedConfirm", { count: proxyIds.length, proxyCount: assignedProxyEntries.length, accountCount: assignedAccountIds.size })
      : t(proxyIds.length === 1 ? "proxies.deleteConfirm" : "proxies.deleteSelectedConfirm", { count: proxyIds.length });
    if (!await confirm(message, { danger: true, ...(assignedProxyEntries.length ? { confirmLabel: t("proxies.detachAndDelete") } : {}) })) return;
    const firstProxyId = proxyIds[0];
    if (!firstProxyId) return;
    const operation = proxyIds.length === 1 ? `proxy-delete-${firstProxyId}` : "proxy-delete-selected";
    const captured = await captureOperationResult(
      (work) => perform(operation, work, "feedback.deleted", { backgroundRefresh: true }),
      () => proxyIds.length === 1
        ? relayCommands.deleteStoredProxy(firstProxyId)
        : relayCommands.deleteStoredProxies(proxyIds),
    );
    if (captured.ok && captured.value) {
      setPool(captured.value);
      clear();
    }
  };
  if (failed && !pool) {
    return <FailureNotice title={t("proxies.storageUnavailable")} message={t("proxies.storageUnavailableHint")}>
      <ProxyPoolRetryButton load={load} />
    </FailureNotice>;
  }
  if (!pool) return <div className="center-loading" role="status"><Loader className="spin" />{t("common.loading")}</div>;
  const language = i18n.resolvedLanguage ?? i18n.language;
  const managedProxy = pool.entries.find((proxyEntry) => proxyEntry.id === managedProxyId) ?? null;
  const diagnosticRow = rows.find(row => row.entry.id === diagnostic?.id);
  const renamedProxy = pool.entries.find((proxyEntry) => proxyEntry.id === renamedProxyId) ?? null;
  const commonProxyControl = runtime?.gateway.commonProxyConfigured ? <Button
    variant="secondary"
    icon={<X />}
    busy={busy === "proxy-common-clear"}
    disabled={Boolean(busy)}
    onClick={() => void clearCommonProxy()}
  >{t("proxies.clearCommon")}</Button> : null;
  const exportAction = (selectedOnly: boolean) => (
    <IconButton label={t(selectedOnly ? "proxies.exportSelected" : "proxies.exportAll")} icon={<Download aria-hidden />}
      aria-haspopup="dialog" disabled={Boolean(busy) || failed} onClick={exportProxies} />
  );
  return <div className="proxy-storage connection-workspace">
    {failed ? <FailureNotice message={t("proxies.storageUnavailable")}>
      <ProxyPoolRetryButton variant="secondary" load={load} />
    </FailureNotice> : null}
    {pool.total ? <div className="connection-controls proxy-controls">
      <div className="relay-status-summary proxy-storage-counts" role="group" aria-label={t("proxies.storageSummary")}>
        <div><Network aria-hidden /><strong>{pool.total}</strong><span>{t("proxies.total")}</span></div>
        <div data-tone={pool.total > assignedCount ? "ready" : "muted"}><CircleCheck aria-hidden /><strong>{pool.total - assignedCount}</strong><span>{t("proxies.free")}</span></div>
        <div data-tone="muted"><Users /><strong>{assignedCount}</strong><span>{t("proxies.assigned")}</span></div>
      </div>
      <ConnectionToolbar
        query={query}
        onQuery={setQuery}
        searchPlaceholder={t("proxies.search")}
        selectAll={{
          label: t("proxies.selectAllFree"),
          checked,
          mixed,
          disabled: !visibleRows.length || Boolean(busy),
          onChange: (value) => setInScope(visibleRows.map(({ entry }) => entry.id), value),
        }}
        actions={<>
          {visibleRows[0] && <IconButton label={t("proxies.diagnostics.title")} icon={<Network />} aria-haspopup="dialog"
            onClick={() => setDiagnostic({ id: visibleRows[0]!.entry.id, tab: "speed" })} />}
          {exportAction(false)}
          {commonProxyControl}
          <IconButton label={t("common.refresh")} icon={<RefreshCw aria-hidden />} disabled={Boolean(busy)} onClick={() => void load()} />
        </>}
        selection={selected.length ? {
          count: selected.length,
          actions: <>
            {exportAction(true)}
            <IconButton className="danger" label={t("common.delete")} icon={<Trash />} busy={busy === "proxy-delete-selected"} disabled={Boolean(busy)} onClick={() => void remove(selected)} />
            <IconButton label={t("accounts.clearSelection")} icon={<X aria-hidden />} disabled={Boolean(busy)} onClick={() => { clear(); setDeleteError(null); }} />
          </>,
        } : null}
      />
    </div> : commonProxyControl ? <div className="inline-actions">{commonProxyControl}</div> : null}
    {deleteError ? <FailureNotice className="proxy-storage-error" message={t(deleteError)} /> : null}
    {!pool.total ? <EmptyState title={t("proxies.emptyTitle")} description={t("proxies.emptyDescription")} />
      : !visibleRows.length ? <NoResults />
        : <div className="account-list proxy-storage-list" role="list">{visibleRows.map(({ entry: proxyEntry, usage, pending, lastCheck }) => {
          const { state, location, checkedAt, label: statusLabel, tone, networkDetails, error } =
            proxyCheckPresentation(lastCheck, pending, language, t);
          const label = proxyEntry.label || proxyEntry.endpoint;
          const diagnosticHint = [location, statusLabel, checkedAt, ...networkDetails, error].filter(Boolean).join("\n");
          const identity = proxyCardIdentity(label, proxyEntry.endpoint, "proxy-card-endpoint");
          const sourceCount = t("proxies.sourceCount", { count: usage.sourceNames.length });
          const openNetwork = () => setDiagnostic({ id: proxyEntry.id, tab: "network" });
          const offset = lastCheck && utcOffset(lastCheck.timezone, lastCheck.checkedAtMs);
          return <ProxySpeedTest key={proxyEntry.id} proxyId={proxyEntry.id} store={speeds}
            onOpen={() => setDiagnostic({ id: proxyEntry.id, tab: "speed" })} disabled={Boolean(busy)}>{(speedAction, speedValue) => <ConnectionCard
            className="proxy-storage-row"
            label={label}
            heading={identity.heading}
            selected={selectedIds.has(proxyEntry.id)}
            selectionDisabled={Boolean(busy)}
            onToggleSelected={() => toggle(proxyEntry.id)}
            icon={<StatusIcon className="account-kind-icon connection-card-indicator" status={tone} label={statusLabel}><Network aria-hidden /></StatusIcon>}
            details={identity.detail}
            menu={<ActionMenu className="account-row-menu">
                <ActionMenuItem icon={<Pencil aria-hidden />} disabled={Boolean(busy)} onClick={() => setRenamedProxyId(proxyEntry.id)}>{t("proxies.rename")}</ActionMenuItem>
                <ActionMenuItem icon={<Download aria-hidden />} aria-haspopup="dialog" disabled={Boolean(busy) || failed} onClick={event => {
                  event.currentTarget.closest("details")?.querySelector("summary")?.focus({ preventScroll: true });
                  setExportIds([proxyEntry.id]);
                }}>{t("proxies.export")}</ActionMenuItem>
                <ActionMenuItem danger icon={<Trash />} disabled={Boolean(busy)} onClick={() => void remove([proxyEntry.id])}>{t("common.delete")}</ActionMenuItem>
              </ActionMenu>}
            actions={<>
              <IconButton label={t("proxies.testConnection")} icon={<Globe aria-hidden />} disabled={Boolean(busy) || pending} onClick={() => void diagnostics.check(proxyEntry.id)} />
              {speedAction}
              <IconButton label={t("proxies.manageAccounts")} icon={<Users />} disabled={Boolean(busy)} onClick={() => setManagedProxyId(proxyEntry.id)} />
            </>}
          >
            <ProxyCardDetails
              location={<button type="button" className="proxy-card-location" data-relay-tooltip={diagnosticHint} data-state={state} onClick={openNetwork} aria-haspopup="dialog">
                <span className="proxy-region">{location || (pending || !lastCheck ? statusLabel : t("proxies.geoUnknown"))}</span>
                {offset && <small>{offset}</small>}
              </button>}
              latency={<button type="button" className="proxy-card-latency" data-relay-tooltip={t("proxies.latencyHint")} onClick={openNetwork} aria-haspopup="dialog">
                {lastCheck && !lastCheck.errorCode && Number.isFinite(lastCheck.elapsedMs) ? t("proxies.latency", { ms: lastCheck.elapsedMs }) : "—"}
                <small>HTTPS{lastCheck ? ` · ${new Date(lastCheck.checkedAtMs).toLocaleTimeString(language, { hour: "2-digit", minute: "2-digit" })}` : ""}</small>
              </button>}
              speed={speedValue}
              accounts={{ icon: <Users />, count: String(usage.accountNames.length), tooltip: t("proxies.accounts"),
                ariaLabel: `${t("proxies.accounts")}: ${usage.accountNames.length}` }}
              common={usage.isCommon && <span data-relay-tooltip={t("proxies.useCommon")} aria-label={t("proxies.useCommon")} tabIndex={0}>
                <Network aria-hidden /></span>}
              sources={usage.sourceNames.length ? { icon: <Server aria-hidden />, count: String(usage.sourceNames.length),
                ariaLabel: sourceCount, tooltip: `${sourceCount}\n${usage.sourceNames.join(", ")}` } : undefined} />
          </ConnectionCard>}</ProxySpeedTest>;
        })}</div>}
    {diagnostic && diagnosticRow && <ProxyDiagnostics row={diagnosticRow} entries={entries} store={speeds} initialTab={diagnostic.tab}
      onSelect={id => setDiagnostic({ ...diagnostic, id })} onCheck={() => void diagnostics.check(diagnostic.id)}
      onClose={() => setDiagnostic(null)} disabled={Boolean(busy) || failed} />}
    {managedProxy ? <ProxyAccountsDialog proxyEntry={managedProxy} accounts={accountList} onSaved={setPool} onClose={() => setManagedProxyId(null)} /> : null}
    {renamedProxy ? <ProxyRenameDialog key={renamedProxy.id} proxyEntry={renamedProxy} onSaved={setPool} onClose={() => setRenamedProxyId(null)} /> : null}
    {exportIds ? <ProxyExportDialog proxyIds={exportIds} onClose={() => setExportIds(null)} /> : null}
  </div>;
}

function ProxyRenameDialog({ proxyEntry, onSaved, onClose }: { proxyEntry: ProxyPoolEntry; onSaved: (pool: ProxyPoolSummary) => void; onClose: () => void }) {
  const { t } = useTranslation();
  const [label, setLabel] = useRefreshSafeDraft(proxyEntry.label ?? "");
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);
  const save = async () => {
    if (saving) return;
    setSaving(true);
    setFailed(false);
    try {
      const pool = await relayCommands.renameStoredProxy(proxyEntry.id, label.trim());
      onSaved(pool);
      onClose();
    } catch { setFailed(true); setSaving(false); }
  };
  return <Dialog title={t("proxies.rename")} onClose={onClose}>
    <form className="proxy-rename-form" onSubmit={(event) => { event.preventDefault(); void save(); }}>
      <label className="relay-field"><span>{t("proxies.name")}</span><input autoFocus value={label} maxLength={80} placeholder={t("proxies.namePlaceholder")} disabled={saving} onChange={(event) => setLabel(event.target.value)} /></label>
      {failed ? <p className="error-text" role="alert">{t("proxies.renameFailed")}</p> : null}
      <div className="dialog-actions"><Button type="button" variant="secondary" disabled={saving} onClick={onClose}>{t("common.cancel")}</Button><Button type="submit" variant="primary" busy={saving}>{t("common.save")}</Button></div>
    </form>
  </Dialog>;
}

function ProxyDiagnostic({ state, saved }: { state: ProxyCheckState | undefined; saved?: ProxyPoolEntry["lastCheck"] }) {
  const { t, i18n } = useTranslation();
  const proxyCheckResult = latestProxyCheck({ lastCheck: saved ?? null }, state?.result);
  const pending = Boolean(state?.pending);
  const { state: status, success, Icon, label, location, checkedAt, networkDetails, error } = proxyCheckPresentation(
    proxyCheckResult, pending, i18n.resolvedLanguage ?? i18n.language, t,
  );
  const timing = proxyCheckResult?.timing;
  const details = [
    checkedAt, t("proxies.latencyHint"), ...networkDetails, proxyCheckResult?.region,
    timing && t("proxies.checkTiming", {
      queue: timing.queueMs, total: timing.totalMs,
      headers: timing.responseHeadersMs ?? "—", body: timing.responseCompleteMs ?? "—",
    }),
  ].filter(Boolean).join("\n");
  return <div className="proxy-diagnostic" data-relay-tooltip={details} data-state={status} role="status">
    <div className="proxy-diagnostic-status"><Icon className={pending ? "spin" : undefined} aria-hidden /><strong>{label}</strong></div>
    {success && proxyCheckResult ? <>
      <strong className="proxy-region">{location || t("proxies.geoUnknown")}</strong>
      <div className="proxy-diagnostic-details"><code>{proxyCheckResult.ip}</code><small>{t("proxies.latency", { ms: proxyCheckResult.elapsedMs })}</small></div>
    </> : proxyCheckResult && !pending ? <small className="proxy-diagnostic-error">{error || t("proxies.checkUnavailable")}</small> : null}
  </div>;
}

function ProxyAccountsDialog({ proxyEntry, accounts, onSaved, onClose }: { proxyEntry: ProxyPoolEntry; accounts: AccountSummary[]; onSaved: (pool: ProxyPoolSummary) => void; onClose: () => void }) {
  const { t } = useTranslation();
  const { busy, perform, runtime } = useRelayState();
  const { ids: selected, selectedIds, replace, toggle } = useIdSelection(proxyEntry.assignedAccountIds);
  const [query, setQuery] = useState("");
  const inventory = runtime?.accounts ?? accounts;
  const unknownPlan = t("common.unknown");
  const rows = useMemo(() => accountPlanRows(accounts, inventory, unknownPlan), [accounts, inventory, unknownPlan]);
  const matches = createQueryMatcher(query);
  const visible = matches ? rows.filter((row) => matchesAccountPlanRow(row, matches)) : rows;
  const allSelected = accounts.length > 0 && accounts.every(account => selectedIds.has(account.id));
  const selectAllRef = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (selectAllRef.current) selectAllRef.current.indeterminate = selected.length > 0 && !allSelected;
  }, [selected.length, allSelected]);
  const save = async () => {
    const captured = await captureOperationResult(
      (work) => perform(`proxy-accounts-${proxyEntry.id}`, work, "feedback.saved", { backgroundRefresh: true }),
      () => relayCommands.setStoredProxyAccounts(proxyEntry.id, selected),
    );
    if (captured.ok && captured.value) {
      onSaved(captured.value.pool);
      onClose();
    }
  };
  return <Dialog
    className="relay-editor-dialog proxy-manager-dialog"
    title={t("proxies.manageAccountsTitle")}
    subtitle={<p className="proxy-dialog-subject" data-relay-tooltip={proxyEntry.endpoint}>{proxyEntry.endpoint}</p>}
    onClose={onClose}
    footer={<>
      <span className="dialog-selection-count">{t("proxies.assignedCount", { count: selected.length })}</span>
      <Button variant="secondary" onClick={onClose}>{t("common.cancel")}</Button>
      <Button variant="primary" busy={busy === `proxy-accounts-${proxyEntry.id}`} onClick={() => void save()}>{t("common.save")}</Button>
    </>}
  >
    <div className="proxy-account-manager">
      <div className="proxy-manager-toolbar">
        <label className="proxy-manager-select">
          <input ref={selectAllRef} type="checkbox" checked={allSelected} disabled={!accounts.length} onChange={(event) => replace(event.target.checked ? accounts.map(account => account.id) : [])} />
          <span>{t("proxies.selectAll", { count: accounts.length })}</span>
        </label>
        <label className="proxy-manager-search">
          <Search aria-hidden />
          <span className="sr-only">{t("common.search")}</span>
          <input type="search" value={query} onChange={(event) => setQuery(event.target.value)} placeholder={t("common.search")} />
        </label>
      </div>
      {visible.length ? <div className="proxy-account-grid">{visible.map(({ account, planType }) => <label key={account.id}>
        <input type="checkbox" checked={selectedIds.has(account.id)} onChange={() => toggle(account.id)} />
        <span className="proxy-account-identity" data-relay-tooltip={account.label}><strong>{account.label}</strong></span>
        <AccountBadges planType={planType} oauthClientKind={account.oauthClientKind} unknown={unknownPlan} />
      </label>)}</div> : <NoResults />}
    </div>
  </Dialog>;
}

export function ProxyImportDialog({ diagnostics, onImported, onClose }: { diagnostics: ProxyChecks; onImported: () => void; onClose: () => void }) {
  const { t } = useTranslation();
  const { perform } = useRelayState();
  async function load(read: () => Promise<ProxyPoolImportResult | null>, protectedFile = false) {
    let failed = false;
    const captured = await captureOperationResult(
      work => perform("proxy-import", work, "feedback.saved", {
        backgroundRefresh: true, reportError: !protectedFile, onError: () => { failed = true; },
      }),
      async () => await read() ?? OPERATION_CANCELLED,
    );
    if (failed && protectedFile) return { error: t("accounts.protectedImportFailed") };
    if (!captured.ok || !captured.value || typeof captured.value === "symbol") return null;
    onImported();
    return { result: captured.value };
  }
  return <SharedProxyImportDialog<ProxyPoolImportResult>
    Dialog={Dialog}
    file={{ label: t("proxies.importProtected"), password: t("accounts.filePassword"), choose: t("proxies.pickProtected"),
      ready: exportPasswordReady, import: password => load(() => relayCommands.importProtectedProxyPool(password), true) }}
    labels={{
      title: t("proxies.importTitle"), list: t("proxies.proxyList"), placeholder: t("proxies.proxyPlaceholder"),
      reveal: t("common.reveal"), hide: t("common.hide"), cancel: t("common.cancel"),
      addMore: t("proxies.addMore"), done: t("common.done"),
      submit: count => count ? t("proxies.importCount", { count }) : t("proxies.import"),
      summary: result => t("proxies.importResult", { added: result.added, duplicates: result.duplicates }),
    }}
    onImport={({ lines }) => load(() => relayCommands.importProxyPool(lines.map(({ value }) => value)))}
    renderDetails={result => <ImportedProxyDetails result={result} diagnostics={diagnostics} />}
    onClose={onClose}
  />;
}

function ImportedProxyDetails({ result, diagnostics }: { result: ProxyPoolImportResult; diagnostics: ProxyChecks }) {
  const { t } = useTranslation();
  const { pool: observedPool } = useProxyPool(result.addedProxyIds.length > 0);
  const addedIds = new Set(result.addedProxyIds);
  const observedEntries = new Map(observedPool?.entries.map((entry) => [entry.id, entry]));
  const entries = result.pool.entries.filter(entry => addedIds.has(entry.id));
  return entries.length ? <ul className="proxy-import-results">{entries.map(entry => {
    const proxy = observedEntries.get(entry.id) ?? entry;
    const check = diagnostics.checks[proxy.id];
    return <li key={proxy.id}>
      <div className="proxy-import-entry">
        <strong>{proxy.endpoint}</strong>
        <ProxyDiagnostic state={check} saved={proxy.lastCheck} />
      </div>
      <IconButton label={t("proxies.testConnection")} icon={<Globe aria-hidden />} busy={Boolean(check?.pending)}
        onClick={() => void diagnostics.check(proxy.id)} />
    </li>;
  })}</ul> : null;
}

type AccountProxyDraft = [choice: AccountProxyChoice, proxyId: string, proxyUrl: string];

function useCurrentProxyZone(entry: ProxyPoolEntry | undefined) {
  const expires = entry?.timezoneExpiresAtMs;
  const [, refresh] = useState(0);
  useEffect(() => {
    if (!expires || expires <= Date.now()) return;
    const timer = window.setTimeout(() => refresh(value => value + 1), expires - Date.now());
    return () => window.clearTimeout(timer);
  }, [expires]);
  return expires && expires > Date.now() ? entry?.timezone : null;
}

export function AccountProxyDialog({ account: initialAccount, onClose }: { account: AccountSummary; onClose: () => void }) {
  const { t, i18n } = useTranslation();
  const { busy, perform, runtime } = useRelayState();
  const account = runtime?.accounts.find((entry) => entry.id === initialAccount.id) ?? initialAccount;
  const { pool, failed, load } = useProxyPool();
  const availableProxies = pool?.entries ?? [];
  // The pool read reconciles credential changes that can postdate the account snapshot.
  const assignedProxy = availableProxies.find((entry) => entry.assignedAccountIds.includes(account.id));
  const mode = account.proxyMode ?? "direct";
  const current = mode === "common" ? availableProxies.find((entry) => entry.id === runtime?.gateway.commonProxyId)
    : mode === "account" ? assignedProxy : undefined;
  const zone = useCurrentProxyZone(current);
  const differentRoutes = accountRouteGroup(account, runtime?.accounts ?? []).some((other) =>
    other.id !== account.id && (other.proxyMode !== account.proxyMode
      || (mode === "account" && assignedProxy && !assignedProxy.assignedAccountIds.includes(other.id))));
  const routeDetails = account.proxyAvailable === false
    ? t(mode === "direct" ? "proxies.modes.blocked" : "proxies.routeUnavailable")
    : [
      t(`proxies.modes.${mode}`), current?.endpoint,
      mode !== "direct" && (zone || t("proxies.zoneUnconfirmed")),
      current?.lastCheck && t("proxies.checkedAt", { time: formatShortDateTime(current.lastCheck.checkedAtMs, i18n.language) }),
    ].filter(Boolean).join(" · ");
  const savedChoice: AccountProxyChoice = account.proxyMode === "account" ? assignedProxy ? "stored" : "custom" : account.proxyMode ?? "direct";
  const [draft, setDraft] = useState<AccountProxyDraft | null>(null);
  const [choice, proxyId, proxyUrl] = draft ?? [savedChoice, assignedProxy?.id ?? "", ""];
  const [unavailable, setUnavailable] = useState(false);
  const routeName = useId();
  const apply = async () => {
    const captured = await captureOperationResult(
      (work) => perform(`proxy-${account.id}`, work, "feedback.saved", { backgroundRefresh: true }),
      async () => {
        if (choice === "direct") {
          await relayCommands.setAccountProxy(account.id, null, true);
          return null;
        }
        if (choice === "common") {
          await relayCommands.setAccountProxy(account.id, null);
          return null;
        }
        if (choice === "automatic") return relayCommands.assignAutomaticProxies([account.id]);
        if (choice === "stored") return relayCommands.assignStoredProxy(account.id, proxyId);
        await relayCommands.setAccountProxy(account.id, proxyUrl.trim());
        return null;
      },
    );
    if (!captured.ok) return;
    if (captured.value?.unavailable) {
      setUnavailable(true);
      return;
    }
    onClose();
  };
  const directBlocked = Boolean(runtime?.gateway.accountProxyRequired);
  const commonConfigured = Boolean(runtime?.gateway.commonProxyConfigured);
  const blocked = {
    direct: directBlocked,
    common: !commonConfigured,
    stored: !availableProxies.some((entry) => entry.id === proxyId),
    custom: !proxyUrl.trim(),
    automatic: !(pool?.total || assignedProxy),
  };
  const valid = Boolean(pool) && !blocked[choice];
  const selectChoice = (selectedChoice: AccountProxyChoice) => {
    setDraft([selectedChoice, selectedChoice === "stored" ? proxyId || availableProxies[0]?.id || "" : proxyId, proxyUrl]);
    setUnavailable(false);
  };
  const routeOption = (optionChoice: AccountProxyChoice, Icon: IconComponent, label: string, disabled = false, hint?: string) => (
    <ProxyRouteChoice name={routeName} checked={choice === optionChoice} disabled={disabled} icon={<Icon aria-hidden />}
      label={label} hint={hint} onChange={() => selectChoice(optionChoice)} />
  );
  return (
    <Dialog
      className="relay-editor-dialog account-proxy-dialog"
      title={t("proxies.accountTitle")}
      subtitle={<p className="proxy-dialog-subject" data-relay-tooltip={account.label}>{account.label}</p>}
      onClose={onClose}
      footer={<>
        <Button variant="secondary" onClick={onClose}>{t("common.cancel")}</Button>
        {!pool && failed ? <ProxyPoolRetryButton load={load} />
          : <Button variant="primary" busy={busy === `proxy-${account.id}`} disabled={!valid} onClick={() => void apply()}>{t("common.save")}</Button>}
      </>}
    >
      <div className="proxy-route-form">
        {!pool ? <ProxyPoolReadNotice failed={failed} /> : <>
          <fieldset className="proxy-route-choices">
            <legend className="sr-only">{t("proxies.accountRoute")}</legend>
            {routeOption("direct", Globe, t("proxies.direct"), directBlocked, directBlocked ? t("proxies.directBlockedHint") : undefined)}
            {routeOption("automatic", Sparkles, t("proxies.assignAutomatically"), blocked.automatic, t("proxies.storedAvailable", { count: pool.total }))}
            {routeOption("stored", Database, t("proxies.chooseStored"), !availableProxies.length)}
            {routeOption("custom", Plus, t("proxies.addCustom"))}
            {commonConfigured ? routeOption("common", Network, t("proxies.useCommon")) : null}
          </fieldset>
          {choice === "stored" && availableProxies.length ? <div className="proxy-route-control">
            <OptionMenu className="field-option-menu" label={t("proxies.chooseStored")} value={proxyId} onChange={(proxyId) => setDraft([choice, proxyId, proxyUrl])} options={availableProxies.map((proxyEntry) => ({ value: proxyEntry.id, label: proxyEntry.endpoint }))} />
          </div> : null}
          {choice === "custom" ? <div className="proxy-route-control">
            <SecretField label={t("proxies.proxyUrl")} value={proxyUrl} onChange={(proxyUrl) => setDraft([choice, proxyId, proxyUrl])} placeholder={t("proxies.proxyPlaceholder")} />
          </div> : null}
          <p className="form-note proxy-saved-route">{t("proxies.savedRoute", { route: routeDetails })}</p>
          {differentRoutes ? <p className="form-note">{t("proxies.methodsDiffer")}</p> : null}
        </>}
        {unavailable ? <p role="alert" className="form-note error-text">{t("proxies.noStoredProxy")}</p> : null}
      </div>
    </Dialog>
  );
}

export function BulkProxyDialog({ accountIds, onClose }: { accountIds: string[]; onClose: () => void }) {
  const { t } = useTranslation();
  const { runtime, busy, perform } = useRelayState();
  const { pool, setPool, failed, load } = useProxyPool();
  const [assignmentResult, setAssignmentResult] = useState<StoredProxyAssignmentResult | null>(null);
  const selectedSet = useMemo(() => new Set(accountIds), [accountIds]);
  const accounts = (runtime?.accounts ?? []).filter((account) => selectedSet.has(account.id));
  const needProxy = accounts.filter((account) => account.proxyMode !== "account").length;
  const assigning = busy === "proxy-bulk";
  const assign = async () => {
    const captured = await captureOperationResult(
      (work) => perform("proxy-bulk", work, "feedback.saved", { backgroundRefresh: true }),
      () => relayCommands.assignAutomaticProxies(accounts.map((account) => account.id)),
    );
    if (captured.ok && captured.value) {
      setAssignmentResult(captured.value);
      setPool(captured.value.pool);
    }
  };
  return <Dialog
    className="relay-editor-dialog proxy-bulk-dialog"
    title={t("proxies.bulkTitle")}
    onClose={onClose}
    dismissible={!assigning}
    footer={assignmentResult ? <Button variant="primary" onClick={onClose}>{t("common.done")}</Button> : <>
      <Button disabled={assigning} onClick={onClose}>{t("common.cancel")}</Button>
      {!pool && failed ? <ProxyPoolRetryButton load={load} />
        : <Button variant="primary" busy={assigning} disabled={!pool || !accounts.length || (needProxy > 0 && pool.total === 0)} onClick={() => void assign()}>{t("proxies.assignAutomatically")}</Button>}
    </>}
  >
    {assignmentResult ? <p role="status" className={`proxy-dialog-notice ${assignmentResult.unavailable ? "warning-text" : "success-text"}`}>
      {assignmentResult.unavailable ? <CircleAlert aria-hidden /> : <CircleCheck aria-hidden />}
      {t("proxies.bulkStoredResult", assignmentResult)}
    </p> : !pool ? <ProxyPoolReadNotice failed={failed} /> : <div className="relay-form">
      <dl className="proxy-assignment-summary">
        <div><dt>{t("connections.accounts")}</dt><dd>{accounts.length}</dd></div>
        <div><dt>{t("proxies.needProxy")}</dt><dd>{needProxy}</dd></div>
        <div><dt>{t("proxies.storage")}</dt><dd>{pool.total}</dd></div>
      </dl>
      {needProxy > 0 && pool.total === 0 ? <p className="proxy-dialog-notice warning-text"><CircleAlert aria-hidden />{t("proxies.noStored")}</p> : null}
    </div>}
  </Dialog>;
}
