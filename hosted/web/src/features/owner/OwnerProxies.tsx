import { useEffect, useId, useRef, useState } from "react";
import type { ReactNode } from "react";
import { CircleCheck, Download, Gauge, Globe, Network, Plus, RefreshCw, Trash, Users, X } from "../../components/Icons";
import { CopyButton } from "../../components/CopyButton";
import { Dialog } from "../../components/Dialog";
import { useLocale } from "../../i18n/LocaleProvider";
import type { OwnerConnection } from "./model";
import { ResourceMenu } from "../../components/ResourceMenu";
import { ResourceCardHeading } from "./OwnerResourceCard";
import { ResourceSelection } from "./ResourceSelection";
import { assignProxyAccounts, exportProxyAddresses, parseProxyImport, safeProxyEndpoint } from "./proxyPresentation";
import type { OwnerProxy } from "./proxyPresentation";
import "./owner-proxies.css";

type ProxyExport = ReturnType<typeof exportProxyAddresses>;

export function OwnerProxies({ entries, accounts, onChange, active, importOpen, onImportClose, onImport }: {
  entries: OwnerProxy[]; accounts: OwnerConnection[]; onChange: ((entries: OwnerProxy[]) => void) | undefined;
  active: boolean; importOpen: boolean; onImportClose: () => void; onImport: () => void;
}) {
  const { t, locale } = useLocale();
  const searchRef = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<string[]>([]);
  const [exporting, setExporting] = useState<ProxyExport>();
  const [renaming, setRenaming] = useState<OwnerProxy | null>(null);
  const [managing, setManaging] = useState<OwnerProxy | null>(null);
  const [deleting, setDeleting] = useState<string[]>([]);
  const [label, setLabel] = useState("");
  useEffect(() => { if (!active) { setRenaming(null); setManaging(null); setDeleting([]); setSelected([]); setExporting(undefined); onImportClose(); } }, [active]);
  const search = query.trim().toLocaleLowerCase(locale);
  const matches = (value: string) => value.toLocaleLowerCase(locale).includes(search);
  const accountMatches = new Set(search ? accounts.filter(account => matches(account.name)).map(account => account.id) : []);
  const visible = search ? entries.filter(entry =>
    matches(entry.label ?? "") || matches(safeProxyEndpoint(entry.endpoint) ?? "") ||
    entry.assignedAccountIds.some(id => accountMatches.has(id)),
  ) : entries;
  const selectedIds = new Set(selected);
  const selectedEntries = entries.filter(entry => selectedIds.has(entry.id));
  const visibleSelected = visible.filter(entry => selectedIds.has(entry.id)).length;
  const allVisibleSelected = visible.length > 0 && visibleSelected === visible.length;
  const exportEntries = selectedEntries.length ? selectedEntries : entries;
  const exportLabel = t(selectedEntries.length ? "ownerProxies.exportSelected" : "ownerProxies.exportAll");
  const assigned = entries.filter(entry => entry.assignedAccountIds.length > 0).length;
  const stats = [
    ["ownerProxies.total", entries.length, Network],
    ["ownerProxies.free", entries.length - assigned, CircleCheck],
    ["ownerProxies.assigned", assigned, Users],
  ] as const;
  function reviewExport(scope: readonly OwnerProxy[]) {
    const result = exportProxyAddresses(scope);
    if (result.count) setExporting(result);
  }
  function toggleVisible() {
    const visibleIds = new Set(visible.map(entry => entry.id));
    setSelected(current => allVisibleSelected
      ? current.filter(id => !visibleIds.has(id))
      : [...new Set([...current, ...visibleIds])]);
  }
  function remove() {
    onChange?.(entries.filter(entry => !deleting.includes(entry.id)));
    setSelected(current => current.filter(id => !deleting.includes(id)));
    setDeleting([]);
  }

  return <section className="owner-proxies" aria-label={t("ownerProxies.title")}>
    {entries.length > 0 && <div className="owner-resource-controls">
      <dl className="owner-proxy-summary">
        {stats.map(([key, value, Icon]) => <div key={key}><dt>{t(key)}</dt><dd><Icon aria-hidden="true" />{value.toLocaleString(locale)}</dd></div>)}
      </dl>
      <div className="owner-proxy-toolbar">
        <ResourceSelection label={t("ownerProxies.selectAll")} checked={allVisibleSelected}
          mixed={visibleSelected > 0 && !allVisibleSelected} disabled={!visible.length} onChange={toggleVisible} />
        {selectedEntries.length > 0
          ? <span role="status">{t("ownerProxies.selectedCount", { count: selectedEntries.length.toLocaleString(locale) })}</span>
          : <input ref={searchRef} type="search" aria-label={t("ownerProxies.search")} placeholder={t("ownerProxies.searchPlaceholder")}
            value={query} onChange={event => setQuery(event.target.value)} />}
        <button type="button" className="relay-icon-button" aria-label={exportLabel} aria-haspopup="dialog"
          data-relay-tooltip={exportLabel} disabled={!exportEntries.some(entry => safeProxyEndpoint(entry.endpoint))}
          onClick={() => reviewExport(exportEntries)}><Download aria-hidden="true" /></button>
        {selectedEntries.length > 0 ? <>
          <button type="button" className="relay-icon-button danger-button" aria-label={t("ownerProxies.deleteSelected")}
            data-relay-tooltip={t("ownerProxies.deleteSelected")} disabled={!onChange}
            onClick={() => setDeleting(selectedEntries.map(entry => entry.id))}><Trash aria-hidden="true" /></button>
          <button type="button" className="relay-icon-button" aria-label={t("ownerProxies.clearSelection")}
            data-relay-tooltip={t("ownerProxies.clearSelection")} onClick={() => {
              setSelected([]);
              requestAnimationFrame(() => searchRef.current?.focus({ preventScroll: true }));
            }}><X aria-hidden="true" /></button>
        </> : <UnavailableProxyCheck label={t("connections.refreshConnections")}><RefreshCw aria-hidden="true" /></UnavailableProxyCheck>}
      </div>
    </div>}
    {!entries.length ? <div className="owner-proxy-empty"><Network aria-hidden="true" /><h2>{t("ownerProxies.empty")}</h2><button type="button" className="relay-button primary" disabled={!onChange} onClick={onImport}><Plus aria-hidden="true" />{t("ownerProxies.import")}</button></div>
      : !visible.length ? <p className="owner-resource-empty" role="status">{t("ownerProxies.noResults")}</p>
      : <div className="owner-resource-grid">
      {visible.map(entry => <ProxyCard key={entry.id} entry={entry} active={active} editable={Boolean(onChange)}
        selected={selectedIds.has(entry.id)}
        onSelect={() => setSelected(current => current.includes(entry.id) ? current.filter(id => id !== entry.id) : [...current, entry.id])}
        onRename={() => { setRenaming(entry); setLabel(entry.label ?? ""); }}
        onExport={() => reviewExport([entry])} onDelete={() => setDeleting([entry.id])} onManage={() => setManaging(entry)} />)}
    </div>}
    {exporting && active && <ProxyExportDialog result={exporting} onClose={() => setExporting(undefined)} />}
    {importOpen && active && <ProxyImport onClose={onImportClose} existing={entries} onImport={imported => { onChange?.([...entries, ...imported]); }} />}
    {renaming && <Dialog title={t("ownerProxies.rename")} className="owner-proxy-dialog" onClose={() => setRenaming(null)}><form className="owner-proxy-form" onSubmit={event => { event.preventDefault(); onChange?.(entries.map(entry => entry.id === renaming.id ? { ...entry, label: label.trim() } : entry)); setRenaming(null); }}><div className="owner-proxy-context"><Network aria-hidden="true" /><span>{safeProxyEndpoint(renaming.endpoint)}</span></div><label>{t("common.name")}<input data-initial-focus value={label} maxLength={80} autoComplete="off" onChange={event => setLabel(event.target.value)} /></label><div className="button-row"><button type="button" className="button" onClick={() => setRenaming(null)}>{t("common.cancel")}</button><button type="submit" className="button primary-button">{t("common.save")}</button></div></form></Dialog>}
    {managing && <ProxyAccounts proxy={managing} entries={entries} accounts={accounts} onChange={onChange} onClose={() => setManaging(null)} />}
    {deleting.length > 0 && <Dialog title={t("ownerProxies.deleteTitle")} className="owner-proxy-dialog" onClose={() => setDeleting([])}><div className="owner-proxy-form"><p>{t("ownerProxies.deleteConfirm", { count: deleting.length.toLocaleString(locale) })}</p>{entries.some(entry => deleting.includes(entry.id) && entry.assignedAccountIds.length > 0) && <p className="form-note">{t("ownerProxies.deleteAssigned")}</p>}<div className="button-row"><button type="button" className="button" data-initial-focus onClick={() => setDeleting([])}>{t("common.cancel")}</button><button type="button" className="button danger-button" onClick={remove}>{t("ownerProxies.delete")}</button></div></div></Dialog>}
  </section>;
}

