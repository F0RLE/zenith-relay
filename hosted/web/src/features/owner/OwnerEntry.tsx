import { lazy, Suspense, useCallback, useEffect, useEffectEvent, useLayoutEffect, useRef, useState } from "react";
import type { ComponentProps, ReactNode, RefObject } from "react";
import { hostedDesktopAccessPath, isHostedOwnerSection, ownerSectionPath } from "@shared/hosted/hostedOwnerWorkspace";
import { readControlOnce } from "@/api/control";
import { readFailure } from "@/features/changeFailure";
import { OwnerApiError, readOwnerOverview, signOutOwner } from "@/api/owner/ownerSession";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { useSiteTitle } from "@/components/SiteBrand";
import { desktopAppearance } from "@/components/desktopAppearance";
import { useTheme } from "@/components/useTheme";
import { HostedShell } from "../app/HostedShell";
import { WorkspacePending } from "@/components/WorkspacePending";
import type { HostedNavItem } from "../app/HostedShell";
import { observeLocationTraversal } from "../app/browserNavigation";
import { isWorkersView, legacyOwnerEconomicsPath, legacyOwnerModelsPath, legacyOwnerWorkersPath, ownerAccountPages, ownerCabinetPath, ownerConnectionsPath, ownerCustomerCabinetLink, ownerRuntimeMainPages, ownerPoolModelsPath, ownerPoolPath,
  ownerPoolTabAt, ownerProfilePath, ownerServicePages, ownerServicePath, ownerWorkersPath, ownerWorkspaceMainPages, ownerWorkspacePageAt, savedConnectionsTabs } from "../app/routes";
import { useReloadOnPageRestore } from "../app/useReloadOnPageRestore";
import { useWorkspaceHandoff, WorkspacePagePane } from "../app/WorkspacePagePane";
import { WorkspaceTitle } from "../app/WorkspaceTitle";
import { SessionEntryError } from "../public/EntryFrame";
import { OwnerInbox } from "../notifications/CustomerInbox";
import { OwnerReports, ownerReportTitles } from "./usage/OwnerReports";
import { HostedOwnerProfile } from "./profile/OwnerProfile";
import { OwnerConfirmationDialog } from "./security/OwnerConfirmationDialog";
import { OwnerSessionActivity } from "./profile/OwnerSessionActivity";
import { ownerConnectionsTabAt, ownerConnectionsTabUrl } from "./connections/OwnerConnectionsHeader";
import { SavedConnections, useSourceSort } from "./connections/SavedConnections";
import { SourceServingSession } from "./sources/SourceServing";
import { sourceServingRecoveryScope } from "./sources/sourceServingRecovery";
import { ServiceNotices } from "./notifications/ServiceNotices";
import { PaymentMethods } from "./payments/PaymentMethods";
import { PaymentRefunds } from "./payments/PaymentRefunds";
import { useLocalAccountIdentities } from "./accounts/useLocalAccountIdentities";
import { useLocalAccountInventory } from "./accounts/useLocalAccountInventory";
import { useOwnerValueVisibility } from "./components/useOwnerValueVisibility";
import { useLocale } from "@/i18n/LocaleProvider";
import { publishDesktopOwnerState } from "./desktop/desktopOwnerState";
import { watchLocalOwnerBuild } from "./desktop/watchLocalOwnerBuild";
import { localOwnerOrigin } from "./localHosted";

const OwnerReadiness = lazy(() => import("./readiness/OwnerReadiness").then(module => ({ default: module.OwnerReadiness })));
const QualifiedPool = lazy(() => import("./pool/QualifiedPool").then(module => ({ default: module.QualifiedPool })));
const OwnerCustomerCase = lazy(() => import("./customers/OwnerCustomerCase").then(module => ({ default: module.OwnerCustomerCase })));
const OwnerReferrals = lazy(() => import("./referrals/OwnerReferrals").then(module => ({ default: module.OwnerReferrals })));
type Session = Awaited<ReturnType<typeof readOwnerOverview>> & { servingRecoveryScope: string | undefined };
type WorkspacePage = NonNullable<ReturnType<typeof ownerWorkspacePageAt>>;

function canonicalOwnerUrl(url: URL, accounts = true) {
  if (url.pathname === legacyOwnerEconomicsPath) return new URL("/admin/overview", url);
  if (url.pathname === legacyOwnerModelsPath) return new URL(ownerPoolModelsPath, url);
  if (url.pathname + url.search === legacyOwnerWorkersPath) return new URL(ownerWorkersPath, url);
  const tab = url.searchParams.get("tab");
  if (url.pathname !== ownerConnectionsPath || tab === null || savedConnectionsTabs(accounts).some(([id]) => id === tab)) return url;
  const target = new URL(url);
  target.searchParams.delete("tab");
  return target;
}

