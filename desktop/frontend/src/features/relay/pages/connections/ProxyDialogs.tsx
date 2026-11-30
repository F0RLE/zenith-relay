import { useEffect, useMemo, useRef, useState } from "react";
import { useRefreshSafeDraft } from "../../hooks/useRefreshSafeDraft";
import type { TFunction } from "i18next";
import { CircleAlert, CircleCheck, Database, Download, Eye, EyeOff, Globe, Loader2, Network, Pencil, Plus, RefreshCw, Server, Shuffle, Trash2, Upload, UsersRound, WifiOff, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { relayCommands } from "../../api/commands";
import type { AccountSummary, ProxyCheckResult, ProxyPoolEntry, ProxyPoolImportResult, ProxyPoolSummary, StoredProxyAssignmentResult } from "../../api/types";
import { accountPlanRows, matchesAccountPlanRow } from "../../accountPlanModel";
import { AccountBadges, ActionMenu, ActionMenuItem, Button, Dialog, EmptyState, IconButton, OptionMenu, SecretField, StatusIcon, useConfirm } from "../../components/Ui";
import { useRelayState } from "../../state/RelayStateProvider";
import { retainSelectedIds, setVisibleIdsSelected, toggleSelectedId } from "../../state/selectionModel";
import { captureOperationResult } from "../../state/relayOperationModel";
import { createQueryMatcher } from "../../../../../../../shared/frontend/collectionHelpers";
import { formatShortDateTime } from "../../dateFormatting";
import { NoResults } from "./connectionHelpers";
import { useProxyPool } from "../../hooks/useProxyPool";
import type { ProxyChecks } from "./useProxyChecks";
import { buildProxyBindings, filterProxyRows, latestProxyCheck, proxyCountryName, proxyStorageRows, type ProxyCheckState } from "./proxyStorageModel";
import { ProxySpeedTest } from "./ProxySpeedTest";
import { ProxyExportDialog } from "./ProxyExportDialog";
import { AccountCardLayout } from "./AccountCard";

type AccountProxyChoice = "direct" | "automatic" | "stored" | "custom" | "common";

const EMPTY_PROXIES: readonly ProxyPoolEntry[] = [];

export function ProxyStorageView({ revision, diagnostics, onImport }: { revision: number; diagnostics: ProxyChecks; onImport: () => void }) {
  const { t, i18n } = useTranslation();
  const { runtime, busy, perform } = useRelayState();
  const confirm = useConfirm();
  const { pool, setPool, failed, load } = useProxyPool(true, revision);
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<string[]>([]);
  const [managedProxyId, setManagedProxyId] = useState<string | null>(null);
  const [renamedProxyId, setRenamedProxyId] = useState<string | null>(null);
  const [exportIds, setExportIds] = useState<string[] | null>(null);
  const selectAllRef = useRef<HTMLInputElement>(null);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const entries = pool?.entries ?? EMPTY_PROXIES;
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
  const selectedSet = useMemo(() => new Set(selected), [selected]);
  const someVisibleSelected = selectedSet.size > 0 && visibleRows.some(({ entry }) => selectedSet.has(entry.id));
  const allSelectableSelected = someVisibleSelected && visibleRows.every(({ entry }) => selectedSet.has(entry.id));
  useEffect(() => {
    if (selectAllRef.current) selectAllRef.current.indeterminate = someVisibleSelected && !allSelectableSelected;
  }, [someVisibleSelected, allSelectableSelected, pool]);
  useEffect(() => setSelected((previous) => retainSelectedIds(previous, entries)), [entries]);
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
    if (proxyIds.some((id) => {
      const binding = bindings.get(id);
      return binding?.sourceNames.length || binding?.isCommon;
    })) {
      setDeleteError(t("proxies.deleteBlocked"));
      return;
    }
    const removing = new Set(proxyIds);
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
      setSelected([]);
    }
  };
  if (failed && !pool) {
    return <EmptyState
      title={t("proxies.storageUnavailable")}
      description={t("proxies.storageUnavailableHint")}
      action={<Button variant="primary" icon={<RefreshCw aria-hidden />} onClick={() => void load()}>{t("common.retry")}</Button>}
    />;
  }
  if (!pool) return <div className="center-loading" role="status"><Loader2 className="spin" aria-hidden />{t("common.loading")}</div>;
  const language = i18n.resolvedLanguage ?? i18n.language;
  const managedProxy = pool.entries.find((proxyEntry) => proxyEntry.id === managedProxyId) ?? null;
  const renamedProxy = pool.entries.find((proxyEntry) => proxyEntry.id === renamedProxyId) ?? null;
  const commonProxyControl = runtime?.gateway.commonProxyConfigured ? <Button
    variant="secondary"
    icon={<WifiOff aria-hidden />}
    busy={busy === "proxy-common-clear"}
    disabled={Boolean(busy)}
    onClick={() => void clearCommonProxy()}
  >{t("proxies.clearCommon")}</Button> : null;
  return <div className="proxy-storage connection-workspace">
    {failed ? <div role="alert" className="error-text">{t("proxies.storageUnavailable")} <Button variant="secondary" onClick={() => void load()}>{t("common.retry")}</Button></div> : null}
    {pool.total ? <div className="workspace-controls proxy-controls">
      <div className="relay-status-summary proxy-storage-counts" aria-label={t("proxies.storageSummary")}>
        <div><Network aria-hidden /><strong>{pool.total}</strong><span>{t("proxies.total")}</span></div>
        <div data-tone={pool.total > assignedCount ? "ready" : "muted"}><CircleCheck aria-hidden /><strong>{pool.total - assignedCount}</strong><span>{t("proxies.free")}</span></div>
        <div data-tone="muted"><UsersRound aria-hidden /><strong>{assignedCount}</strong><span>{t("proxies.assigned")}</span></div>
      </div>
      <div className={`connection-command-bar proxy-storage-toolbar${selected.length ? " proxy-selection-toolbar" : ""}`} data-selection={selected.length > 0}>
        <div className="connection-command-context">
          <input
            ref={selectAllRef}
            type="checkbox"
            checked={allSelectableSelected}
            disabled={!visibleRows.length || Boolean(busy)}
            aria-label={t("proxies.selectAllFree")}
            onChange={(event) => setSelected((selectedIds) => setVisibleIdsSelected(selectedIds, visibleRows.map(({ entry }) => entry.id), event.target.checked))}
          />
        {selected.length ? <span className="proxy-selected-count">{t("proxies.selectedCount", { count: selected.length })}</span> : <label className="search-field">
          <span className="sr-only">{t("common.search")}</span>
          <input value={query} onChange={(event) => setQuery(event.target.value)} placeholder={t("proxies.search")} />
        </label>}
        </div>
        <div className="connection-command-actions">
          <IconButton label={t(selected.length ? "proxies.exportSelected" : "proxies.exportAll")} icon={<Download aria-hidden />}
            aria-haspopup="dialog" disabled={Boolean(busy) || failed} onClick={exportProxies} />
          {selected.length ? <>
            <IconButton className="danger" label={t("common.delete")} icon={<Trash2 aria-hidden />} busy={busy === "proxy-delete-selected"} disabled={Boolean(busy)} onClick={() => void remove(selected)} />
            <IconButton label={t("accounts.clearSelection")} icon={<X aria-hidden />} disabled={Boolean(busy)} onClick={() => { setSelected([]); setDeleteError(null); }} />
          </> : <>
          {commonProxyControl}
          <IconButton label={t("common.refresh")} icon={<RefreshCw aria-hidden />} disabled={Boolean(busy)} onClick={() => void load()} />
          </>}
        </div>
      </div>
    </div> : commonProxyControl ? <div className="inline-actions">{commonProxyControl}</div> : null}
    {deleteError ? <p className="proxy-storage-error" role="alert"><CircleAlert aria-hidden />{deleteError}</p> : null}
    {!pool.total ? <EmptyState title={t("proxies.emptyTitle")} description={t("proxies.emptyDescription")} action={<Button variant="primary" icon={<Upload aria-hidden />} onClick={onImport}>{t("proxies.import")}</Button>} />
      : !visibleRows.length ? <NoResults />
        : <div className="account-list proxy-storage-list" role="list">{visibleRows.map(({ entry: proxyEntry, usage, pending, lastCheck }) => {
          const { state, location, checkedAt, label: statusLabel, tone } = proxyCheckPresentation(lastCheck, pending, language, t);
          const label = proxyEntry.label || proxyEntry.endpoint;
          const diagnosticHint = [location, statusLabel, checkedAt,
            lastCheck?.ipv4 ? `IPv4: ${lastCheck.ipv4}` : lastCheck?.ip,
            lastCheck?.ipv6 ? `IPv6: ${lastCheck.ipv6}` : null,
            lastCheck?.timezone,
            lastCheck?.locationErrorCode ? t(`proxies.locationErrors.${lastCheck.locationErrorCode}`, { defaultValue: t("proxies.geoUnknown") }) : null,
            lastCheck?.errorCode ? t(`proxies.checkErrors.${lastCheck.errorCode}`, { defaultValue: t("proxies.checkFailed") }) : null,
          ].filter(Boolean).join("\n");
          return <ProxySpeedTest key={proxyEntry.id} proxyId={proxyEntry.id} disabled={Boolean(busy)}>{(speedAction, speedValue) => <AccountCardLayout
            className="proxy-storage-row"
            label={label}
            identityVisible
            selected={selectedSet.has(proxyEntry.id)}
            selectionDisabled={Boolean(busy)}
            onToggleSelected={() => setSelected((ids) => toggleSelectedId(ids, proxyEntry.id))}
            icon={<StatusIcon className="account-kind-icon" status={tone} label={statusLabel}><Network aria-hidden /></StatusIcon>}
            details={proxyEntry.label && proxyEntry.label !== proxyEntry.endpoint ? <small className="proxy-card-endpoint" data-relay-tooltip={proxyEntry.endpoint}>{proxyEntry.endpoint}</small> : null}
            menu={<ActionMenu className="account-row-menu">
                <ActionMenuItem icon={<Pencil aria-hidden />} disabled={Boolean(busy)} onClick={() => setRenamedProxyId(proxyEntry.id)}>{t("proxies.rename")}</ActionMenuItem>
                <ActionMenuItem icon={<Download aria-hidden />} aria-haspopup="dialog" disabled={Boolean(busy) || failed} onClick={event => {
                  event.currentTarget.closest("details")?.querySelector("summary")?.focus({ preventScroll: true });
                  setExportIds([proxyEntry.id]);
                }}>{t("proxies.export")}</ActionMenuItem>
                <ActionMenuItem danger icon={<Trash2 aria-hidden />} disabled={Boolean(busy)} onClick={() => void remove([proxyEntry.id])}>{t("common.delete")}</ActionMenuItem>
              </ActionMenu>}
            actions={<>
              <IconButton label={t("proxies.testConnection")} icon={<Globe aria-hidden />} disabled={Boolean(busy) || pending} onClick={() => void diagnostics.check(proxyEntry.id)} />
              {speedAction}
              <IconButton label={t("proxies.manageAccounts")} icon={<UsersRound aria-hidden />} disabled={Boolean(busy)} onClick={() => setManagedProxyId(proxyEntry.id)} />
            </>}
          >
            <div className="proxy-card-details">
              <div className="proxy-card-location" data-relay-tooltip={diagnosticHint} tabIndex={0} data-state={state}>
                <span className="proxy-region">{location || (pending || !lastCheck ? statusLabel : t("proxies.geoUnknown"))}</span>
              </div>
              <span className="proxy-card-latency" data-relay-tooltip={t("proxies.latencyHint")} tabIndex={0}>{lastCheck && Number.isFinite(lastCheck.elapsedMs) ? t("proxies.latency", { ms: lastCheck.elapsedMs }) : "—"}</span>
              {speedValue}
              <span className="proxy-card-accounts" data-relay-tooltip={t("proxies.accounts")} tabIndex={0} aria-label={`${t("proxies.accounts")}: ${usage.accountNames.length}`}><UsersRound aria-hidden />{usage.accountNames.length}</span>
              {usage.isCommon || usage.sourceNames.length ? <span className="proxy-card-uses">
                {usage.isCommon ? <span data-relay-tooltip={t("proxies.useCommon")} aria-label={t("proxies.useCommon")} tabIndex={0}><Network aria-hidden /></span> : null}
                {usage.sourceNames.length ? <span data-relay-tooltip={`${t("proxies.sourceCount", { count: usage.sourceNames.length })}\n${usage.sourceNames.join(", ")}`} tabIndex={0}><Server aria-hidden />{usage.sourceNames.length}</span> : null}
              </span> : null}
            </div>
          </AccountCardLayout>}</ProxySpeedTest>;
        })}</div>}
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

