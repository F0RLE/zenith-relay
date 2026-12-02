import { lazy, Suspense, useCallback, useEffect, useState } from "react";
import type { ComponentProps } from "react";
import { OwnerApiError, readOwnerOverview, signOutOwner } from "../../api/ownerSession";
import { ownerLoginHref } from "../../api/ownerUsage";
import { useSiteTitle } from "../../components/SiteBrand";
import { useTheme } from "../../components/useTheme";
import { HostedShell } from "../app/HostedShell";
import type { HostedNavItem } from "../app/HostedShell";
import { legacyOwnerModelsPath, ownerAccountPages, ownerCustomerCabinetLink, ownerPoolModelsPath, ownerPoolPath,
  ownerPoolTabAt, ownerProfilePath, ownerServicePages, ownerWorkspaceMainPages, ownerWorkspacePageAt } from "../app/routes";
import { useReloadOnPageRestore } from "../app/useReloadOnPageRestore";
import { PendingSessionEntry } from "../public/EntryFrame";
import { OwnerReports, ownerReportTitles } from "./OwnerReports";
import { OwnerProfile } from "./OwnerProfile";
import { OwnerConfirmationDialog } from "./OwnerConfirmationDialog";
import { OwnerSessionActivity } from "./OwnerSessionActivity";
import { ownerConnectionsTabAt, ownerConnectionsTabUrl } from "./OwnerConnectionsHeader";
import { SavedConnections } from "./SavedConnections";
import { ServiceNotices } from "./ServiceNotices";
import { PaymentMethods } from "./PaymentMethods";
import { PaymentRefunds } from "./PaymentRefunds";
import { useLocale } from "../../i18n/LocaleProvider";

const OwnerOperations = lazy(() => import("./OwnerOperations").then(module => ({ default: module.OwnerOperations })));
const OwnerReadiness = lazy(() => import("./OwnerReadiness").then(module => ({ default: module.OwnerReadiness })));
const QualifiedPool = lazy(() => import("./QualifiedPool").then(module => ({ default: module.QualifiedPool })));
const OwnerPasskeys = lazy(() => import("./OwnerPasskeys").then(module => ({ default: module.OwnerPasskeys })));
const OwnerCustomerCase = lazy(() => import("./OwnerCustomerCase").then(module => ({ default: module.OwnerCustomerCase })));
const OwnerReferrals = lazy(() => import("./OwnerReferrals").then(module => ({ default: module.OwnerReferrals })));
type Session = Awaited<ReturnType<typeof readOwnerOverview>>;
type WorkspacePage = NonNullable<ReturnType<typeof ownerWorkspacePageAt>>;

function canonicalOwnerUrl(url: URL) {
  return url.pathname === legacyOwnerModelsPath ? new URL(ownerPoolModelsPath, url) : url;
}

function OwnerShell({ title, ...props }: Omit<ComponentProps<typeof HostedShell>, "appearance" | "serverWorkspace"> & { title: string }) {
  const appearance = useTheme();
  useSiteTitle(title);
  return <HostedShell {...props} appearance={appearance} serverWorkspace="owner" />;
}

