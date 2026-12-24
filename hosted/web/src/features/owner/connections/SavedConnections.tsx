import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { compareStableText } from "@shared/collections/collectionHelpers";
import { readConnections, type SavedSource, type ConnectionPage, type ConnectionView } from "@/api/connections/connections";
import { inventoryPollMs, observeControl, shouldDiscardReadSnapshot } from "@/api/control";
import { readFailure } from "@/features/changeFailure";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { useWorkspaceFeedback, WorkspaceReadFailure } from "@/features/app/WorkspaceFeedback";
import type { readOwnerOverview } from "@/api/owner/ownerSession";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { connectionActions } from "@shared/connections/connectionActions";
import { ArrowUpDown, ListMinus, Search } from "@/components/Icons";
import { OptionMenu } from "@/components/OptionMenu";
import { ResourceMenu } from "@/components/ResourceMenu";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { savedConnectionsTabs, type SavedConnectionsTab } from "@/features/app/routes";
import { rememberRead, useWorkspaceReads } from "@/features/app/WorkspaceReads";
import { ApiSourceIntake } from "../sources/ApiSourceIntake";
import { AutomationWorkspace } from "../automations/AutomationWorkspace";
import { ConnectionInventoryControls, ConnectionInventoryEmpty, ConnectionInventoryGrid, useConnectionInventory } from "./ConnectionInventoryControls";
import { ConnectionCommandButton } from "./ConnectionControls";
import { savedSourceHealth } from "./connectionHealth";
import { OwnerConnectionsHeader } from "./OwnerConnectionsHeader";
import { ConnectionModels } from "./ConnectionModels";
import { LocalAccountConnections, type LocalAccountDialog } from "../accounts/LocalAccountConnections";
import { SourcePoolAdmission } from "../pool/members/PoolModelPicker";
import { SavedConnectionCard } from "./SavedConnectionCard";
import { SavedConnectionTrash } from "./SavedConnectionTrash";
import { SavedProxies, savedProxiesCacheKey } from "../proxies/SavedProxies";
import { servingLabels, useSourceServing, useSourceServingSession, type ServingAction } from "../sources/SourceServing";
import type { LocalAccountIdentities } from "../accounts/useLocalAccountIdentities";
import type { useLocalAccountInventory } from "../accounts/useLocalAccountInventory";
import { useLocalAutomations } from "../automations/useLocalAutomations";
import { InventoryFailure } from "./InventoryFailure";
import type { OwnerValueVisibility } from "../components/useOwnerValueVisibility";
import "../owner-workspace.css";
import "./owner-resource-cards.css";
import "../sources/owner-source-editor.css";
import "./saved-connections.css";

import { canUseCredentials } from "@/api/desktopAuthorization";
import { TrustedDesktop } from "../desktop/TrustedDesktop";
const OwnerDesktopAccess = lazy(() => import("../desktop/OwnerDesktopAccess").then(module => ({ default: module.OwnerDesktopAccess })));

type Session = Awaited<ReturnType<typeof readOwnerOverview>>;
type Overlay = { section: "models" | "admit"; id: string };

const sourceOrder = {
  default: "source.orderDefault", name: "common.name", endpoint: "source.endpoint", models: "source.section.models", status: "common.status",
} as const;
type SourceOrder = keyof typeof sourceOrder;
const toneOrder = { ready: 0, saved: 1, info: 2, warning: 3, error: 4, disabled: 5 };
const modelCount = (source: SavedSource) => source.observed_catalog?.models.length ?? (source.verified_models.length || undefined);

function orderSources(sources: readonly SavedSource[], field: SourceOrder, descending: boolean) {
  if (field === "default") return sources;
  return [...sources].sort((a, b) => {
    const nameOrder = compareStableText(a.label ?? "", b.label ?? "") || compareStableText(a.id, b.id);
    const countA = modelCount(a), countB = modelCount(b);
    if (field === "models" && (countA === undefined || countB === undefined))
      return Number(countA === undefined) - Number(countB === undefined) || nameOrder;
    const cmp = field === "name" ? compareStableText(a.label ?? "", b.label ?? "")
      : field === "endpoint" ? compareStableText(a.endpoint ?? "", b.endpoint ?? "")
      : field === "status" ? toneOrder[savedSourceHealth(a).tone] - toneOrder[savedSourceHealth(b).tone]
      : (countA ?? 0) - (countB ?? 0);
    return (descending ? -cmp : cmp) || nameOrder;
  });
}

