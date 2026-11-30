import { lazy, Suspense, useEffect, useState } from "react";
import type { ComponentProps } from "react";
import { OwnerApiError, readOwnerOverview, signOutOwner } from "../../api/ownerSession";
import { ownerLoginHref } from "../../api/ownerUsage";
import { useSiteTitle } from "../../components/SiteBrand";
import { useTheme } from "../../components/useTheme";
import { HostedShell } from "../app/HostedShell";
import type { HostedNavItem } from "../app/HostedShell";
import { legacyOwnerModelsPath, ownerAccountPages, ownerCustomerCabinetLink, ownerMainPages, ownerPoolModelsPath,
  ownerProfilePath, ownerReportPageAt, readinessPage } from "../app/routes";
import { EntryFrame } from "../public/EntryFrame";
import { OwnerReports, ownerReportTitles } from "./OwnerReports";
import { OwnerProfile } from "./OwnerProfile";
import { OwnerSignIn } from "./OwnerSignIn";
import { OwnerConfirmationDialog } from "./OwnerConfirmationDialog";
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
const destinations = [...ownerMainPages, { id: "payment-methods", name: "paymentBuilder.title" }] as const;
export function ownerPage(path: string) {
  return ownerReportPageAt(path) ?? (path === "/admin/login" ? "login" : path === "/admin/payments" ? "payments"
    : path === legacyOwnerModelsPath ? "pools"
    : path === "/admin/referrals" ? "referrals"
    : path === ownerProfilePath ? "profile"
    : path === readinessPage ? "readiness"
    : path === "/admin/operations" ? "operations"
    : /^\/admin\/customers\/[^/]+$/.test(path) ? "customer"
    : destinations.find(p => path === `/admin/${p.id}`)?.id);
}

function OwnerShell({ title, ...props }: Omit<ComponentProps<typeof HostedShell>, "appearance" | "serverWorkspace"> & { title: string }) {
  const appearance = useTheme();
  useSiteTitle(title);
  return <HostedShell {...props} appearance={appearance} serverWorkspace="owner" />;
}

export function OwnerEntry({ page }: { page: NonNullable<ReturnType<typeof ownerPage>> }) {
  const { t } = useLocale();
  const login = page === "login";
  const [session, setSession] = useState<Awaited<ReturnType<typeof readOwnerOverview>>>();
  const [unavailable, setUnavailable] = useState(false);
  const [reload, setReload] = useState(0);
  useEffect(() => {
    const restore = (e: PageTransitionEvent) => { if (e.persisted) location.reload(); };
    window.addEventListener("pageshow", restore);
    return () => window.removeEventListener("pageshow", restore);
  }, []);
  useEffect(() => {
    if (login) return;
    if (location.pathname === legacyOwnerModelsPath) history.replaceState(history.state, "", ownerPoolModelsPath);
    const controller = new AbortController();
    const timer = window.setTimeout(() => controller.abort(), 10000);
    let active = true;
    void readOwnerOverview(controller.signal).then(data => { if (active) setSession(data); }).catch(err => {
      if (!active) return;
      if (err instanceof OwnerApiError && err.status === 401) location.replace(ownerLoginHref(location));
      else setUnavailable(true);
    }).finally(() => window.clearTimeout(timer));
    return () => { active = false; controller.abort(); window.clearTimeout(timer); };
  }, [login, reload]);

  if (login) return <OwnerSignIn />;
  const usage = page === "usage" || page === "request" || page === "customer";
  const operations = page === "operations" || page === "readiness";
  const report = page === "usage" || page === "request" || page === "overview" ? page : undefined;
  const title = t(report ? ownerReportTitles[report] : page === "payments" ? "refund.title" : page === "referrals" ? "referral.ownerTitle"
    : page === "customer" ? "access.case" : page === "readiness" ? "readiness.title" : page === "operations" ? "operations.title"
      : page === "profile" ? "nav.profile" : (destinations.find(item => item.id === page)?.name ?? "nav.overview"));
  if (!session) return <EntryFrame title={title} workspace={usage || operations || page === "overview" || page === "pools" || page === "notifications" || page === "payment-methods" || page === "profile"}>
    <h1>{title}</h1>
    {unavailable ? <>
      <p role="alert">{t("unavailable.server")}</p>
      <button type="button" className="key-button key-secondary"
        onClick={() => { setUnavailable(false); setReload(n => n + 1); }}>{t("common.retry")}</button>
    </> : <p role="status">{t("unavailable.connecting")}</p>}
  </EntryFrame>;
  const navigation = destinations.map(({ id, name }): HostedNavItem => ({ id, name, href: `/admin/${id}`,
    current: id === page ? "page" : (id === "usage" && usage)
      || (id === "overview" && (operations || page === "payments" || page === "referrals")) ? "location" : undefined }));
  const accountNavigation = ownerAccountPages.map((item): HostedNavItem => ({
    ...item, href: ownerProfilePath, current: item.id === page ? "page" : undefined,
  }));
  return <OwnerShell title={title} page={page} navigation={navigation} accountNavigation={[...accountNavigation, ownerCustomerCabinetLink]}
    separatePageHeading={page === "usage" || page === "request"}>
      <OwnerConfirmationDialog />
      {!report && page !== "connections" && page !== "pools" && page !== "profile" && <header className="page-heading"><h1>{title}</h1></header>}
      {report && <OwnerReports page={report}
        serviceNotice={session.mode === "setup" ? t("owner.closedMode") : session.mode === "maintenance" ? t("customer.paused") : undefined}
        serviceLinks={report === "overview" && <>
        {session.mode === "setup" && <a href={ownerProfilePath}>{t("ownerTotp.security")}</a>}
        <a href={readinessPage}>{t("readiness.title")}</a>
        <a href="/admin/operations">{t("operations.title")}</a>
        <a href="/admin/payments">{t("refund.title")}</a>
        <a href="/admin/referrals">{t("referral.ownerTitle")}</a>
      </>} />}
      {page === "profile" && <OwnerProfile signOut={async () => {
        try { await signOutOwner(session.csrf); }
        catch (err) { if (!(err instanceof OwnerApiError && err.status === 401)) throw err; }
        setSession(undefined);
        location.replace("/admin/login");
      }}>
        <Suspense fallback={<p role="status">{t("unavailable.connecting")}</p>}>
          <OwnerPasskeys key={session.csrf} csrf={session.csrf} setup={session.mode === "setup"} />
        </Suspense>
      </OwnerProfile>}
      {page === "connections" && <SavedConnections session={session} />}
      {page === "pools" && <Suspense fallback={<p role="status">{t("unavailable.connecting")}</p>}>
        <QualifiedPool session={session} />
      </Suspense>}
      {session && page === "notifications" && <ServiceNotices session={session} />}
      {session && page === "payment-methods" && <PaymentMethods session={session} />}
      {session && page === "payments" && <PaymentRefunds session={session} />}
      {page === "referrals" && <Suspense fallback={<p role="status">{t("unavailable.connecting")}</p>}>
        <OwnerReferrals csrf={session.csrf} /></Suspense>}
      {session && page === "customer" && <Suspense fallback={<p role="status">{t("unavailable.connecting")}</p>}>
        <OwnerCustomerCase csrf={session.csrf} /></Suspense>}
      {page === "operations" && <Suspense fallback={<p role="status">{t("unavailable.connecting")}</p>}>
        <OwnerOperations session={session} /></Suspense>}
      {page === "readiness" && <Suspense fallback={<p role="status">{t("unavailable.connecting")}</p>}>
        <OwnerReadiness csrf={session.csrf} /></Suspense>}
  </OwnerShell>;
}