const proxyCheckStates = {
  pending: { label: "proxies.checking", tone: "info", Icon: Loader2 },
  success: { label: "proxies.checkSuccess", tone: "ready", Icon: CircleCheck },
  failed: { label: "proxies.checkFailed", tone: "error", Icon: CircleAlert },
  unknown: { label: "proxies.notChecked", tone: "disabled", Icon: Globe },
} as const;

function proxyCheckPresentation(check: ProxyCheckResult | undefined, pending: boolean, language: string, t: TFunction) {
  const success = Boolean(check?.ip && !check.errorCode);
  const state = pending ? "pending" : success ? "success" : check ? "failed" : "unknown";
  const { label, tone, Icon } = proxyCheckStates[state];
  const country = check?.countryCode ? proxyCountryName(check.countryCode, language) : null;
  const location = [...new Set([country, check?.city ?? check?.region].filter(Boolean))].join(" · ");
  const checkedAt = check ? t("proxies.checkedAt", { time: formatShortDateTime(check.checkedAtMs, language) }) : null;
  return { state, success, label: t(label), tone, Icon, location, checkedAt };
}

function ProxyDiagnostic({ state, saved }: { state: ProxyCheckState | undefined; saved?: ProxyPoolEntry["lastCheck"] }) {
  const { t, i18n } = useTranslation();
  const proxyCheckResult = latestProxyCheck({ lastCheck: saved ?? null }, state?.result);
  const pending = Boolean(state?.pending);
  const { state: status, success, Icon, label, location, checkedAt } = proxyCheckPresentation(
    proxyCheckResult, pending, i18n.resolvedLanguage ?? i18n.language, t,
  );
  const details = [
    checkedAt,
    t("proxies.latencyHint"),
    proxyCheckResult?.ipv4 ? `IPv4: ${proxyCheckResult.ipv4}` : null,
    proxyCheckResult?.ipv6 ? `IPv6: ${proxyCheckResult.ipv6}` : null,
    proxyCheckResult?.timezone,
    proxyCheckResult?.region,
    proxyCheckResult?.locationErrorCode ? t(`proxies.locationErrors.${proxyCheckResult.locationErrorCode}`, { defaultValue: t("proxies.geoUnknown") }) : null,
    proxyCheckResult?.timing ? t("proxies.checkTiming", {
      queue: proxyCheckResult.timing.queueMs, total: proxyCheckResult.timing.totalMs,
      headers: proxyCheckResult.timing.responseHeadersMs ?? "—", body: proxyCheckResult.timing.responseCompleteMs ?? "—",
    }) : null,
  ].filter(Boolean).join("\n");
  return <div className="proxy-diagnostic" data-relay-tooltip={details} data-state={status} role="status">
    <div className="proxy-diagnostic-status"><Icon className={pending ? "spin" : undefined} aria-hidden /><strong>{label}</strong></div>
    {success && proxyCheckResult ? <>
      <strong className="proxy-region">{location || t("proxies.geoUnknown")}</strong>
      <div className="proxy-diagnostic-details"><code>{proxyCheckResult.ip}</code><small>{t("proxies.latency", { ms: proxyCheckResult.elapsedMs })}</small></div>
    </> : proxyCheckResult && !pending ? <small className="proxy-diagnostic-error">{t(`proxies.checkErrors.${proxyCheckResult.errorCode}`, { defaultValue: t("proxies.checkUnavailable") })}</small> : null}
  </div>;
}