function UnavailableProxyCheck({ label, children }: { label: string; children: ReactNode }) {
  const { t } = useLocale();
  return <span className="owner-disabled-action" tabIndex={0} data-relay-tooltip={t("ownerProxies.checkUnavailable")}>
    <button type="button" className="relay-icon-button" aria-label={label} disabled>{children}</button>
  </span>;
}

function ProxyCard({ entry, active, editable, selected, onSelect, onRename, onExport, onDelete, onManage }: {
  entry: OwnerProxy; active: boolean; editable: boolean; selected: boolean; onSelect: () => void;
  onRename: () => void; onExport: () => void; onDelete: () => void; onManage: () => void;
}) {
  const { t, locale } = useLocale();
  const endpoint = safeProxyEndpoint(entry.endpoint);
  const name = entry.label || endpoint || t("ownerProxies.invalidEndpoint");
  const check = entry.lastCheck;
  const success = Boolean(check?.ip && !check.errorCode);
  const state = success ? "ready" : check ? "error" : "unknown";
  const status = t(success ? "ownerProxies.available" : check ? "ownerProxies.failed" : "ownerProxies.notChecked");
  let country: string | undefined;
  if (success && check?.countryCode) {
    try { country = new Intl.DisplayNames([locale], { type: "region" }).of(check.countryCode); }
    catch { country = check.countryCode; }
  }
  const location = [...new Set([country, success ? check?.city || check?.region : null].filter(Boolean))].join(" · ");
  const latency = check && Number.isFinite(check.elapsedMs)
    ? t("ownerProxies.milliseconds", { value: check.elapsedMs.toLocaleString(locale) }) : "—";
  const count = entry.assignedAccountIds.length.toLocaleString(locale);
  const manageLabel = t("ownerProxies.manageAccounts");

  return <article className="owner-resource-card owner-proxy-card" aria-label={name}
    data-state={state} data-status={state === "unknown" ? "idle" : state} data-selected={selected || undefined}>
    <ResourceCardHeading name={name} icon={<Network aria-hidden="true" />} status={status}
      meta={endpoint && name !== endpoint ? <span className="owner-source-endpoint" data-relay-tooltip={endpoint} tabIndex={0}>{endpoint}</span> : null}
      actions={<>
        <ResourceMenu name={name} active={active} actions={[
          { label: t("ownerProxies.rename"), disabled: !editable, run: onRename },
          { label: t("ownerProxies.export"), disabled: !endpoint, run: onExport },
          { label: t("ownerProxies.delete"), danger: true, disabled: !editable, run: onDelete },
        ]} />
        <ResourceSelection label={t("ownerProxies.select", { name })} checked={selected} onChange={onSelect} />
      </>} />
    <dl className="owner-proxy-details">
      <div tabIndex={0} data-relay-tooltip={location ? `${location} · ${status}` : status}>
        <dt className="sr-only">{t("common.status")}</dt><dd>{location || status}</dd>
      </div>
      <div tabIndex={0} data-relay-tooltip={t("ownerProxies.latency")}>
        <dt className="sr-only">{t("ownerProxies.latency")}</dt><dd>{latency}</dd>
      </div>
      <div tabIndex={0} data-relay-tooltip={t("ownerProxies.speed")}>
        <dt className="sr-only">{t("ownerProxies.speed")}</dt><dd>—</dd>
      </div>
      <div tabIndex={0} data-relay-tooltip={t("ownerProxies.accounts")}>
        <dt className="sr-only">{t("ownerProxies.accounts")}</dt>
        <dd className="owner-proxy-account-count"><Users aria-hidden="true" />{count}</dd>
      </div>
    </dl>
    <footer className="owner-resource-footer">
      <UnavailableProxyCheck label={t("ownerProxies.check")}><Globe aria-hidden="true" /></UnavailableProxyCheck>
      <UnavailableProxyCheck label={t("ownerProxies.testSpeed")}><Gauge aria-hidden="true" /></UnavailableProxyCheck>
      <button type="button" className="relay-icon-button" aria-label={manageLabel} data-relay-tooltip={manageLabel}
        aria-haspopup="dialog" disabled={!editable} onClick={onManage}><Users aria-hidden="true" /></button>
    </footer>
  </article>;
}