export function OwnerEntry({ initialPage }: { initialPage: WorkspacePage }) {
  const { t } = useLocale();
  const [{ page, url }, setRoute] = useState(() => ({ page: initialPage, url: new URL(location.href) }));
  const [session, setSession] = useState<Session>();
  const [unavailable, setUnavailable] = useState(false);
  const [reload, setReload] = useState(0);
  const updateMode = useCallback((mode: Session["mode"]) => {
    setSession(current => current && current.mode !== mode ? { ...current, mode } : current);
  }, []);
  useReloadOnPageRestore();
  useEffect(() => {
    function restoreRoute() {
      const next = canonicalOwnerUrl(new URL(location.href));
      const page = ownerWorkspacePageAt(next.pathname);
      if (!page) return;
      if (next.href !== location.href) history.replaceState(history.state, "", next);
      setRoute(current => current.url.href === next.href ? current : { page, url: next });
    }
    restoreRoute();
    window.addEventListener("popstate", restoreRoute);
    return () => window.removeEventListener("popstate", restoreRoute);
  }, []);
  useEffect(() => {
    const controller = new AbortController();
    const timer = window.setTimeout(() => controller.abort(), 10000);
    let active = true;
    void readOwnerOverview(controller.signal).then(data => { if (active) setSession(data); }).catch(err => {
      if (!active) return;
      if (err instanceof OwnerApiError && err.status === 401) location.replace(ownerLoginHref(location));
      else setUnavailable(true);
    }).finally(() => window.clearTimeout(timer));
    return () => { active = false; controller.abort(); window.clearTimeout(timer); };
  }, [reload]);

  function navigate(destination: URL) {
    const next = canonicalOwnerUrl(destination);
    const page = ownerWorkspacePageAt(next.pathname);
    if (next.origin !== location.origin || !page) return false;
    if (next.href !== location.href) {
      history.pushState(null, "", next);
      setRoute({ page, url: next });
    }
    return true;
  }

  const usage = page === "usage" || page === "request" || page === "customer";
  const operations = page === "operations" || page === "readiness";
  const report = page === "usage" || page === "request" || page === "overview" ? page : undefined;
  const servicePage = ownerServicePages.find(item => item.id === page);
  const title = t(report ? ownerReportTitles[report] : page === "customer" ? "access.case" : page === "profile" ? "nav.profile"
    : servicePage?.name ?? ownerWorkspaceMainPages.find(item => item.id === page)?.name ?? "nav.overview");
  if (!session) return <PendingSessionEntry title={title}
    workspace={usage || operations || page === "overview" || page === "pools" || page === "notifications" || page === "payment-methods" || page === "profile"}
    failed={unavailable} retry={() => { setUnavailable(false); setReload(n => n + 1); }} />;
  const navigation = ownerWorkspaceMainPages.map(({ id, name }): HostedNavItem => ({ id, name, href: `/admin/${id}`,
    current: id === page ? "page" : id === "usage" && usage ? "location" : undefined }));
  const accountNavigation = ownerAccountPages.map((item): HostedNavItem => ({
    ...item, href: ownerProfilePath, current: item.id === page ? "page" : servicePage ? "location" : undefined,
  }));
  const loading = <p role="status">{t("common.loading")}</p>;
  return <OwnerShell title={title} page={page} navigation={navigation} accountNavigation={[...accountNavigation, ownerCustomerCabinetLink]}
    onNavigate={navigate} overlays={<OwnerSessionActivity csrf={session.csrf} initialWindow={session.sessionWindow} />}>
      <OwnerConfirmationDialog key={url.pathname + url.search} />
      {!report && page !== "connections" && page !== "pools" && page !== "profile" && <header className="page-heading"><h1>{title}</h1></header>}
      {report && <OwnerReports page={report} navigate={navigate}
        serviceNotice={session.mode === "setup" ? t("owner.closedMode") : session.mode === "maintenance" ? t("customer.paused") : undefined} />}
      {page === "profile" && <OwnerProfile showServicePages signOut={async () => {
        try { await signOutOwner(session.csrf); }
        catch (err) { if (!(err instanceof OwnerApiError && err.status === 401)) throw err; }
        setSession(undefined);
        location.replace("/admin/login");
      }}>
        <Suspense fallback={loading}>
          <OwnerPasskeys key={session.csrf} csrf={session.csrf} setup={session.mode === "setup"} />
        </Suspense>
      </OwnerProfile>}
      {page === "connections" && <SavedConnections session={session} tab={ownerConnectionsTabAt(url.search)}
        onTabChange={next => navigate(ownerConnectionsTabUrl(url, next))} />}
      {page === "pools" && <Suspense fallback={loading}>
        <QualifiedPool session={session} tab={ownerPoolTabAt(url)}
          onTabChange={next => navigate(new URL(next === "models" ? ownerPoolModelsPath : ownerPoolPath, url))} />
      </Suspense>}
      {page === "notifications" && <ServiceNotices session={session} />}
      {page === "payment-methods" && <PaymentMethods session={session} />}
      {page === "payments" && <PaymentRefunds key={url.search} session={session} />}
      {page === "referrals" && <Suspense fallback={loading}>
        <OwnerReferrals csrf={session.csrf} /></Suspense>}
      {page === "customer" && <Suspense fallback={loading}>
        <OwnerCustomerCase key={url.pathname} csrf={session.csrf} /></Suspense>}
      {page === "operations" && <Suspense fallback={loading}>
        <OwnerOperations session={session} /></Suspense>}
      {page === "readiness" && <Suspense fallback={loading}>
        <OwnerReadiness csrf={session.csrf} onModeChange={updateMode} /></Suspense>}
  </OwnerShell>;
}
