import { Fragment, useEffect, useId, useRef, useState } from "react";
import type { ReactNode } from "react";
import { CircleAlert, CircleCheck, Cloud, Layers2, ListMinus, ListPlus, Pause, Play, Plus, RefreshCw, Search, SlidersHorizontal, Trash, UserRound, Users } from "../../components/Icons";
import { Dialog } from "../../components/Dialog";
import { OptionMenu } from "../../components/OptionMenu";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { ownerPoolTabs, type OwnerPoolTab } from "../app/routes";
import type { CustomerModel } from "../models/model";
import { AccountLoginNotes, emptyLoginNotes, type LoginNotes } from "./AccountLoginNotes";
import type { ConnectionAction, OwnerConnection } from "./model";
import { OwnerResourceCard } from "./OwnerResourceCard";
import { ConnectionCommandButton, ConnectionControls, type ConnectionFilter } from "./ConnectionControls";
import { OwnerConnectionsHeader, useOwnerConnectionsTab } from "./OwnerConnectionsHeader";
import { OwnerSectionHeader } from "./OwnerSectionHeader";
import { ResourceAddButton } from "./ResourceAddButton";
import { ResourceSelection } from "./ResourceSelection";
import { OwnerResourceSummary } from "./OwnerResourceSummary";
import { OwnerSourceDialog } from "./OwnerSourceDialog";
import { OwnerPoolAddDialog } from "./OwnerPoolAddDialog";
import { OwnerProxies } from "./OwnerProxies";
import { PreviewAutomations } from "./PreviewAutomations";
import { PreviewAccountImport } from "./PreviewAccountImport";
import { makePreviewAccount, previewMethodForRoute, type PreviewAccount, type PreviewSignInMethod } from "./previewAccounts";
import { PreviewConnectionSignIn, takePreviewSignInLink } from "./PreviewConnectionSignIn";
import { PreviewConnectionTrash } from "./PreviewConnectionTrash";
import { useResourceSelection } from "./useResourceSelection";
import { OwnerPoolRotation } from "./OwnerPoolRotation";
import { OwnerPoolMemberEditor } from "./OwnerPoolMemberEditor";
import { OwnerPoolRuntime } from "./OwnerPoolRuntime";
import { PreviewModelCatalog } from "./PreviewModelCatalog";
import type { OwnerCatalogSettings } from "./modelRules";
import { poolActivityKey, projectPoolActivity } from "./poolActivity";
import type { OwnerPoolActivity } from "./poolActivity";
import { movePoolRotationMember, reconcilePoolRotation, usesManualOrder } from "./poolRotation";
import type { PoolRoutingPolicy } from "./poolRotation";
import type { OwnerProxy } from "./proxyPresentation";
import type { ResourceStat } from "./OwnerResourceSummary";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import type { Locale } from "../../i18n/catalog";

type ResourceProps = {
  connections: OwnerConnection[];
  models: CustomerModel[];
  change: (action: ConnectionAction) => void;
  active?: boolean;
  asOf: string;
  proxies?: OwnerProxy[];
  onProxiesChange?: (proxies: OwnerProxy[]) => void;
  poolActivity?: OwnerPoolActivity | undefined;
};

function BulkAction({ label, icon, disabled = false, danger = false, onClick }: {
  label: MessageKey; icon: ReactNode; disabled?: boolean; danger?: boolean; onClick: () => void;
}) {
  const { t } = useLocale();
  return <button type="button" className={`relay-button${danger ? " danger-button" : ""}`} aria-label={t(label)} data-relay-tooltip={t(label)} disabled={disabled} onClick={onClick}>{icon}<span>{t(label)}</span></button>;
}

