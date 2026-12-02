import { createRoot } from "react-dom/client";
import { lazy, Suspense, useEffect, useState } from "react";
import { ControlError } from "./api/control";
import { readCustomer } from "./api/customer";
import { fetchPublicConfig, type ClosedSite } from "./api/publicConfig";
import { OwnerSetup, readSetupEntry } from "./features/setup/OwnerSetup";
import { OwnerEntry } from "./features/owner/OwnerEntry";
import { OwnerSignIn } from "./features/owner/OwnerSignIn";
import { PublicPage } from "./features/public/PublicPage";
import { CustomerEntry } from "./features/public/CustomerEntry";
import { EntryFrame } from "./features/public/EntryFrame";
import { PublicCustomerAccess } from "./features/public/PublicCustomerAccess";
import { customerPageAt, ownerWorkspacePageAt } from "./features/app/routes";
import { useCabinetNavigation } from "./features/app/useCabinetNavigation";
import { LandingPage } from "./features/landing/LandingPage";
import { SiteBrandProvider } from "./components/SiteBrand";
import { LocaleProvider, useLocale } from "./i18n/LocaleProvider";
import "./styles.css";
import "./features/app/entry.css";

const initialSetup = import.meta.env.DEV ? undefined : readSetupEntry();

const Preview = import.meta.env.DEV
  ? lazy(async () => ({ default: (await preparePreview()).ready ?? UnavailablePage }))
  : null;

function publicPageAt(pathname: string) {
  return pathname === "/docs" ? "guide" : pathname === "/legal" ? "legal" : null;
}

async function preparePreview() {
  try { return { ready: (await import("./preview/PreviewApp")).PreviewApp }; }
  catch { return { ready: null }; }
}

async function prepareCustomer(signal: AbortSignal) {
  try { return { ready: await readCustomer(signal) }; }
  catch (error) {
    return error instanceof ControlError && error.status === 401 ? { login: true as const } : { ready: null };
  }
}

function UnavailablePage({ configured = false }: { configured?: boolean } = {}) {
  const { t } = useLocale();
  return <EntryFrame>
    <h1>{t(configured ? "unavailable.setup" : "unavailable.server")}</h1>
    {import.meta.env.DEV && <p>{t("unavailable.details")}</p>}
    <div className="hosted-entry-actions"><a className="key-button key-primary" href="/">{t("unavailable.home")}</a>
    {import.meta.env.DEV && <a className="key-button key-secondary" href="/preview.html">{t("unavailable.preview")}</a>}</div>
  </EntryFrame>;
}

function Entry() {
  return import.meta.env.DEV ? <PreviewEntry /> : <ServerEntry />;
}

function PreviewEntry() {
  const { pathname, ready: Cabinet, restorePosition, onCabinetClick } = useCabinetNavigation(preparePreview);
  const publicPage = publicPageAt(pathname);
  if (publicPage) return <PublicPage kind={publicPage} />;
  if (pathname === "/") return <LandingPage onCabinetClick={onCabinetClick} restorePosition={restorePosition} />;
  if (Cabinet) return <Cabinet />;
  if (Cabinet !== null && Preview && /^\/(?:app|admin)(?:\/|$)/.test(pathname) && pathname !== "/admin/login")
    return <Suspense fallback={null}><Preview /></Suspense>;
  return <UnavailablePage />;
}

function ServerEntry() {
  const { t } = useLocale();
  const [site, setSite] = useState<ClosedSite | "loading" | null>("loading");
  const [{ setup, generation }, setSetup] = useState({ setup: initialSetup, generation: 0 });
  useEffect(() => {
    const openLink = () => {
      const next = readSetupEntry();
      if (next?.mode === "installer" && next.takeToken)
        setSetup(current => ({ setup: next, generation: current.generation + 1 }));
    };
    window.addEventListener("hashchange", openLink);
    return () => window.removeEventListener("hashchange", openLink);
  }, []);
  useEffect(() => {
    const controller = new AbortController();
    let mounted = true;
    const timer = window.setTimeout(() => controller.abort(), 6000);
    void fetchPublicConfig(controller.signal)
      .then(config => { if (mounted) setSite(config); })
      .catch(() => { if (mounted) setSite(null); })
      .finally(() => window.clearTimeout(timer));
    return () => { mounted = false; window.clearTimeout(timer); controller.abort(); };
  }, []);
  if (site === "loading") return <main className="integration-unavailable" aria-busy="true" role="status">{t("unavailable.connecting")}</main>;
  return <SiteBrandProvider brand={site ?? { displayName: "API" }}>
    {setup ? <OwnerSetup key={generation} entry={setup} />
      : site ? <ServerPage site={site} /> : <UnavailablePage />}
  </SiteBrandProvider>;
}

function ServerPage({ site }: { site: ClosedSite }) {
  const { pathname, ready, restorePosition, onCabinetClick } = useCabinetNavigation(prepareCustomer);
  if (pathname === "/admin/login") return <OwnerSignIn />;
  const owner = ownerWorkspacePageAt(pathname);
  if (owner) return <OwnerEntry initialPage={owner} />;
  const login = pathname === "/login";
  const customerPage = customerPageAt(new URL(location.href));
  if (site.loginMethods && (customerPage || login))
    return <CustomerEntry methods={site.loginMethods} login={login}
      page={customerPage ?? "overview"} support={site.policyLinks?.support} initialAccount={ready}
      referralsEnabled={site.referralsEnabled === true} />;
  const publicPage = publicPageAt(pathname);
  if (!publicPage && pathname !== "/") return <UnavailablePage configured />;
  return <PublicCustomerAccess methods={site.loginMethods} referralsEnabled={site.referralsEnabled === true}>{(action, signIn, requireSignIn) =>
    publicPage ? <PublicPage kind={publicPage} site={site} action={action} signIn={signIn} />
      : <LandingPage site={site} action={action} signIn={signIn}
        onCabinetClick={event => onCabinetClick(event, requireSignIn)} restorePosition={restorePosition} />
  }</PublicCustomerAccess>;
}

createRoot(document.getElementById("root")!).render(<LocaleProvider><Entry /></LocaleProvider>);