function OwnerShell({ title, ...props }: Omit<ComponentProps<typeof HostedShell>, "appearance" | "serverWorkspace"> & { title: string }) {
  const appearance = useTheme();
  useSiteTitle(title);
  return <HostedShell {...props} appearance={appearance} serverWorkspace="owner" />;
}

type AccountState = {
  local: ReturnType<typeof useLocalAccountInventory>;
  identities: ReturnType<typeof useLocalAccountIdentities>;
  tabFocus: RefObject<HTMLButtonElement | null>;
};

// Both panes share one inventory, scoped to the authenticated shell and its feedback.
function OwnerInventory({ session, readAccounts, readBindings, page, visibleKey, children }: {
  session: Session; readAccounts: boolean; readBindings: boolean; page: WorkspacePage; visibleKey: string;
  children: (state: AccountState) => ReactNode;
}) {
  const local = useLocalAccountInventory(!!session.localAccountWorkspace && (readAccounts || readBindings),
    session.csrf, readAccounts, session.serverAccountSupply);
  const identities = useLocalAccountIdentities(session.localAccountWorkspace ? session.csrf : undefined,
    local.unavailable || !readAccounts ? undefined : local.inventory?.items);
  const tabFocus = useRef<HTMLButtonElement | null>(null);
  const { clearWriteFailure } = local;
  useLayoutEffect(() => {
    const previous = tabFocus.current;
    tabFocus.current = null;
    if (page === "connections") clearWriteFailure();
    else if (page !== "overview") return;
    if (previous && !previous.isConnected && document.activeElement === document.body)
      document.querySelector<HTMLButtonElement>(".workspace-page-pane:not([hidden]) :is(.saved-connections .relay-tabs, .owner-overview-tabs) button[aria-pressed=true]")?.focus({ preventScroll: true });
  }, [page, visibleKey, clearWriteFailure]);
  return children({ local, identities, tabFocus });
}