function PoolResourceControls({ stats, accounts, nowMs, valuesVisible, onToggleValues, query, onQuery, filter, onFilter, options, visible, selected, onSelectAll, children, pool }: {
  stats: ResourceStat[]; accounts: OwnerConnection[]; nowMs: number; valuesVisible: boolean; onToggleValues: () => void;
  query: string; onQuery: (value: string) => void;
  filter: string; onFilter: (value: string) => void;
  options: { value: string; label: MessageKey }[];
  visible: number; selected: number; onSelectAll: () => void; children?: ReactNode;
  pool: { context: ReactNode; onRotate: () => void; onAdd: () => void };
}) {
  const { t, locale } = useLocale();
  const controls = useRef<HTMLElement>(null);
  const previousSelected = useRef(selected);
  const filterId = useId();
  const [searchOpen, setSearchOpen] = useState(false);
  const searchRef = useRef<HTMLInputElement>(null);
  useEffect(() => { if (searchOpen) searchRef.current?.focus(); }, [searchOpen]);
  useEffect(() => {
    if (previousSelected.current > 0 && selected === 0 && document.activeElement === document.body && controls.current?.getClientRects().length) {
      controls.current.querySelector<HTMLInputElement>(searchOpen ? 'input[type="search"]' : 'input[type="checkbox"]')?.focus();
    }
    previousSelected.current = selected;
  }, [selected]);
  return <section ref={controls} className="owner-resource-controls" aria-label={t("connections.manageConnections")}>
    <OwnerResourceSummary stats={stats} accounts={accounts} nowMs={nowMs} valuesVisible={valuesVisible} />
    <div className="owner-resource-toolbar owner-pool-toolbar">
      <div className="owner-resource-selection">
        <ResourceSelection label={t("connections.selectAllVisibleConnections")} checked={visible > 0 && selected === visible} mixed={selected > 0 && selected < visible} disabled={!visible} onChange={onSelectAll} />
        {selected ? <span role="status">{t("connections.selectedCount", { count: selected.toLocaleString(locale) })}</span> : pool.context}
      </div>
      <div className="owner-resource-actions-slot" data-selecting={selected > 0 || undefined}>
        <div className="owner-pool-actions" inert={selected > 0} aria-hidden={selected > 0 || undefined}>
          <button className="relay-icon-button" type="button" aria-haspopup="dialog" aria-label={t("pool.routingSettings")} data-relay-tooltip={t("pool.routingSettings")} onClick={pool.onRotate}><SlidersHorizontal aria-hidden="true" /></button>
          <button className="relay-icon-button" type="button" aria-label={t("pool.searchMembers")} data-relay-tooltip={t("pool.searchMembers")} aria-expanded={searchOpen} aria-controls={filterId} onClick={() => { if (searchOpen) { onQuery(""); onFilter("all"); } setSearchOpen(value => !value); }}><Search aria-hidden="true" /></button>
          <button className="relay-icon-button owner-values-toggle" type="button" aria-label={t("connections.showAccountEstimates")} data-relay-tooltip={t(valuesVisible ? "connections.hideAccountEstimates" : "connections.showAccountEstimates")} aria-pressed={valuesVisible} onClick={onToggleValues}><span aria-hidden="true">$</span></button>
          <span className="owner-disabled-action" tabIndex={0} data-relay-tooltip={t("connections.refreshUnavailable")}><button className="relay-icon-button" type="button" aria-label={t("connections.refreshConnections")} disabled><RefreshCw aria-hidden="true" /></button></span>
          <ResourceAddButton label={t("pool.addMember")} onClick={pool.onAdd} />
        </div>
        {selected > 0 && <div className="owner-resource-bulk" role="group" aria-label={t("connections.actionsForSelectedConnections")}>{children}</div>}
      </div>
      <div className="owner-pool-filter-row" id={filterId} hidden={!searchOpen} inert={selected > 0}>
        <label className="owner-resource-search"><Search aria-hidden="true" /><input ref={searchRef} type="search" aria-label={t("connections.searchConnections")} placeholder={t("connections.findAConnection")} value={query} onChange={event => onQuery(event.target.value)} /></label>
        <OptionMenu label={t("connections.connectionState")} value={filter} onChange={onFilter} options={options.map(item => ({ ...item, label: t(item.label) }))} />
      </div>
    </div>
  </section>;
}

