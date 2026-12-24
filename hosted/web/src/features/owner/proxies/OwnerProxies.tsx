import { useEffect, useId, useRef, useState } from "react";
import { countInScope, createQueryMatcher, rowsInScope, selectionState } from "@shared/collections/collectionHelpers";
import { useIdSelection } from "@shared/hooks/useIdSelection";
import { ProxyCardDetails, proxyCardIdentity } from "@shared/proxies/ProxyCardAddress";
import { ProxyImportDialog } from "@shared/proxies/ProxyImportDialog";
import { ControlError } from "@/api/control";
import { changeFailure } from "@/features/changeFailure";
import type { MessageKey } from "@/i18n/types";
import { maxProxyImportBytes, maxProxyImportRows, type ProxyImportResult } from "@/api/connections/savedProxies";
import { ActionConfirmationDialog } from "@/components/ActionConfirmationDialog";
import { CircleCheck, Download, Network, Pencil, Search, Server, Trash, Users } from "@/components/Icons";
import { CopyButton } from "@/components/CopyButton";
import { Dialog } from "@/components/Dialog";
import { downloadBlob } from "@/components/downloadBlob";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { useWorkspaceFeedback, WorkspaceReadFailure } from "@/features/app/WorkspaceFeedback";
import { ResourceMenu } from "@/components/ResourceMenu";
import { ConnectionCommandButton, ConnectionControls, ConnectionRefreshButton, type ConnectionRefresh } from "../connections/ConnectionControls";
import { ResourceCardHeading } from "../connections/ResourceCardControls";
import { SelectionControl } from "@shared/ui/SelectionCheck";
import { exportProxyAddresses, safeProxyEndpoint } from "./proxyPresentation";
import type { OwnerProxy } from "./proxyPresentation";
import "./owner-proxies.css";

type ProxyExport = ReturnType<typeof exportProxyAddresses>;
type ProxyAccount = { id: string; name: string };
type ProxyStorage = {
  ready: boolean;
  accountBindingsReady: boolean;
  failed: boolean;
  readError?: MessageKey | undefined;
  refresh: ConnectionRefresh;
  import: (value: string) => Promise<ProxyImportResult>;
  rename: (id: string, label: string) => Promise<void>;
  remove: (ids: string[]) => Promise<void>;
};