function ProxyAccountsDialog({ proxyEntry, accounts, onSaved, onClose }: { proxyEntry: ProxyPoolEntry; accounts: AccountSummary[]; onSaved: (pool: ProxyPoolSummary) => void; onClose: () => void }) {
  const { t } = useTranslation();
  const { busy, perform, runtime } = useRelayState();
  const [selected, setSelected] = useState(proxyEntry.assignedAccountIds);
  const [query, setQuery] = useState("");
  const inventory = runtime?.accounts ?? accounts;
  const unknownPlan = t("common.unknown");
  const rows = useMemo(() => accountPlanRows(accounts, inventory, unknownPlan), [accounts, inventory, unknownPlan]);
  const matches = createQueryMatcher(query);
  const visible = matches ? rows.filter((row) => matchesAccountPlanRow(row, matches)) : rows;
  const selectedSet = useMemo(() => new Set(selected), [selected]);
  const allSelected = accounts.length > 0 && accounts.every((account) => selectedSet.has(account.id));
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
    wide
    className="connection-dialog proxy-manager-dialog"
    title={t("proxies.manageAccountsTitle")}
    onClose={onClose}
    footer={<>
      <span className="dialog-selection-count">{t("proxies.assignedCount", { count: selected.length })}</span>
      <Button variant="secondary" onClick={onClose}>{t("common.cancel")}</Button>
      <Button variant="primary" busy={busy === `proxy-accounts-${proxyEntry.id}`} onClick={() => void save()}>{t("common.save")}</Button>
    </>}
  >
    <div className="relay-form proxy-account-manager">
      <div className="connection-dialog-context"><Network aria-hidden /><strong>{proxyEntry.endpoint}</strong></div>
      <div className="table-toolbar">
        <label className="toggle-row">
          <input type="checkbox" checked={allSelected} disabled={!accounts.length} onChange={(event) => setSelected(event.target.checked ? accounts.map((account) => account.id) : [])} />
          <span>{t("proxies.selectAll", { count: accounts.length })}</span>
        </label>
        <label className="search-field">
          <span className="sr-only">{t("common.search")}</span>
          <input value={query} onChange={(event) => setQuery(event.target.value)} placeholder={t("common.search")} />
        </label>
      </div>
      <div className="scope-grid proxy-account-grid">{visible.map(({ account, planType }) => <label key={account.id}>
        <input type="checkbox" checked={selectedSet.has(account.id)} onChange={() => setSelected((selectedIds) => toggleSelectedId(selectedIds, account.id))} />
        <span className="proxy-account-identity" data-relay-tooltip={account.label}><strong>{account.label}</strong></span>
        <AccountBadges planType={planType} oauthClientKind={account.oauthClientKind} unknown={unknownPlan} />
      </label>)}</div>
      {!visible.length ? <NoResults /> : null}
      <p className="form-note">{t("proxies.sharedProxyHint")}</p>
    </div>
  </Dialog>;
}