function matches(connection: OwnerConnection, query: string, models: CustomerModel[], locale: Locale, localize: (value: string) => string) {
  return [connection.name, connection.source?.baseUrl, connection.account?.plan, connection.account?.route,
    connection.family, localize(connection.family), ...connection.models.map(id => models.find(model => model.id === id)?.name ?? id)]
    .join(" ").toLocaleLowerCase(locale).includes(query.trim().toLocaleLowerCase(locale));
}

type AccountFacet = "plan" | "route";
type AccountDialog =
  | { kind: "add"; method?: PreviewSignInMethod }
  | { kind: "import" }
  | { kind: "notes" | "reauth"; id: string };
const accountFacetLabel = (item: OwnerConnection, field: AccountFacet) => item.account?.[field]?.trim() ?? "";
const facetValue = (label: string) => `value:${label}`;

function accountFacetOptions(items: OwnerConnection[], field: AccountFacet, all: string, unknown: string, locale: Locale) {
  const labels = [...new Set(items.map(item => accountFacetLabel(item, field)))];
  labels.sort((a, b) => a && b ? a.localeCompare(b, locale) : Number(!a) - Number(!b));
  return [{ value: "all", label: all }, ...labels.map(label => ({ value: facetValue(label), label: label || unknown }))];
}

export function ConnectionsPage({ connections, models, change, active = true, asOf, proxies = [], onProxiesChange }: ResourceProps) {
  const { t, locale, localize } = useLocale();
  const [tab, selectTab] = useOwnerConnectionsTab(active);
  const [valuesVisible, setValuesVisible] = useState(true);
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState("all");
  const [planFilter, setPlanFilter] = useState("all");
  const [authFilter, setAuthFilter] = useState("all");
  const [groupByPlan, setGroupByPlan] = useState(false);
  const [accountDialog, setAccountDialog] = useState<AccountDialog | null>(null);
  const [importedCount, setImportedCount] = useState<number>();
  const [accountNotes, setAccountNotes] = useState(() => new Map<string, LoginNotes>());
  const [automationOpen, setAutomationOpen] = useState(false);
  const [sourceEditor, setSourceEditor] = useState<{ id?: string } | null>(null);
  const [proxyImportOpen, setProxyImportOpen] = useState(false);
  const inventory = connections.filter(item => !item.trashed);
  const isAccount = tab === "accounts";
  const kind = isAccount ? "account" : "api";
  const items = inventory.filter(item => item.kind === kind);
  const dialogAccount = accountDialog && "id" in accountDialog ? items.find(item => item.id === accountDialog.id) : undefined;
  const reauthMethod = previewMethodForRoute(dialogAccount?.account?.route);
  const planOptions = accountFacetOptions(items, "plan", t("connections.filterAll"), t("common.unknown"), locale);
  const authOptions = accountFacetOptions(items, "route", t("connections.filterAll"), t("common.unknown"), locale);
  const plan = isAccount && planOptions.some(option => option.value === planFilter) ? planFilter : "all";
  const auth = isAccount && authOptions.some(option => option.value === authFilter) ? authFilter : "all";
  const hasError = (item: OwnerConnection) => item.account?.quotaStatus === "failed" || item.account?.quotaStatus === "requires_reauth";
  const inPoolCount = items.filter(item => item.inPool).length;
  const errorCount = items.filter(hasError).length;
  const visible = items.filter(item => matches(item, query, models, locale, localize)
    && (filter === "all" || filter === "pool" && item.inPool || filter === "outside" && !item.inPool
      || filter === "paused" && item.paused || filter === "errors" && hasError(item))
    && (plan === "all" || plan === facetValue(accountFacetLabel(item, "plan")))
    && (auth === "all" || auth === facetValue(accountFacetLabel(item, "route"))));
  const selection = useResourceSelection(visible);
  function resetFilters() {
    setQuery(""); setFilter("all"); setPlanFilter("all"); setAuthFilter("all"); selection.clear();
  }
  useEffect(() => {
    const method = active && tab === "accounts" ? takePreviewSignInLink() : undefined;
    setAccountDialog(method ? { kind: "add", method } : null);
    setImportedCount(undefined);
    setSourceEditor(null); setProxyImportOpen(false); setAutomationOpen(false);
    resetFilters();
  }, [active, tab]);
  useEffect(() => {
    setAccountNotes(current => {
      const remaining = new Map([...current].filter(([id]) => connections.some(item => item.id === id)));
      return remaining.size === current.size ? current : remaining;
    });
  }, [connections]);
  function closeAccountDialog() { setAccountDialog(null); }
  function openAccountImport() {
    setImportedCount(undefined);
    setAccountDialog({ kind: "import" });
  }
  function addPreviewAccount(account: PreviewAccount) {
    const connection = makePreviewAccount(account, models.map(model => model.id));
    change({ type: "add", connection });
    return connection.id;
  }
  function rememberNotes(id: string, notes: LoginNotes) {
    setAccountNotes(current => {
      const next = new Map(current);
      if (Object.values(notes).some(Boolean)) next.set(id, notes);
      else next.delete(id);
      return next;
    });
  }
  function changeFilter(setValue: (value: string) => void) {
    return (value: string) => { setValue(value); selection.clear(); };
  }
  const stateOptions = [
    { value: "all", label: t(isAccount ? "connections.filterAll" : "connections.allStates") },
    { value: "pool", label: t("connections.inPool") },
    { value: "outside", label: t("connections.outsidePool") },
    ...(isAccount ? [{ value: "errors", label: t("connections.withErrors") }] : []),
    { value: "paused", label: t("connections.disabled") },
  ];
  const filters: ConnectionFilter[] = [{
    label: isAccount ? "nav.pool" : "connections.connectionState", value: filter, prefix: isAccount,
    options: stateOptions, onChange: changeFilter(setFilter),
  }];
  if (isAccount) filters.push(
    { label: "connections.subscription", value: plan, prefix: true, options: planOptions, onChange: changeFilter(setPlanFilter) },
    { label: "connections.authFilter", value: auth, prefix: true, options: authOptions, onChange: changeFilter(setAuthFilter) },
  );
  const groups = isAccount && groupByPlan
    ? planOptions.slice(1).map(option => ({ ...option, items: visible.filter(item => facetValue(accountFacetLabel(item, "plan")) === option.value) }))
    : null;
  function bulk(type: "pool" | "trash", inPool?: boolean) {
    const atMs = Date.now();
    for (const { id, inPool: member } of selection.selected) {
      if (type === "trash") change({ type, id, atMs });
      else if (member !== inPool) change({ type, id });
    }
    selection.clear();
  }
  const renderCard = (connection: OwnerConnection) => <OwnerResourceCard key={connection.id} connection={connection}
    models={models} nowMs={Date.parse(asOf)} active={active} change={change} valuesVisible={valuesVisible}
    selected={selection.selected.some(item => item.id === connection.id)} onSelect={() => selection.toggle(connection.id)}
    onEditNotes={isAccount ? () => setAccountDialog({ kind: "notes", id: connection.id }) : undefined}
    onSignInAgain={isAccount && previewMethodForRoute(connection.account?.route)
      ? () => setAccountDialog({ kind: "reauth", id: connection.id }) : undefined}
    onEditSource={() => setSourceEditor({ id: connection.id })} />;
  return <>
    <OwnerConnectionsHeader tab={tab} select={selectTab}
      accountActions={{
        openImport: openAccountImport,
        openSignIn: () => setAccountDialog({ kind: "add" }),
      }}
      apiActions={<ResourceAddButton variant="primary" label={t("connections.addSource")} onClick={() => setSourceEditor({})} />}
      action={tab === "proxies" ? <button className="relay-button primary" type="button" aria-haspopup="dialog" disabled={!onProxiesChange} onClick={() => setProxyImportOpen(true)}><Plus aria-hidden="true" />{t("ownerProxies.import")}</button>
        : tab === "automations" ? <button className="relay-button primary" type="button" aria-haspopup="dialog" onClick={() => setAutomationOpen(true)}><Plus aria-hidden="true" />{t("automations.add")}</button> : null} />
    {tab === "proxies" && <OwnerProxies entries={proxies} accounts={inventory.filter(item => item.kind === "account")} onChange={onProxiesChange}
      active={active} importOpen={proxyImportOpen} onImportClose={() => setProxyImportOpen(false)} />}
    {tab === "trash" && <PreviewConnectionTrash connections={connections} change={change} active={active} />}
    <PreviewAutomations connections={connections} active={active && tab === "automations"}
      adding={automationOpen} onCloseAdd={() => setAutomationOpen(false)} />
    {(isAccount || tab === "api") && <>
      {isAccount && <p className="sr-only" role="status">{importedCount === undefined ? "" :
        t("connections.importDone", { count: importedCount.toLocaleString(locale) })}</p>}
      <ConnectionControls layout={isAccount ? "accounts" : undefined} stats={[
        { label: "connections.total", value: items.length, icon: isAccount ? <UserRound /> : <Cloud /> },
        { label: "connections.inPool", value: inPoolCount, icon: <CircleCheck data-tone={inPoolCount ? "ready" : undefined} /> },
        { label: "connections.withErrors", value: errorCount, icon: <CircleAlert data-tone={errorCount ? "error" : undefined} /> },
        { label: "connections.disabled", value: items.filter(item => item.paused).length, icon: <Pause /> },
      ]} query={query} onQuery={changeFilter(setQuery)} filters={filters}
        tools={<>
          {isAccount && <ConnectionCommandButton label="connections.groupBySubscription" icon={<Layers2 />}
            pressed={groupByPlan} onClick={() => setGroupByPlan(value => !value)} />}
          <ConnectionCommandButton label={isAccount ? "connections.showAccountEstimates" : "connections.showSourceEstimates"}
            hint={isAccount ? valuesVisible ? "connections.hideAccountEstimates" : "connections.showAccountEstimates"
              : valuesVisible ? "connections.hideSourceEstimates" : "connections.showSourceEstimates"}
            icon={<span aria-hidden="true">$</span>} pressed={valuesVisible} onClick={() => setValuesVisible(value => !value)} />
          <span className="owner-disabled-action" tabIndex={0}
            data-relay-tooltip={t(isAccount ? "connections.quotaRefreshUnavailable" : "connections.refreshUnavailable")}>
            <ConnectionCommandButton label="connections.refreshConnections" icon={<RefreshCw />} disabled />
          </span>
        </>}
        selection={{ visible: visible.length, count: selection.selected.length, toggleAll: selection.toggleAll, clear: selection.clear,
          actions: <>
            <ConnectionCommandButton label="connections.addToPool" icon={<ListPlus />}
              disabled={selection.selected.every(item => item.inPool)} onClick={() => bulk("pool", true)} />
            <ConnectionCommandButton label="connections.removeFromPool" icon={<ListMinus />}
              disabled={selection.selected.every(item => !item.inPool)} onClick={() => bulk("pool", false)} />
            <ConnectionCommandButton label="connections.moveToTrash" icon={<Trash />} danger onClick={() => bulk("trash")} />
          </>,
        }} />
      {visible.length ? <div className="owner-resource-grid">{groups ? groups.filter(group => group.items.length).map(group => <Fragment key={group.value}>
        <h2 className="owner-connection-plan-heading">{group.label} <span>{group.items.length.toLocaleString(locale)}</span></h2>
        {group.items.map(renderCard)}
      </Fragment>) : visible.map(renderCard)}</div>
      : <WorkspaceEmpty icon={items.length ? Search : isAccount ? UserRound : Cloud}
        title={t(items.length ? "connections.noConnectionsFound" : "connections.noSavedConnections")} />}
    </>}
    {active && isAccount && accountDialog?.kind === "add" &&
      <PreviewConnectionSignIn initialMethod={accountDialog.method} initialFormOpen={!!accountDialog.method} onClose={closeAccountDialog}
        onComplete={({ notes, ...account }) => {
          rememberNotes(addPreviewAccount(account), notes);
          resetFilters();
          closeAccountDialog();
        }} />}
    {active && isAccount &&
      <PreviewAccountImport existing={connections} open={accountDialog?.kind === "import"} onOpen={openAccountImport}
        onClose={closeAccountDialog} onImport={accounts => {
        for (const account of accounts) addPreviewAccount(account);
        setImportedCount(accounts.length);
        resetFilters();
        closeAccountDialog();
      }} />}
    {active && isAccount && accountDialog?.kind === "notes" && dialogAccount &&
      <Dialog className="owner-account-notes" title={t("connections.notes")} onClose={closeAccountDialog}>
        <AccountLoginNotes notes={accountNotes.get(dialogAccount.id) ?? emptyLoginNotes} initialFocus
          onChange={notes => rememberNotes(dialogAccount.id, notes)} />
      </Dialog>}
    {active && isAccount && accountDialog?.kind === "reauth" && dialogAccount && reauthMethod &&
      <PreviewConnectionSignIn key={dialogAccount.id} target={{ name: dialogAccount.name, method: reauthMethod,
        notes: accountNotes.get(dialogAccount.id) ?? emptyLoginNotes, onNotesChange: notes => rememberNotes(dialogAccount.id, notes) }}
        onClose={closeAccountDialog} onComplete={closeAccountDialog} />}
    {active && tab === "api" && sourceEditor && <OwnerSourceDialog connection={connections.find(item => item.id === sourceEditor.id)} catalogModels={models} change={action => { change(action); resetFilters(); }} onClose={() => setSourceEditor(null)} />}
  </>;
}