export function OwnerProxies({ entries, accounts, storage, active, importOpen, onCloseImport }: {
  entries: OwnerProxy[]; accounts?: readonly ProxyAccount[] | undefined;
  storage: ProxyStorage;
  active: boolean; importOpen: boolean; onCloseImport: () => void;
}) {
  const { t, locale } = useLocale();
  const { success } = useWorkspaceFeedback();
  const [query, setQuery] = useState("");
  const { selectedIds, clear, deselect, retain, setInScope, toggle } = useIdSelection();
  const [exporting, setExporting] = useState<ProxyExport>();
  const [renaming, setRenaming] = useState<OwnerProxy | null>(null);
  const [managedId, setManagedId] = useState<string | null>(null);
  const [deleting, setDeleting] = useState<string[]>([]);
  const [label, setLabel] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<MessageKey>();
  const flight = useRef(false);
  useEffect(() => { if (!active) { setRenaming(null); setManagedId(null); setDeleting([]); clear(); setExporting(undefined); } }, [active, clear]);
  useEffect(() => retain(entries), [entries, retain]);
  const matches = createQueryMatcher(query, locale);
  const accountMatches = matches && accounts?.length
    ? new Set(accounts.filter(account => matches(account.name)).map(account => account.id)) : undefined;
  const visible = matches ? entries.filter(entry =>
    matches(entry.label) || matches(safeProxyEndpoint(entry.endpoint)) ||
    accountMatches && entry.assignedAccountIds.some(id => accountMatches.has(id)),
  ) : entries;
  const selectedEntries = rowsInScope(entries, selectedIds, entry => entry.id);
  const visibleSelected = visible === entries ? selectedEntries.length : countInScope(visible, selectedIds, entry => entry.id);
  const { checked: allVisibleSelected } = selectionState(visible.length, visibleSelected);
  const total = storage.ready ? entries.length : null;
  const assigned = entries.filter(isAssigned).length;
  const assignmentsKnown = total !== null && (assigned === total || storage.accountBindingsReady);
  const free = assignmentsKnown ? entries.length - assigned : null;
  const accountCountsKnown = accounts !== undefined && storage.accountBindingsReady;
  const accountAction = accounts && t("ownerProxies.linkedAccounts");
  const managing = managedId === null ? undefined : entries.find(entry => entry.id === managedId);
  const affectedByRemoval = entries.some(entry => deleting.includes(entry.id) && (entry.sourceCount ?? 0) > 0);
  function reviewExport(scope: readonly OwnerProxy[]) {
    const result = exportProxyAddresses(scope);
    if (result.count) setExporting(result);
  }
  function toggleVisible() {
    setInScope(visible.map(entry => entry.id), !allVisibleSelected);
  }
  async function change(run: () => Promise<void>, complete: () => void) {
    if (flight.current) return;
    flight.current = true;
    setBusy(true); setError(undefined);
    try { await run(); complete(); success(t("feedback.saved")); }
    catch (err) {
      setError(err instanceof ControlError && err.code === "proxy_in_use" ? "ownerProxies.inUse" : changeFailure(err, "ownerProxies.changeFailed"));
    } finally { flight.current = false; setBusy(false); }
  }
  function remove() {
    void change(() => storage.remove(deleting), () => {
      deselect(deleting);
      setDeleting([]);
    });
  }
  function rename(entry: OwnerProxy) {
    void change(() => storage.rename(entry.id, label.trim()), () => setRenaming(null));
  }

  function exportButton(label: "ownerProxies.exportAll" | "ownerProxies.exportSelected", scope: OwnerProxy[]) {
    return <ConnectionCommandButton label={label} icon={<Download aria-hidden />} dialog
      disabled={!scope.some(entry => safeProxyEndpoint(entry.endpoint))} onClick={() => reviewExport(scope)} />;
  }

  return <div className="owner-proxies">
    <ConnectionControls layout="proxies" label="ownerProxies.title" searchLabel="ownerProxies.search"
      searchPlaceholder={accounts ? "ownerProxies.searchWithAccounts" : "ownerProxies.searchPlaceholder"} query={query} onQuery={setQuery}
      stats={[
        { label: "ownerProxies.total", value: total, icon: <Network aria-hidden /> },
        { label: "ownerProxies.free", value: free, icon: <CircleCheck aria-hidden />, tone: free ? "ready" : "muted" },
        { label: "ownerProxies.assigned", value: assignmentsKnown ? assigned : null, icon: <Users aria-hidden />, tone: "muted" },
      ]}
      tools={<>
        {exportButton("ownerProxies.exportAll", entries)}
        <ConnectionRefreshButton refresh={storage.refresh} />
      </>}
      selection={{ visible: visible.length, count: selectedEntries.length, visibleSelected,
        selectLabel: "ownerProxies.selectAll", countLabel: "ownerProxies.selectedCount", clearLabel: "ownerProxies.clearSelection",
        toggleAll: toggleVisible, clear,
        actions: <>
          {exportButton("ownerProxies.exportSelected", selectedEntries)}
          <ConnectionCommandButton label="ownerProxies.deleteSelected" icon={<Trash aria-hidden />} dialog danger
            onClick={() => { setError(undefined); setDeleting(selectedEntries.map(entry => entry.id)); }} />
        </>,
      }} />
    {storage.failed && storage.ready && <WorkspaceReadFailure message={t(storage.readError ?? "unavailable.server")}
      busy={storage.refresh.disabled} retry={storage.refresh.run} />}
    {storage.failed && !storage.ready && <FailureNotice message={t(storage.readError ?? "unavailable.server")}>
      <button className="key-button key-secondary" type="button" disabled={storage.refresh.disabled}
        onClick={storage.refresh.run}>{t("common.retry")}</button></FailureNotice>}
    {!entries.length ? !storage.ready ? !storage.failed && <WorkspacePending className="form-note" />
      : <WorkspaceEmpty heading icon={Network} title={t("ownerProxies.empty")} />
      : !visible.length ? <WorkspaceEmpty icon={Search} title={t("ownerProxies.noResults")} />
      : <div className="owner-resource-grid">
      {visible.map(entry => <ProxyCard key={entry.id} entry={entry} active={active}
        selected={selectedIds.has(entry.id)}
        onSelect={() => toggle(entry.id)}
        onRename={() => { setError(undefined); setRenaming(entry); setLabel(entry.label ?? ""); }}
        onExport={() => reviewExport([entry])} onDelete={() => { setError(undefined); setDeleting([entry.id]); }}
        accountCount={accountCountsKnown ? entry.assignedAccountIds.length : null} accountAction={accountAction}
        onManage={() => setManagedId(entry.id)} />)}
    </div>}
    {exporting && active && <ProxyExportDialog result={exporting} onClose={() => setExporting(undefined)} />}
    {importOpen && active && <OwnerProxyImport onClose={onCloseImport} persist={storage.import} />}
    {renaming && <Dialog title={t("ownerProxies.rename")} className="owner-proxy-dialog" dismissible={!busy} onClose={() => setRenaming(null)}>
      <form className="owner-proxy-form" onSubmit={event => { event.preventDefault(); rename(renaming); }}>
        <div className="owner-proxy-context"><Network aria-hidden="true" /><span>{safeProxyEndpoint(renaming.endpoint)}</span></div>
        <label>{t("common.name")}<input data-initial-focus value={label} maxLength={80} disabled={busy}
          autoComplete="off" onChange={event => setLabel(event.target.value)} /></label>
        {error && <p className="source-form-error" role="alert">{t(error)}</p>}
        <div className="button-row"><button type="button" className="button" disabled={busy} onClick={() => setRenaming(null)}>{t("common.cancel")}</button>
          <button type="submit" className="button primary-button" disabled={busy}>{t("common.save")}</button></div>
      </form>
    </Dialog>}
    {active && managing && accounts && <LinkedProxyAccounts proxy={managing}
      accounts={accountCountsKnown ? accounts : undefined} onClose={() => setManagedId(null)} />}
    {deleting.length > 0 && <ActionConfirmationDialog title={t("ownerProxies.deleteTitle")}
      consequence={t("ownerProxies.deleteConfirm", { count: deleting.length.toLocaleString(locale) })}
      confirmLabel={t("ownerProxies.delete")} destructive busy={busy} blocked={affectedByRemoval}
      close={() => setDeleting([])} confirm={remove}>
      {affectedByRemoval && !error &&
        <p className="form-note">{t("ownerProxies.inUse")}</p>}
      {error && <FailureNotice message={t(error)} />}
    </ActionConfirmationDialog>}
  </div>;
}