function ProxyExportDialog({ result: { text, count }, onClose }: { result: ProxyExport; onClose: () => void }) {
  const { t, locale } = useLocale();
  function download() {
    const url = URL.createObjectURL(new Blob([text], { type: "text/plain;charset=utf-8" }));
    const link = document.createElement("a");
    link.href = url;
    link.download = "relay-proxies.txt";
    link.click();
    window.setTimeout(() => URL.revokeObjectURL(url), 1000);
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

function ProxyImport({ existing, onImport, onClose }: { existing: OwnerProxy[]; onImport: (entries: OwnerProxy[]) => void; onClose: () => void }) {
  const { t, locale } = useLocale();
  const [content, setContent] = useState("");
  const [revealed, setRevealed] = useState(false);
  const [result, setResult] = useState<{ added: number; duplicates: number } | null>(null);
  const id = useId();
  const parsed = parseProxyImport(content, existing);
  return <Dialog title={t("ownerProxies.import")} className="owner-proxy-dialog" onClose={onClose}><form className="owner-proxy-form" onSubmit={event => {
    event.preventDefault();
    if (parsed.tooMany || parsed.invalidLines.length || !parsed.entries.length) return;
    onImport(parsed.entries.map(entry => ({ ...entry, id: crypto.randomUUID(), assignedAccountIds: [], createdAtMs: Date.now() })));
    setResult({ added: parsed.entries.length, duplicates: parsed.duplicates }); setContent("");
  }}>
    {result ? <p role="status">{t("ownerProxies.importResult", { added: result.added.toLocaleString(locale), duplicates: result.duplicates.toLocaleString(locale) })}</p> : <>
      <label><span id={`${id}-label`}>{t("ownerProxies.proxyList")}</span><textarea data-initial-focus className={revealed ? "" : "owner-proxy-secret"} value={content} rows={7} maxLength={65536} autoComplete="off" spellCheck={false} autoCorrect="off" autoCapitalize="none" aria-labelledby={`${id}-label`} aria-invalid={parsed.tooMany || parsed.invalidLines.length > 0 || undefined} aria-describedby={`${id}-note${parsed.tooMany || parsed.invalidLines.length ? ` ${id}-error` : ""}`} onChange={event => setContent(event.target.value)} /></label>
      <label className="owner-proxy-reveal"><input type="checkbox" checked={revealed} onChange={event => setRevealed(event.target.checked)} />{t("ownerProxies.reveal")}</label>
      <div className="owner-proxy-formats"><code>host:port:user:pass</code><code>user:pass@host:port</code><code>http(s)://…</code><code>socks5(h)://…</code></div>
      {parsed.tooMany && <p id={`${id}-error`} className="source-form-error" role="alert">{t("ownerProxies.tooMany")}</p>}
      {parsed.invalidLines.length > 0 && <p id={`${id}-error`} className="source-form-error" role="alert">{t("ownerProxies.invalidLines", { lines: parsed.invalidLines.join(", ") })}</p>}
    </>}
    <p className="form-note" id={`${id}-note`}>{t("ownerProxies.previewOnly")}</p>
    <div className="button-row">{result ? <><button type="button" className="button" onClick={() => setResult(null)}>{t("ownerProxies.addMore")}</button><button type="button" className="button primary-button" onClick={onClose}>{t("common.close")}</button></> : <><button type="button" className="button" onClick={onClose}>{t("common.cancel")}</button><button type="submit" className="button primary-button" disabled={parsed.tooMany || Boolean(parsed.invalidLines.length) || !parsed.entries.length}>{t("ownerProxies.importCount", { count: parsed.entries.length.toLocaleString(locale) })}</button></>}</div>
  </form></Dialog>;
}

function ProxyAccounts({ proxy, entries, accounts, onChange, onClose }: { proxy: OwnerProxy; entries: OwnerProxy[]; accounts: OwnerConnection[]; onChange: ((entries: OwnerProxy[]) => void) | undefined; onClose: () => void }) {
  const { t, locale } = useLocale();
  const [selected, setSelected] = useState(proxy.assignedAccountIds.filter(id => accounts.some(account => account.id === id)));
  const [query, setQuery] = useState("");
  const visible = accounts.filter(account => account.name.toLocaleLowerCase(locale).includes(query.trim().toLocaleLowerCase(locale)));
  const allVisible = visible.length > 0 && visible.every(account => selected.includes(account.id));
  return <Dialog title={t("ownerProxies.manageAccounts")} className="owner-proxy-dialog owner-proxy-accounts-dialog" onClose={onClose}><form className="owner-proxy-form" onSubmit={event => { event.preventDefault(); onChange?.(assignProxyAccounts(entries, proxy.id, selected, accounts.map(account => account.id))); onClose(); }}>
    <div className="owner-proxy-context"><Network aria-hidden="true" /><strong>{proxy.label || safeProxyEndpoint(proxy.endpoint)}</strong></div>
    <div className="owner-proxy-account-toolbar"><label className="owner-proxy-reveal"><input type="checkbox" checked={allVisible} disabled={!visible.length} onChange={() => setSelected(current => allVisible ? current.filter(id => !visible.some(account => account.id === id)) : [...new Set([...current, ...visible.map(account => account.id)])])} />{t("ownerProxies.selectAll")}</label><input type="search" aria-label={t("ownerProxies.searchAccounts")} placeholder={t("ownerProxies.searchAccounts")} data-initial-focus value={query} onChange={event => setQuery(event.target.value)} /></div>
    <div className="owner-proxy-account-grid">{visible.map(account => <label key={account.id}><input type="checkbox" checked={selected.includes(account.id)} onChange={() => setSelected(current => current.includes(account.id) ? current.filter(id => id !== account.id) : [...current, account.id])} /><strong>{account.name}</strong></label>)}</div>
    {!visible.length && <p className="owner-resource-empty">{t("ownerProxies.noResults")}</p>}
    <p className="form-note">{t("ownerProxies.previewOnly")}</p>
    <div className="owner-proxy-assignment-footer"><span>{t("ownerProxies.selectedCount", { count: selected.length.toLocaleString(locale) })}</span><div className="button-row"><button type="button" className="button" onClick={onClose}>{t("common.cancel")}</button><button type="submit" className="button primary-button">{t("common.save")}</button></div></div>
  </form></Dialog>;
}
