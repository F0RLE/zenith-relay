import { Suspense, lazy, useCallback, useEffect, useRef, useState } from "react";
import { readConnections, type ConnectionPage, type ConnectionView } from "../../api/connections";
import { ControlError, observeControl } from "../../api/control";
import type { readOwnerOverview } from "../../api/ownerSession";
import { ownerLoginHref } from "../../api/ownerUsage";
import { Dialog } from "../../components/Dialog";
import { Cable, CircleAlert, CircleCheck, Cloud, Network, Pause, Pencil, RefreshCw, Search, Trash } from "../../components/Icons";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { useLocale } from "../../i18n/LocaleProvider";
import type { OwnerConnectionsTab } from "../app/routes";
import { ApiSourceIntake } from "./ApiSourceIntake";
import { ConnectionControls } from "./ConnectionControls";
import { OwnerConnectionsHeader } from "./OwnerConnectionsHeader";
import { ConnectionModels } from "./ConnectionModels";
import { ConnectionTrashCard, ConnectionTrashToolbar } from "./ConnectionTrash";
import { DesktopSourceCopy } from "./DesktopSourceCopy";
import { PairedDevices } from "./PairedDevices";
import { SavedConnectionCard } from "./SavedConnectionCard";
import { PreviewAccountImport } from "./PreviewAccountImport";
import { SourcePurchaseLimit } from "./SourcePurchaseLimit";
import { useSourceServing } from "./SourceServing";
import "./owner-workspace.css";
import "./owner-resource-cards.css";
import "./owner-source-editor.css";
import "./saved-connections.css";

type Session = Awaited<ReturnType<typeof readOwnerOverview>>;
const DesktopPoolReview = lazy(() => import("./DesktopPoolReview").then(module => ({ default: module.DesktopPoolReview })));
const filters = [["all", "connections.allStates"], ["pool", "connections.inPool"], ["outside", "connections.outsidePool"],
  ["paused", "connections.paused"], ["revoked", "connections.credentialRevoked"]] as const;
type Overlay = { section: "desktop" | "account-file" } | { section: "models" | "purchase"; id: string };