const isAssigned = (entry: OwnerProxy) => (entry.sourceCount ?? 0) > 0 || entry.assignedAccountIds.length > 0;

export function ProxyCard({ entry, active, selected, onSelect, onRename, onExport, onDelete, accountCount, accountAction, onManage }: {
  entry: OwnerProxy; active: boolean; selected: boolean; onSelect: () => void;
  onRename?: (() => void) | undefined; onExport: () => void; onDelete?: (() => void) | undefined; onManage: () => void;
  accountCount: number | null; accountAction: string | undefined;
}) {
  const { t, locale } = useLocale();
  const accountCountId = useId();
  const endpoint = safeProxyEndpoint(entry.endpoint);
  const name = entry.label || endpoint || t("ownerProxies.invalidEndpoint");
  const identity = proxyCardIdentity(name, endpoint, "owner-source-endpoint");
  const count = accountCount?.toLocaleString(locale);
  const countLabel = count === undefined ? t("ownerProxies.accountsUnknown") : t("ownerProxies.accounts", { count });
  const sources = entry.sourceCount ? entry.sourceCount.toLocaleString(locale) : undefined;
  const sourceLabel = sources && t("ownerProxies.sourceCount", { count: sources });
  const load = entry.load;
  const speed = (bps: number) => (bps / 1e6).toLocaleString(locale, { maximumFractionDigits: 1 });
  const rates = [load?.down != null && `↓ ${speed(load.down)}`, load?.up != null && `↑ ${speed(load.up)}`].filter(Boolean);

  return <article className="owner-resource-card owner-proxy-card" aria-label={name} data-status="idle" data-selected={selected || undefined}>
    <ResourceCardHeading name={name} tone="idle" icon={<Network aria-hidden="true" />}
      heading={identity.heading} meta={identity.detail}
      actions={<>
        <ResourceMenu name={name} active={active} actions={[
          { label: t("ownerProxies.rename"), icon: <Pencil aria-hidden="true" />, dialog: true, disabled: !onRename, run: () => onRename?.() },
          { label: t("ownerProxies.export"), icon: <Download aria-hidden="true" />, dialog: true, disabled: !endpoint, run: onExport },
          { label: t("ownerProxies.delete"), icon: <Trash aria-hidden="true" />, dialog: true, danger: true, disabled: !onDelete, run: () => onDelete?.() },
        ]} />
        <SelectionControl label={t("ownerProxies.select", { name })} checked={selected} onChange={onSelect} />
      </>} />
    <ProxyCardDetails
      location={load ? <span className="proxy-card-location" tabIndex={0} data-relay-tooltip={t("workers.capacity")}>
        {t("workers.requests")} {load.active} / {load.capacity}</span>
        : <UnmeasuredProxyMetric className="proxy-card-location" label={t("ownerProxies.locationUnknown")} />}
      latency={load?.connect != null ? <span className="proxy-card-latency" tabIndex={0}
        data-relay-tooltip={t("ownerProxies.connectTime")}>{load.connect} {t("workers.ms")}</span>
        : <UnmeasuredProxyMetric className="proxy-card-latency" label={t("ownerProxies.latencyUnknown")} />}
      speed={rates.length ? <span className="proxy-speed-value" tabIndex={0}
        data-relay-tooltip={t("ownerProxies.observedRate")}>{rates.join("  ")} {t("workers.mbps")}</span>
        : <UnmeasuredProxyMetric className="proxy-speed-value" label={t("ownerProxies.speedUnknown")} />}
      accounts={{ icon: <Users aria-hidden />, count: count ?? "—", descriptionId: accountCountId, tooltip: countLabel }}
      sources={sources && sourceLabel ? { icon: <Server aria-hidden />, count: sources, tooltip: sourceLabel } : undefined} />
    {accountAction && <footer className="owner-resource-footer relay-card-action-strip">
      <button type="button" className="relay-icon-button" aria-label={accountAction} data-relay-tooltip={accountAction}
        aria-describedby={accountCountId} aria-haspopup="dialog" disabled={accountCount === null} onClick={onManage}>
        <Users aria-hidden="true" />
      </button>
    </footer>}
  </article>;
}