export function ProxyImportDialog({ diagnostics, onImported, onClose }: { diagnostics: ProxyChecks; onImported: () => void; onClose: () => void }) {
  const { t } = useTranslation();
  const { busy, perform } = useRelayState();
  const [content, setContent] = useState("");
  const [revealed, setRevealed] = useState(false);
  const [importResult, setImportResult] = useState<ProxyPoolImportResult | null>(null);
  const { pool: observedPool } = useProxyPool(importResult !== null);
  const proxyUrls = content.split(/\r?\n/).map((proxyLine) => proxyLine.trim()).filter(Boolean);
  const importProxies = async () => {
    const captured = await captureOperationResult(
      (work) => perform("proxy-import", work, "feedback.saved", { backgroundRefresh: true }),
      () => relayCommands.importProxyPool(proxyUrls),
    );
    if (!captured.ok || !captured.value) return;
    const importResult = captured.value;
    setImportResult(importResult);
    setContent("");
    onImported();
  };
  const addedIds = new Set(importResult?.addedProxyIds);
  const observedEntries = new Map(observedPool?.entries.map((entry) => [entry.id, entry]));
  const importedProxyEntries = importResult?.pool.entries
    .filter((entry) => addedIds.has(entry.id))
    .map((entry) => observedEntries.get(entry.id) ?? entry) ?? [];
  return <Dialog
    className="connection-dialog proxy-import-dialog"
    title={t("proxies.importTitle")}
    onClose={onClose}
    footer={importResult ? <>
      <Button variant="secondary" onClick={() => setImportResult(null)}>{t("proxies.addMore")}</Button>
      <Button variant="primary" onClick={onClose}>{t("common.done")}</Button>
    </> : <>
      <Button variant="secondary" onClick={onClose}>{t("common.cancel")}</Button>
      <Button variant="primary" icon={<Upload aria-hidden />} busy={busy === "proxy-import"} disabled={!proxyUrls.length} onClick={() => void importProxies()}>{t("proxies.importCount", { count: proxyUrls.length })}</Button>
    </>}
  >
    <div className="relay-form proxy-import-form">
      {importResult ? <>
        <p className="connection-success" role="status"><CircleCheck aria-hidden />{t("proxies.importResult", importResult)}</p>
        <div className="proxy-import-results">{importedProxyEntries.map((proxyEntry) => <div key={proxyEntry.id}>
          <strong>{proxyEntry.endpoint}</strong>
          <ProxyDiagnostic state={diagnostics.checks[proxyEntry.id]} saved={proxyEntry.lastCheck} />
          <IconButton label={t("proxies.testConnection")} icon={<Globe aria-hidden />} busy={Boolean(diagnostics.checks[proxyEntry.id]?.pending)} onClick={() => void diagnostics.check(proxyEntry.id)} />
        </div>)}</div>
      </> : <>
        <p className="connection-dialog-description">{t("proxies.importHint")}</p>
        <label className="relay-field">
          <span>{t("proxies.proxyList")}</span>
          <div className="proxy-list-field">
            <textarea className={revealed ? "" : "secret-textarea"} value={content} onChange={(event) => setContent(event.target.value)} placeholder={t("proxies.proxyListPlaceholder")} autoComplete="off" spellCheck={false} />
            <IconButton type="button" label={revealed ? t("common.hide") : t("common.reveal")} icon={revealed ? <EyeOff aria-hidden /> : <Eye aria-hidden />} onClick={() => setRevealed((isRevealed) => !isRevealed)} />
          </div>
        </label>
        <div className="proxy-format-line"><code>host:port:user:pass</code><code>user:pass@host:port</code><code>http(s)://...</code></div>
      </>}
    </div>
  </Dialog>;
}