export function SavedConnections({ session, tab, onTabChange }: {
  session: Session; tab: OwnerConnectionsTab; onTabChange: (tab: OwnerConnectionsTab) => void;
}) {
  const { t, locale } = useLocale();
  const root = useRef<HTMLDivElement>(null);
  const proxies = tab === "proxies";
  const view: ConnectionView | undefined = tab === "accounts" || tab === "automations" ? undefined : tab;
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState("all");
  const [overlay, setOverlay] = useState<Overlay>();
  const [navigation, setNavigation] = useState<{ tab: OwnerConnectionsTab; cursors: string[] }>();
  const cursors = navigation?.tab === tab ? navigation.cursors : [];
  const after = cursors.at(-1);
  const [loaded, setLoaded] = useState<{ tab: OwnerConnectionsTab; after: string | undefined; page: ConnectionPage }>();
  const page = loaded?.tab === tab && loaded.after === after ? loaded.page : undefined;
  const [failed, setFailed] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [retry, setRetry] = useState(0);
  const [added, setAdded] = useState(false);
  const pollMs = view === "api" && session.mode === "qualification" && session.webModelChecks
    ? overlay?.section === "models" ? 5000 : 20000 : undefined;
  function focusTab() {
    root.current?.querySelector<HTMLButtonElement>(".relay-tabs button[aria-pressed=true]")?.focus();
  }
  useEffect(() => {
    setNavigation(undefined); setOverlay(undefined); setLoaded(undefined);
    setFailed(false); setRefreshing(false); setFilter("all"); setQuery(""); setAdded(false);
  }, [tab]);
  useEffect(() => view && observeControl(() => readConnections(view, after), v => {
    const focus = document.activeElement;
    setLoaded({ tab, after, page: v }); setFailed(false); setRefreshing(false);
    if (focus?.closest("[data-source-id]")) requestAnimationFrame(() => {
      if (!focus.isConnected && document.activeElement === document.body) focusTab();
    });
  }, err => {
    if (err instanceof ControlError && err.status === 401) location.replace(ownerLoginHref(location));
    else { setFailed(true); setRefreshing(false); }
  }, { pollMs }), [tab, view, after, retry, pollMs]);
  const refresh = useCallback(() => { setRefreshing(true); setRetry(n => n + 1); }, []);
  const items = page?.items ?? [];
  const lifecycle = useSourceServing({ sources: items, csrf: session.csrf, stale: failed || refreshing || !page, refresh, focusTab });
  function go(next: string[]) {
    setLoaded(undefined); setFailed(false); setRefreshing(false); setNavigation({ tab, cursors: next });
  }
  function paginate(next: string[]) {
    focusTab();
    go(next);
  }
  const close = () => setOverlay(undefined);
  const source = overlay && "id" in overlay ? items.find(row => row.id === overlay.id) : undefined;
  const search = query.trim().toLocaleLowerCase(locale);
  const paged = !!(after || page?.next_after);
  const filtered = Boolean(search) || filter !== "all";
  const canAddApiSource = session.connectionMethods.includes("api_key");
  function onSourceSaved() {
    if (after) go([]);
    setFilter("all"); setQuery(""); setAdded(true); refresh();
  }
  const inPoolCount = items.filter(item => item.serving?.in_pool).length;
  const errorCount = items.filter(item => item.credential_state === "revoked" || item.catalog_refresh_failed).length;
  const visible = items.filter(item => {
    if (tab === "trash") return (item.label ?? item.id).toLocaleLowerCase(locale).includes(search);
    const values = [item.label ?? t("connections.apiProvider"), item.id, item.endpoint ?? "",
      ...(proxies ? [] : [...item.verified_models, ...(item.observed_catalog?.models ?? []), ...(item.declared_models ?? [])])];
    return values.some(value => value.toLocaleLowerCase(locale).includes(search)) &&
      (filter === "all" || filter === "pool" && item.serving?.in_pool ||
        filter === "outside" && item.serving && !item.serving.in_pool ||
        filter === "paused" && item.serving?.state === "paused" || filter === "revoked" && item.credential_state === "revoked");
  });
  const desktopAction = <button className={`relay-button${canAddApiSource ? "" : " primary"}`} type="button"
    aria-haspopup="dialog" onClick={() => setOverlay({ section: "desktop" })}>
    <Cable aria-hidden="true" />{t("connections.desktop")}
  </button>;
  return <div ref={root} className="saved-connections">
    <OwnerConnectionsHeader tab={tab} select={onTabChange}
      accountActions={{ unavailable: "provider-accounts-unavailable", inspect: () => setOverlay({ section: "account-file" }) }}
      apiActions={<>{desktopAction}{canAddApiSource && <ApiSourceIntake csrf={session.csrf} onSaved={onSourceSaved} />}</>}
      action={proxies && desktopAction} />
    {tab === "accounts" && <section className="owner-connection-state" aria-labelledby="provider-accounts-unavailable">
      <h2 id="provider-accounts-unavailable">{t("connections.accountOnboardingUnavailable")}</h2>
    </section>}
    {tab === "accounts" && <PreviewAccountImport inspect open={overlay?.section === "account-file"} onOpen={() => setOverlay({ section: "account-file" })} onClose={close} />}
    {tab === "automations" && <section className="owner-connection-state">
      <h2>{t("automations.unavailable")}</h2>
    </section>}
    {view === "trash" && <ConnectionTrashToolbar query={query} onQuery={setQuery} paged={paged}
      refresh={{ run: refresh, disabled: refreshing }} />}
    {(view === "api" || proxies) && <ConnectionControls query={query} onQuery={setQuery} paged={paged}
      label={proxies ? "connections.proxyBindings" : "connections.manageConnections"}
      stats={!proxies && page && !paged ? [
        { label: "connections.total", value: items.length, icon: <Cloud /> },
        { label: "connections.inPool", value: inPoolCount, icon: <CircleCheck data-tone={inPoolCount ? "ready" : undefined} /> },
        { label: "connections.withErrors", value: errorCount, icon: <CircleAlert data-tone={errorCount ? "error" : undefined} /> },
        { label: "connections.disabled", value: items.filter(item => item.serving?.state === "paused").length, icon: <Pause /> },
      ] : undefined}
      filters={proxies ? [] : [{ label: "connections.connectionState", value: filter, onChange: setFilter,
        options: filters.map(([value, label]) => ({ value, label: t(label) })) }]}
      tools={<>
        <button className="relay-icon-button" type="button" aria-label={t("connections.refreshConnections")}
          data-relay-tooltip={t("connections.refreshConnections")} aria-disabled={refreshing}
          onClick={() => { if (!refreshing) refresh(); }}><RefreshCw aria-hidden="true" /></button>
        {proxies && canAddApiSource && <ApiSourceIntake requireProxy csrf={session.csrf} onSaved={onSourceSaved} />}
      </>} />}
    {added && <p className="form-note" role="status">{t("copy.committed")}</p>}
    {lifecycle.result}
    {view && failed && <div className="source-serving"><small role="alert">{t("unavailable.server")}</small>
      <button className="key-button key-secondary" type="button" aria-disabled={refreshing}
        onClick={() => { if (!refreshing) refresh(); }}>{t("common.retry")}</button></div>}
    {view && (page && visible.length > 0 ? <div className="owner-resource-grid" aria-label={proxies ? t("connections.proxyBindings") : undefined}>
      {visible.map(item => proxies ?
      <article key={item.id} data-source-id={item.id} className="owner-proxy-binding" aria-label={item.label ?? item.id}>
        <Network aria-hidden="true" />
        <div><h2>{item.label ?? item.id}</h2><small>{t("connections.proxyAssigned")}</small></div>
        <button type="button" className="relay-icon-button" aria-haspopup="dialog"
          aria-label={t("source.edit", { name: item.label ?? item.id })} data-relay-tooltip={t("source.editTitle")}
          disabled={lifecycle.blocked || lifecycle.waiting(item) || !!item.serving?.draining}
          onClick={() => setOverlay({ section: "models", id: item.id })}><Pencil aria-hidden="true" /></button>
      </article> : tab === "trash" ?
      <ConnectionTrashCard key={item.id} id={item.id} name={item.label ?? item.id} api reviewRestore
        trashedAtMs={item.trashed_at_ms} draining={item.serving?.draining}
        blocked={lifecycle.blocked || lifecycle.waiting(item) || !!item.serving?.draining}
        restore={() => lifecycle.select(item, "restore")} remove={() => lifecycle.select(item, "remove")} /> :
      <SavedConnectionCard key={item.id} source={item} blocked={lifecycle.blocked || lifecycle.waiting(item)}
        webChecks={session.webModelChecks}
        refreshOnly={lifecycle.waiting(item) || !!item.serving?.draining}
        refresh={refresh} change={action => lifecycle.select(item, action)}
        edit={() => setOverlay({ section: "models", id: item.id })} purchase={() => setOverlay({ section: "purchase", id: item.id })} />
    )}</div> : !failed && (!page ? <p className="form-note" role="status">{t("unavailable.connecting")}</p>
      : <WorkspaceEmpty icon={paged || filtered ? Search : tab === "trash" ? Trash : proxies ? Network : Cloud}
        title={t(paged ? "connections.noResultsOnPage" : filtered ? "connections.noConnectionsFound"
          : tab === "trash" ? "connections.trashIsEmpty" : proxies ? "connections.noProxyBindings" : "connections.noSavedConnections")}
        description={proxies && !items.length && !search ? t("connections.proxyIntakeRequired") : undefined} />))}
    {paged && <div className="catalog-actions saved-connections-pager">
      {after && <button className="key-button key-secondary" type="button" onClick={() => paginate(cursors.slice(0, -1))}>{t("pagination.previousPage")}</button>}
      {page?.next_after && <button className="key-button key-secondary" type="button" onClick={() => paginate([...cursors, page.next_after!])}>{t("pagination.nextPage")}</button>}
    </div>}
    {overlay?.section === "desktop" && <Dialog className="owner-source-dialog" title={t("connections.desktop")} onClose={close}>
      <Suspense fallback={<small role="status">{t("unavailable.connecting")}</small>}>
        <DesktopPoolReview csrf={session.csrf} onApplied={refresh} />
      </Suspense>
      {location.protocol === "https:" && <DesktopSourceCopy csrf={session.csrf} onCommitted={refresh} />}
      <PairedDevices csrf={session.csrf} />
    </Dialog>}
    {source && overlay?.section === "models" && <ConnectionModels key={source.id} source={source} session={session} onClose={close}
      blocked={lifecycle.blocked || lifecycle.waiting(source)} refresh={refresh} />}
    {source && overlay?.section === "purchase" && <Dialog className="owner-source-dialog" title={t("purchaseLimit.title")} onClose={close}>
      <div className="catalog-identity">{source.label && <strong>{source.label}</strong>}<small><code>{source.id}</code></small></div>
      <SourcePurchaseLimit source={source} session={session} />
    </Dialog>}
    {lifecycle.dialog}
  </div>;
}