function UnmeasuredProxyMetric({ className, label }: { className: string; label: string }) {
  return <span className={className} data-relay-tooltip={label} data-relay-tooltip-press="" tabIndex={0}>
    <span aria-hidden="true">—</span><span className="sr-only">{label}</span>
  </span>;
}

export function LinkedProxyAccounts({ proxy, accounts, onClose }: {
  proxy: OwnerProxy; accounts: readonly ProxyAccount[] | undefined; onClose: () => void;
}) {
  const { t } = useLocale();
  const linked = new Set(proxy.assignedAccountIds);
  const assigned = accounts?.filter(account => linked.has(account.id));
  return <Dialog title={t("ownerProxies.linkedAccounts")} className="owner-proxy-dialog" onClose={onClose}
    subtitle={proxy.label || safeProxyEndpoint(proxy.endpoint) || t("ownerProxies.invalidEndpoint")}>
    {!assigned ? <p className="form-note" role="status">{t("ownerProxies.accountsUnknown")}</p>
      : assigned.length ? <ul className="owner-proxy-linked-accounts" role="list">
        {assigned.map(account => <li key={account.id}><Users aria-hidden="true" />{account.name}</li>)}
      </ul> : <WorkspaceEmpty compact icon={Users} title={t("ownerProxies.noLinkedAccounts")} />}
  </Dialog>;
}