export function PoolPage({ connections, models, change, active = true, asOf, poolActivity, tab, onTabChange, catalogSettings, onCatalogSettingsChange }: ResourceProps & {
  tab: OwnerPoolTab; onTabChange: (tab: OwnerPoolTab) => void;
  catalogSettings: OwnerCatalogSettings; onCatalogSettingsChange: (settings: OwnerCatalogSettings) => void;
}) {
  const { t, locale, localize } = useLocale();
  const [rotationOpen, setRotationOpen] = useState(false);
  const [valuesVisible, setValuesVisible] = useState(true);
  const [add, setAdd] = useState(false);
  const [memberEditorId, setMemberEditorId] = useState<string | null>(null);
  const [sourceEditor, setSourceEditor] = useState<{ id: string } | null>(null);
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState("all");
  const [rotationPolicy, setRotationPolicy] = useState<PoolRoutingPolicy>(() => reconcilePoolRotation({ version: 3, mode: "automatic", members: [] }, connections));
  useEffect(() => { setRotationPolicy(current => reconcilePoolRotation(current, connections)); }, [connections]);
  const currentRotation = reconcilePoolRotation(rotationPolicy, connections);
  const members = currentRotation.members.flatMap(rule => {
    const member = connections.find(connection => connection.id === rule.id && (connection.kind === "api" ? "source" : "account") === rule.kind);
    return member ? [member] : [];
  });
  const candidates = connections.filter(connection => !connection.inPool && !connection.trashed);
  const activity = projectPoolActivity(members, poolActivity);
  const visible = members.filter(item => matches(item, query, models, locale, localize) && (filter === "all" || filter === "paused" && item.paused || filter === "enabled" && !item.paused));
  const selection = useResourceSelection(visible);
  const editedMember = members.find(member => member.id === memberEditorId && member.kind === "account");
  useEffect(() => { if (!active) { setAdd(false); setRotationOpen(false); setSourceEditor(null); setMemberEditorId(null); selection.clear(); } }, [active]);
  function bulk(type: "pool" | "pause", paused?: boolean) {
    for (const item of selection.selected) if (type !== "pause" || item.paused !== paused) change({ type, id: item.id });
    selection.clear();
  }
  function changePool(action: ConnectionAction) {
    if (action.type !== "move") { change(action); return; }
    setRotationPolicy(current => {
      const policy = reconcilePoolRotation(current, connections);
      const index = policy.members.findIndex(member => member.id === action.id);
      return movePoolRotationMember(policy, index, index + action.direction);
    });
  }
  return <>
    <OwnerSectionHeader title="nav.pool" group="pool.poolSection" tabs={ownerPoolTabs} tab={tab}
      select={next => { onTabChange(next); selection.clear(); }} />
    <div hidden={tab !== "members"}>
      <PoolResourceControls stats={[{ label: "pool.memberCount", value: members.length, icon: <Users aria-hidden="true" /> }, { label: "pool.enabled", value: members.filter(item => !item.paused).length, icon: <Play aria-hidden="true" /> }, { label: "connections.paused", value: members.filter(item => item.paused).length, icon: <Pause aria-hidden="true" /> }, { label: "connections.outsidePool", value: candidates.length, icon: <ListMinus aria-hidden="true" /> }]}
        pool={{
          context: <OwnerPoolRuntime activity={activity} mode={currentRotation.mode} />,
          onRotate: () => setRotationOpen(true),
          onAdd: () => setAdd(true),
        }}
        accounts={members} nowMs={Date.parse(asOf)} valuesVisible={valuesVisible} onToggleValues={() => setValuesVisible(value => !value)}
        query={query} onQuery={value => { setQuery(value); selection.clear(); }} filter={filter} onFilter={value => { setFilter(value); selection.clear(); }}
        options={[{ value: "all", label: "connections.allStates" }, { value: "enabled", label: "pool.enabled" }, { value: "paused", label: "connections.paused" }]}
        visible={visible.length} selected={selection.selected.length} onSelectAll={selection.toggleAll}>
        <BulkAction label="connections.pause" icon={<Pause aria-hidden="true" />} disabled={selection.selected.every(item => item.paused)} onClick={() => bulk("pause", true)} />
        <BulkAction label="connections.resume" icon={<Play aria-hidden="true" />} disabled={selection.selected.every(item => !item.paused)} onClick={() => bulk("pause", false)} />
        <BulkAction label="connections.removeFromPool" icon={<ListMinus aria-hidden="true" />} onClick={() => bulk("pool")} />
      </PoolResourceControls>
      {visible.length ? <div className="owner-resource-grid owner-pool-grid">{visible.map(member => {
        const index = members.findIndex(item => item.id === member.id);
        return <OwnerResourceCard key={member.id} connection={member} models={models} nowMs={Date.parse(asOf)} active={active} change={changePool} valuesVisible={valuesVisible} position={index} totalMembers={members.length} allowReorder={usesManualOrder(currentRotation.mode)} currentRequests={activity.memberRequests.get(poolActivityKey(member)) ?? 0} selected={selection.selected.some(item => item.id === member.id)} onSelect={() => selection.toggle(member.id)} onEditMember={() => setMemberEditorId(member.id)} onEditSource={() => setSourceEditor({ id: member.id })} />;
      })}</div>
      : <WorkspaceEmpty icon={query || filter !== "all" ? Search : Layers2}
        title={t(query || filter !== "all" ? "pool.noMembersFound" : "pool.empty")} />}
    </div>
    <div hidden={tab !== "models"}><PreviewModelCatalog models={models} connections={connections}
      settings={catalogSettings} update={onCatalogSettingsChange} active={active && tab === "models"} /></div>
    {rotationOpen && <Dialog title={t("pool.routingSettings")} className="owner-rotation-dialog" onClose={() => setRotationOpen(false)}><OwnerPoolRotation policy={currentRotation} connections={connections} onChange={setRotationPolicy} /></Dialog>}
    {editedMember && <OwnerPoolMemberEditor key={editedMember.id} member={editedMember} change={change} onClose={() => setMemberEditorId(null)} />}
    {sourceEditor && <OwnerSourceDialog connection={connections.find(item => item.id === sourceEditor.id)} catalogModels={models} change={change} onClose={() => setSourceEditor(null)} />}
    {add && <OwnerPoolAddDialog connections={connections} change={change} onClose={() => setAdd(false)} onAdded={() => { setQuery(""); setFilter("all"); selection.clear(); setAdd(false); }} />}
  </>;
}