type AccountProxyDraft = [choice: AccountProxyChoice, proxyId: string, proxyUrl: string];

export function AccountProxyDialog({ account: initialAccount, onClose }: { account: AccountSummary; onClose: () => void }) {
  const { t } = useTranslation();
  const { busy, perform, runtime } = useRelayState();
  const account = runtime?.accounts.find((entry) => entry.id === initialAccount.id) ?? initialAccount;
  const { pool } = useProxyPool();
  const availableProxies = pool?.entries ?? [];
  const assignedProxy = availableProxies.find((proxyEntry) => proxyEntry.assignedAccountIds.includes(account.id));
  const savedChoice: AccountProxyChoice = account.proxyMode === "account" ? assignedProxy ? "stored" : "custom" : account.proxyMode ?? "direct";
  const [draft, setDraft] = useState<AccountProxyDraft | null>(null);
  const [choice, proxyId, proxyUrl] = draft ?? [savedChoice, assignedProxy?.id ?? "", ""];
  const [unavailable, setUnavailable] = useState(false);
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
  const routeOption = (optionChoice: AccountProxyChoice, Icon: typeof WifiOff, label: string, disabled = false, hint?: string) => {
    const selected = choice === optionChoice;
    return <button type="button" role="radio" aria-checked={selected} disabled={disabled} className={selected ? "selected" : ""} onClick={() => selectChoice(optionChoice)}>
      <Icon aria-hidden />
      <span><strong>{label}</strong>{hint ? <small>{hint}</small> : null}</span>
    </button>;
  };
  return (
    <Dialog
      title={t("proxies.accountTitle")}
      onClose={onClose}
      footer={<>
        <Button variant="secondary" onClick={onClose}>{t("common.cancel")}</Button>
        <Button variant="primary" busy={busy === `proxy-${account.id}`} disabled={!valid} onClick={() => void apply()}>{t("common.save")}</Button>
      </>}
    >
      <div className="relay-form proxy-route-form">
        {!pool ? null : <>
          <p className="proxy-account-context">{account.label}</p>
          <div className="proxy-route-options" role="radiogroup" aria-label={t("proxies.accountRoute")}>
            {routeOption("direct", WifiOff, t("proxies.direct"), directBlocked, directBlocked ? t("proxies.directBlockedHint") : undefined)}
            {routeOption("automatic", Shuffle, t("proxies.assignAutomatically"), blocked.automatic, t("proxies.storedAvailable", { count: pool.total }))}
            {routeOption("stored", Database, t("proxies.chooseStored"), !availableProxies.length)}
            {routeOption("custom", Plus, t("proxies.addCustom"))}
            {commonConfigured ? routeOption("common", Network, t("proxies.useCommon")) : null}
          </div>
          {choice === "stored" && availableProxies.length ? <div className="proxy-route-control">
            <OptionMenu className="field-option-menu" label={t("proxies.chooseStored")} value={proxyId} onChange={(proxyId) => setDraft([choice, proxyId, proxyUrl])} options={availableProxies.map((proxyEntry) => ({ value: proxyEntry.id, label: proxyEntry.endpoint }))} />
          </div> : null}
          {choice === "custom" ? <div className="proxy-route-control">
            <SecretField label={t("proxies.proxyUrl")} value={proxyUrl} onChange={(proxyUrl) => setDraft([choice, proxyId, proxyUrl])} placeholder={t("proxies.proxyPlaceholder")} />
          </div> : null}
        </>}
        {unavailable ? <p role="alert" className="form-note error-text">{t("proxies.noStoredProxy")}</p> : null}
      </div>
    </Dialog>
  );
}