export function OwnerEntry({ initialPage, customerCabinet, localCabinet }: {
  initialPage: WorkspacePage; customerCabinet: boolean; localCabinet: boolean;
}) {
  const { t } = useLocale();
  const valueVisibility = useOwnerValueVisibility();
  const sourceSort = useSourceSort();
  const [requestedUrl, setUrl] = useState(() => canonicalOwnerUrl(new URL(location.href)));
  const [session, setSession] = useState<Session>();
  const [unavailable, setUnavailable] = useState<ReturnType<typeof readFailure>>();
  const [reload, setReload] = useState(0);
  const accountWorkspace = session?.localAccountWorkspace;
  const connectionTabs = savedConnectionsTabs(!!accountWorkspace);
  const pageAt = (url: URL) => ownerWorkspacePageAt(url.pathname) ?? initialPage;
  const connectionsTabAt = (url: URL) => ownerConnectionsTabAt(url.search, connectionTabs);
  const paneKey = (url: URL) => isWorkersView(url) ? "overview:workers"
    : pageAt(url) === "connections" ? `connections:${connectionsTabAt(url)}` : pageAt(url);
  const requested = pageAt(requestedUrl);
  // A direct receipt or a sign-in callback may open a modal immediately.
  const modal = requested === "request" || requested === "profile" &&
    (requestedUrl.searchParams.has("login_link") || requestedUrl.searchParams.has("link_confirmation"));
  const { visibleUrl, staging, reveal } = useWorkspaceHandoff(requestedUrl, paneKey, modal || !session);
  const page = pageAt(visibleUrl);
  const visibleKey = paneKey(visibleUrl);
  const inventoryRead = (url: URL) => {
    const page = pageAt(url);
    if (page === "pools" && ownerPoolTabAt(url) === "members") return "accounts";
    if (page !== "connections") return;
    const tab = connectionsTabAt(url);
    if (tab === "accounts" || tab === "trash") return "accounts";
    if (tab === "proxies") return "bindings";
  };
  const reads = [inventoryRead(visibleUrl), inventoryRead(requestedUrl)];
  const updateMode = useCallback((mode: Session["mode"]) => {
    setSession(current => current && current.mode !== mode ? { ...current, mode } : current);
  }, []);
  useReloadOnPageRestore();
  useEffect(() => {
    if (import.meta.env.MODE !== "production" && session && !staging && desktopAppearance?.integrated && location.origin === localOwnerOrigin)
      return watchLocalOwnerBuild();
  }, [session, staging]);
  useEffect(() => {
    function restoreRoute() {
      const next = canonicalOwnerUrl(new URL(location.href), accountWorkspace);
      if (!ownerWorkspacePageAt(next.pathname)) return;
      if (next.href !== location.href) history.replaceState(history.state, "", next);
      setUrl(current => current.href === next.href ? current : next);
    }
    restoreRoute();
    return observeLocationTraversal(restoreRoute);
  }, [accountWorkspace]);
  useEffect(() => readControlOnce(async signal => {
    const overview = await readOwnerOverview(signal);
    return { ...overview, servingRecoveryScope: await sourceServingRecoveryScope(overview.csrf) };
  }, setSession, error => {
    if (!redirectOnOwnerUnauthorized(error)) {
      publishDesktopOwnerState({ kind: "unavailable" });
      setUnavailable(readFailure(error));
    }
  }, { timeoutMs: 10_000 }), [reload]);

  function navigate(destination: URL) {
    const next = canonicalOwnerUrl(destination, accountWorkspace);
    if (next.origin !== location.origin || !ownerWorkspacePageAt(next.pathname)) return false;
    if (next.href !== location.href) {
      history.pushState(null, "", next);
      setUrl(next);
    }
    return true;
  }

  const desktopNavigate = useEffectEvent((event: Event) => {
    const path = (event as CustomEvent<unknown>).detail;
    if (typeof path === "string" && path.startsWith("/admin/") && navigate(new URL(path, location.origin))) event.preventDefault();
  });
  useEffect(() => {
    if (!desktopAppearance?.integrated) return;
    const receive = (event: Event) => desktopNavigate(event);
    window.addEventListener("relay-hosted-navigate", receive);
    return () => window.removeEventListener("relay-hosted-navigate", receive);
  }, []);

  const inUsage = (page: WorkspacePage) => page === "usage" || page === "request" || page === "customer";
  const reportAt = (page: WorkspacePage) => page === "usage" || page === "request" || page === "overview" ? page : undefined;
  const titleAt = (page: WorkspacePage, url: URL) => {
    const report = reportAt(page);
    return t(report ? ownerReportTitles[report] : page === "customer" ? "access.case" : page === "profile" ? "nav.profile"
      : page === "readiness" && (session?.runtimeWorkspace || url.pathname === ownerServicePath) ? "readiness.maintenanceTitle"
      : ownerServicePages.find(item => item.id === page)?.name ?? ownerWorkspaceMainPages.find(item => item.id === page)?.name ?? "nav.overview");
  };
  const title = titleAt(page, visibleUrl);
  const busy = (id: string) => staging && (id === requested || id === "usage" && inUsage(requested) || id === "payment-methods" && requested === "payments");
  const navigation = (session?.runtimeWorkspace ? ownerRuntimeMainPages : ownerWorkspaceMainPages).map(({ id, name }): HostedNavItem => ({ id, name, href: ownerSectionPath(id),
    busy: page !== id && busy(id),
    current: id === page ? "page" : (id === "usage" && inUsage(page) || id === "payment-methods" && page === "payments") ? "location" : undefined }));
  const accountNavigation = ownerAccountPages.map((item): HostedNavItem => ({
    ...item, href: ownerProfilePath, current: item.id === page ? "page" : undefined, busy: busy(item.id),
  }));
  const section = [...navigation, ...accountNavigation].find(item => item.current)?.id;
  const sections = [...navigation, ...accountNavigation].map(item => item.id).filter(isHostedOwnerSection);
  const sectionKey = sections.join(",");
  const publishWorkspace = useEffectEvent(() => {
    publishDesktopOwnerState({ kind: "workspace", section: section && isHostedOwnerSection(section) ? section : null, sections });
  });
  useEffect(() => {
    if (session) publishWorkspace();
  }, [session, section, sectionKey]);

  if (!session) return unavailable ? <SessionEntryError title={title} problem={unavailable}
    workspace={inUsage(page) || page === "readiness" || page === "overview" || page === "pools" || page === "notifications" || page === "payment-methods" || page === "profile"}
    retry={() => { setUnavailable(undefined); setReload(n => n + 1); }} /> : null;

  if (customerCabinet) accountNavigation.push({ ...ownerCustomerCabinetLink, href: ownerCabinetPath,
    name: localCabinet ? "nav.localCabinet" : ownerCustomerCabinetLink.name });
  function pane(url: URL, visible: boolean, session: Session, { local, identities, tabFocus }: AccountState) {
    const page = pageAt(url);
    const report = reportAt(page);
    const connectionTab = connectionsTabAt(url);
    const desktopAccess = `${url.pathname}${url.search}${url.hash}` === hostedDesktopAccessPath;
    const poolTab = ownerPoolTabAt(url);
    const loading = <WorkspacePending />;
    return <WorkspacePagePane key={paneKey(url)} visible={visible} onReady={visible ? undefined : reveal}>
      {!report && page !== "connections" && page !== "pools" && page !== "profile" && page !== "referrals" && page !== "notifications" &&
        <header className="page-heading"><WorkspaceTitle>{titleAt(page, url)}</WorkspaceTitle></header>}
      {report && <OwnerReports page={report} url={url} navigate={target => {
        const focused = document.activeElement;
        if (target.href !== url.href && focused instanceof HTMLButtonElement && focused.closest(".owner-overview-tabs")) tabFocus.current = focused;
        navigate(target);
      }} active={visible} csrf={session.csrf}
        serviceNotice={session.mode === "maintenance" ? t("customer.paused") : undefined} />}
      {page === "profile" && <HostedOwnerProfile key={session.csrf} search={url.search} csrf={session.csrf} signOut={async () => {
        try { await signOutOwner(session.csrf); }
        catch (err) { if (!(err instanceof OwnerApiError && err.status === 401)) throw err; }
        setSession(undefined);
        location.replace("/admin/login");
      }} />}
      {page === "connections" && <SavedConnections session={session} valueVisibility={valueVisibility}
        tab={connectionTab} local={local} identities={identities} sourceSort={sourceSort}
        desktopAccess={desktopAccess}
        onTabChange={next => {
          const base = desktopAccess ? new URL(url.pathname + url.search, url) : url;
          const target = ownerConnectionsTabUrl(base, next, connectionTabs);
          const focused = document.activeElement;
          if (target.href !== url.href && focused instanceof HTMLButtonElement && focused.closest(".saved-connections .relay-tabs"))
            tabFocus.current = focused;
          navigate(target);
        }} />}
      {page === "pools" && <Suspense fallback={loading}>
        <QualifiedPool session={session} tab={poolTab} local={local} identities={identities} valueVisibility={valueVisibility}
          onTabChange={next => navigate(new URL(next === "models" ? ownerPoolModelsPath : ownerPoolPath, url))} />
      </Suspense>}
      {page === "notifications" && <ServiceNotices session={session} />}
      {(page === "payment-methods" || page === "payments") && <nav className="relay-tabs owner-payment-tabs" aria-label={t("paymentBuilder.title")}>
        <a className={page === "payment-methods" ? "active" : undefined} aria-current={page === "payment-methods" ? "page" : undefined}
          href="/admin/payment-methods">{t("paymentBuilder.title")}</a>
        <a className={page === "payments" ? "active" : undefined} aria-current={page === "payments" ? "page" : undefined}
          href="/admin/payments">{t("refund.title")}</a>
      </nav>}
      {page === "payment-methods" && <PaymentMethods session={session} />}
      {page === "payments" && <PaymentRefunds key={url.search} session={session} search={url.search} />}
      {page === "referrals" && <Suspense fallback={loading}>
        <OwnerReferrals csrf={session.csrf} /></Suspense>}
      {page === "customer" && <Suspense fallback={loading}>
        <OwnerCustomerCase key={url.pathname} path={url.pathname} csrf={session.csrf} /></Suspense>}
      {page === "readiness" && <Suspense fallback={loading}>
        <OwnerReadiness csrf={session.csrf} url={url} runtime={session.runtimeWorkspace} onModeChange={updateMode} /></Suspense>}
    </WorkspacePagePane>;
  }
  return <OwnerShell title={title} page={page} navigation={navigation} accountNavigation={accountNavigation}
    beforeLanguage={languageOpen => <OwnerInbox csrf={session.csrf} languageOpen={languageOpen} />}
    onNavigate={navigate} overlays={<OwnerSessionActivity csrf={session.csrf} initialWindow={session.sessionWindow} />}>
    <OwnerConfirmationDialog key={visibleUrl.pathname + visibleUrl.search} url={visibleUrl} />
    <SourceServingSession key={session.csrf} csrf={session.csrf} recoveryScope={session.servingRecoveryScope}>
      <OwnerInventory session={session} readAccounts={reads.includes("accounts")} readBindings={reads.includes("bindings")}
        page={page} visibleKey={visibleKey}>
        {state => <>
          {pane(visibleUrl, true, session, state)}
          {staging && pane(requestedUrl, false, session, state)}
        </>}
      </OwnerInventory>
    </SourceServingSession>
  </OwnerShell>;
}