export function useSourceSort() {
  return useState<{ field: SourceOrder; descending: boolean }>({ field: "default", descending: false });
}

export function SavedConnections({ session, tab, onTabChange, local, identities, valueVisibility, desktopAccess, sourceSort: [sort, setSort] }: {
  session: Session; tab: SavedConnectionsTab; onTabChange: (tab: SavedConnectionsTab) => void;
  local: ReturnType<typeof useLocalAccountInventory>; identities: LocalAccountIdentities; valueVisibility: OwnerValueVisibility;
  desktopAccess: boolean;
  sourceSort: ReturnType<typeof useSourceSort>;
}) {
  const { t } = useLocale();
  const root = useRef<HTMLDivElement>(null);
  const automationAdd = useRef<HTMLButtonElement>(null);
  const automationsActive = tab === "automations" && session.localAccountWorkspace;
  const { refresh: refreshAutomations, readState, ...automation } = useLocalAutomations(session.csrf, automationsActive);
  const proxies = tab === "proxies";
  const view: ConnectionView | undefined = tab === "api" || tab === "trash" ? tab : undefined;
  const { visible: valuesVisible, toggle: toggleValues } = valueVisibility.source;
  const [overlay, setOverlay] = useState<Overlay>();
  const [accountDialog, setAccountDialog] = useState<LocalAccountDialog>();
  const [proxyImportOpen, setProxyImportOpen] = useState(false);
  const [automationOpen, setAutomationOpen] = useState(false);
  const [cursors, setCursors] = useState<string[]>([]);
  const after = cursors.at(-1);
  const { inventoryVersion } = useSourceServingSession();
  const [loaded, setLoaded] = useState<{ after: string | undefined; page: ConnectionPage; inventoryVersion: number }>();
  const reads = useWorkspaceReads();
  const cacheKey = `connections:${tab}:${after ?? ""}`;
  const live = loaded !== undefined && loaded.after === after;
  const page = live ? loaded.page : reads?.get(cacheKey) as ConnectionPage | undefined;
  const fresh = live && loaded.inventoryVersion === inventoryVersion;
  const [readError, setReadError] = useState<{ cause: unknown }>();
  const failed = !!readError;
  const [refreshing, setRefreshing] = useState(false);
  const [retry, setRetry] = useState(0);
  const { success } = useWorkspaceFeedback();
  const catalogRefresh = session.mode === "qualification" && session.sourceCatalogRefresh;
  const pollMs = view === "api" ? catalogRefresh && overlay?.section === "models" ? 5000 : 2 * inventoryPollMs : undefined;
  const { controls, visible, selectable, selection, filtered: apiFiltered, reset: resetFilters } = useConnectionInventory(
    "api", view === "api" ? page?.items : undefined, item => ({
        search: [item.label ?? t("connections.apiProvider"), item.id, item.endpoint, item.verified_models,
          item.observed_catalog?.models, item.declared_models],
        inPool: item.serving?.in_pool, paused: item.serving?.state === "paused",
        error: item.credential_state === "revoked" || item.catalog_refresh_failed === true,
        revoked: item.credential_state === "revoked",
      }),
  );
  const focusTab = useCallback(() => {
    root.current?.querySelector<HTMLButtonElement>(".relay-tabs button[aria-pressed=true]")?.focus({ preventScroll: true });
  }, []);
  useEffect(() => view && observeControl(signal => readConnections(view, after, signal), v => {
    rememberRead(reads, cacheKey, v);
    const focus = document.activeElement;
    setLoaded({ after, page: v, inventoryVersion }); setReadError(undefined); setRefreshing(false);
    if (focus?.closest("[data-source-id]")) requestAnimationFrame(() => {
      if (!focus.isConnected && document.activeElement === document.body) focusTab();
    });
  }, err => {
    if (shouldDiscardReadSnapshot(err)) {
      reads?.delete(cacheKey);
      setLoaded(undefined);
    }
    if (!redirectOnOwnerUnauthorized(err)) { setReadError({ cause: err }); setRefreshing(false); }
  }, { pollMs }), [view, after, retry, pollMs, reads, cacheKey, focusTab, inventoryVersion]);
  const refresh = useCallback(() => { setRefreshing(true); setRetry(n => n + 1); }, []);
  const items = page?.items ?? [];
  const lifecycle = useSourceServing({ sources: items, stale: failed || refreshing || !fresh, refresh, focusTab });
  function go(next: string[]) {
    setLoaded(undefined); setReadError(undefined); setRefreshing(false); setCursors(next);
  }
  function paginate(next: string[]) {
    focusTab();
    selection.clear();
    go(next);
  }
  const close = () => setOverlay(undefined);
  const source = overlay ? items.find(row => row.id === overlay.id && row.credential_state === "stored") : undefined;
  const paged = !!(after || page?.next_after);
  const canAddApiSource = session.connectionMethods.includes("api_key");
  const accountActions = session.localAccountWorkspace && (local.allowTransfer || local.signInMethods?.length) ? {
    ...(local.allowTransfer && { importAccounts: () => setAccountDialog({ kind: "import" }) }),
    ...(!!local.signInMethods?.length && { signIn: () => setAccountDialog({ kind: "signIn" }) }),
  } : undefined;
  function onSourceSaved() {
    if (after) go([]);
    reads?.delete(savedProxiesCacheKey);
    resetFilters(); success(t("connections.sourceSaved")); refresh();
  }
  const listRefresh = { run: refresh, disabled: refreshing };
  const apiSources = orderSources(visible, sort.field, sort.descending);
  const selected = selection.selected;
  const eligible = (action: ServingAction) => selected.filter(item => {
    const view = item.serving;
    if (!view || lifecycle.waiting(item)) return false;
    if (action === "trash") return true;
    if (action === "park") return view.in_pool;
    return !view.draining && (action === "pause" ? view.state === "enabled" : view.state === "paused");
  });
  const changeSelected = (action: ServingAction) => lifecycle.selectMany(eligible(action), action, id => selection.deselect([id]));
  const sortLabel = t("source.order");
  const sortOptions = Object.entries(sourceOrder).map(([value, label]) => ({ value, label: t(label) }));
  if (sort.field !== "default") sortOptions.push({ value: "reverse", label: t(sort.descending ? "source.orderAscending" : "source.orderDescending") });
  return <div ref={root} className="saved-connections">
    <OwnerConnectionsHeader tabs={savedConnectionsTabs(session.localAccountWorkspace)} tab={tab} select={onTabChange}
      {...(accountActions && { accountActions })}
      apiActions={canAddApiSource ? <ApiSourceIntake csrf={session.csrf} onSaved={onSourceSaved} /> : undefined}
      openProxyImport={canUseCredentials() ? () => setProxyImportOpen(true) : undefined}
      automationActions={{ add: () => setAutomationOpen(true), addButton: automationAdd, refresh: refreshAutomations }} />
    {(view === "api" || tab === "accounts") && <TrustedDesktop csrf={session.csrf} />}
    {view === "api" && desktopAccess && <Suspense fallback={<WorkspacePending />}>
      <OwnerDesktopAccess csrf={session.csrf} onChanged={onSourceSaved} />
    </Suspense>}
    {tab === "accounts" && session.localAccountWorkspace && <LocalAccountConnections csrf={session.csrf}
      dialog={accountDialog} setDialog={setAccountDialog} local={local} focusTab={focusTab}
      identities={identities} values={valueVisibility.account} />}
    {view === "api" && <ConnectionInventoryControls {...controls} paged={paged}
      revokedFilter refresh={listRefresh}
      order={<OptionMenu label={sortLabel} value={sort.field} options={sortOptions} compact tooltip={sortLabel}
        triggerClassName="relay-icon-button" triggerIcon={<ArrowUpDown aria-hidden />}
        disabled={!items.length} onChange={value => setSort(value === "reverse"
          ? { ...sort, descending: !sort.descending } : { field: value as SourceOrder, descending: false })} />}
      selection={{ visible: selectable.length, count: selected.length,
        ...(!lifecycle.blocked && { toggleAll: selection.toggleAll }), clear: selection.clear,
        actions: selected.length ? <>
          <ConnectionCommandButton label="connections.removeFromPool" icon={<ListMinus aria-hidden />} dialog
            disabled={lifecycle.blocked || !eligible("park").length} onClick={() => changeSelected("park")} />
          <ResourceMenu label={t("connections.actionsForSelectedConnections")} actions={[
            { label: t("connections.refreshConnections"), icon: connectionActions.refresh, run: refresh, disabled: refreshing },
            ...(["resume", "pause", "trash"] as const).map(action => ({
              label: t(servingLabels[action]), icon: connectionActions[action],
              danger: action === "trash", dialog: action === "trash",
              disabled: lifecycle.blocked || !eligible(action).length, run: () => changeSelected(action),
            })),
          ]} />
        </> : undefined,
      }}
      values={{ label: "pool.sourceSpend", pressed: valuesVisible, disabled: !valuesVisible && !items.length,
        toggle: toggleValues }}
      counts={paged ? undefined : controls.counts} />}
    {proxies && session.localAccountWorkspace && !session.serverAccountSupply && <InventoryFailure state={local} />}
    {proxies && <SavedProxies csrf={session.csrf} local={session.localAccountWorkspace && !session.serverAccountSupply ? local : undefined}
      importOpen={proxyImportOpen} onCloseImport={() => setProxyImportOpen(false)} />}
    {automationsActive && <InventoryFailure state={readState} />}
    {automationsActive && <AutomationWorkspace {...automation} active addButton={automationAdd}
      adding={automationOpen} onCloseAdd={() => setAutomationOpen(false)} />}
    {view && readError && page && <WorkspaceReadFailure message={t(readFailure(readError.cause))}
      cause={readError.cause} retry={refresh} busy={refreshing} />}
    {view && readError && !page && <FailureNotice message={t(readFailure(readError.cause))}>
      <button className="key-button key-secondary" type="button" aria-disabled={refreshing}
        onClick={() => { if (!refreshing) refresh(); }}>{t("common.retry")}</button></FailureNotice>}
    {view === "trash" && <SavedConnectionTrash key={after ?? ""} sources={items}
      local={session.localAccountWorkspace && !after ? local : undefined} lifecycle={lifecycle}
      failed={failed} loaded={!!page} paged={paged} refreshing={refreshing} refresh={refresh} focusTab={focusTab} />}
    {view === "api" && (page && apiSources.length > 0 ? <ConnectionInventoryGrid items={apiSources} renderCard={item =>
      <SavedConnectionCard key={item.id} source={item} blocked={lifecycle.blocked || lifecycle.waiting(item)}
        catalogRefresh={catalogRefresh} csrf={session.csrf}
        costsRevision={valuesVisible ? retry + inventoryVersion : undefined}
        selected={selection.selectedIds.has(item.id)} toggleSelection={() => selection.toggle(item.id)}
        refresh={refresh} change={action => lifecycle.select(item, action)}
        admit={session.mode === "qualification" ? () => setOverlay({ section: "admit", id: item.id }) : undefined}
        edit={() => setOverlay({ section: "models", id: item.id })} />
    } /> : !failed && (!page ? <WorkspacePending className="form-note" />
      : !paged ? <ConnectionInventoryEmpty kind="api" filtered={apiFiltered} />
        : <WorkspaceEmpty icon={Search} title={t("connections.noResultsOnPage")} />))}
    {paged && <div className="catalog-actions saved-connections-pager">
      {after && <button className="key-button key-secondary" type="button" onClick={() => paginate(cursors.slice(0, -1))}>{t("pagination.previousPage")}</button>}
      {page?.next_after && <button className="key-button key-secondary" type="button" onClick={() => paginate([...cursors, page.next_after!])}>{t("pagination.nextPage")}</button>}
    </div>}
    {source && overlay?.section === "admit" && <SourcePoolAdmission source={source} csrf={session.csrf}
      stale={lifecycle.blocked || lifecycle.waiting(source) || session.mode !== "qualification"}
      close={close} admitted={() => {
        close();
        refresh();
        requestAnimationFrame(() => { if (document.activeElement === document.body) focusTab(); });
      }} />}
    {source && overlay?.section === "models" && <ConnectionModels key={source.id} source={source} session={session} onClose={close}
      blocked={lifecycle.blocked || lifecycle.waiting(source)} refresh={refresh}
      change={action => { close(); lifecycle.select(source, action); }} />}
    {lifecycle.dialog}
  </div>;
}