export function BulkProxyDialog({ accountIds, onClose }: { accountIds: string[]; onClose: () => void }) {
  const { t } = useTranslation();
  const { runtime, busy, perform } = useRelayState();
  const { pool, setPool } = useProxyPool();
  const [assignmentResult, setAssignmentResult] = useState<StoredProxyAssignmentResult | null>(null);
  const selectedSet = useMemo(() => new Set(accountIds), [accountIds]);
  const accounts = (runtime?.accounts ?? []).filter((account) => selectedSet.has(account.id));
  const needProxy = accounts.filter((account) => account.proxyMode !== "account").length;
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
    className="connection-dialog proxy-bulk-dialog"
    title={t("proxies.bulkTitle")}
    onClose={onClose}
    footer={<>
      <Button variant="secondary" onClick={onClose}>{assignmentResult ? t("common.done") : t("common.cancel")}</Button>
      <Button variant="primary" busy={busy === "proxy-bulk"} disabled={!pool || !accounts.length || (needProxy > 0 && pool.total === 0)} onClick={() => void assign()}>{t("proxies.assignAutomatically")}</Button>
    </>}
  >
    <div className="relay-form">
      <div className="proxy-assignment-summary">
        <div><span>{t("connections.accounts")}</span><strong>{accounts.length}</strong></div>
        <div><span>{t("proxies.needProxy")}</span><strong>{needProxy}</strong></div>
        <div><span>{t("proxies.total")}</span><strong>{pool?.total ?? "-"}</strong></div>
      </div>
      <p className="form-note">{t("proxies.bulkStoredHint")}</p>
      {pool && needProxy > 0 && pool.total === 0 ? <p className="form-note warning-text">{t("proxies.noStored")}</p> : null}
      {assignmentResult ? <p role="status" className="form-note success-text">{t("proxies.bulkStoredResult", assignmentResult)}</p> : null}
    </div>
  </Dialog>;
}