export function ProxyExportDialog({ result: { text, count }, onClose }: { result: ProxyExport; onClose: () => void }) {
  const { t, locale } = useLocale();
  function download() {
    downloadBlob(new Blob([text], { type: "text/plain;charset=utf-8" }), "relay-proxies.txt");
    onClose();
  }
  return <Dialog title={t("ownerProxies.exportTitle")} className="owner-proxy-dialog owner-proxy-export" onClose={onClose}>
    <p className="form-note">{t("ownerProxies.exportSummary", { count: count.toLocaleString(locale) })}</p>
    <div className="owner-proxy-export-actions">
      <CopyButton label={t("ownerProxies.copy")} text={text} />
      <button type="button" className="button primary-button" onClick={download}><Download aria-hidden="true" /><span>{t("ownerProxies.download")}</span></button>
    </div>
  </Dialog>;
}

function OwnerProxyImport({ persist, onClose }: {
  persist: ProxyStorage["import"]; onClose: () => void;
}) {
  const { t, locale } = useLocale();
  const invalidLines = (lines: number[]) => t("ownerProxies.invalidLines", { lines: lines.join(", ") });
  return <ProxyImportDialog<ProxyImportResult> Dialog={Dialog} onClose={onClose}
    labels={{
      title: t("ownerProxies.import"), list: t("ownerProxies.proxyList"), placeholder: t("ownerProxies.proxyPlaceholder"),
      reveal: t("ownerProxies.reveal"), hide: t("ownerProxies.hide"), cancel: t("common.cancel"),
      addMore: t("ownerProxies.addMore"), done: t("common.done"),
      submit: count => count ? t("ownerProxies.importCount", { count: count.toLocaleString(locale) }) : t("ownerProxies.importSubmit"),
      summary: ({ added, duplicates }) => t("ownerProxies.savedResult",
        { added: added.toLocaleString(locale), duplicates: duplicates.toLocaleString(locale) }),
    }}
    validate={draft => {
      const { text } = draft;
      if (text.length > maxProxyImportBytes || new TextEncoder().encode(text).length > maxProxyImportBytes)
        return t("ownerProxies.tooLarge");
      const { lines } = draft;
      if (lines.length > maxProxyImportRows) return t("ownerProxies.tooMany");
    }}
    onImport={async ({ text }) => {
      try {
        return { result: await persist(text) };
      } catch (err) {
        if (err instanceof ControlError && err.code === "invalid_proxy_list") {
          const rejected = err.details?.lines;
          if (Array.isArray(rejected) && rejected.length && rejected.every(line => Number.isSafeInteger(line) && line > 0)) {
            return { error: invalidLines(rejected), invalid: true };
          }
          return { error: t("ownerProxies.invalidList") };
        }
        return { error: t(err instanceof ControlError && err.code === "proxy_inventory_full"
          ? "ownerProxies.inventoryFull" : "ownerProxies.importFailed") };
      }
    }} />;
}
