import { createRoot } from "react-dom/client";
import { Suspense, useEffect, useState, type ComponentType } from "react";
import { lazyNamed } from "@shared/ui/lazyNamed";
import { customerEmailCallbackPath, customerReadNeedsSignIn, readCustomer } from "./api/customer/customer";
import { canOpenCustomerCabinet, fetchPublicConfig, type ClosedSite } from "./api/public/publicConfig";
import { readSetupEntry } from "./features/setup/setupEntry";
import { CustomerEmailCallback, takeEmailConfirmation } from "./features/public/CustomerEmailCallback";
import { UnavailableEntry } from "./features/public/EntryFrame";
import { PublicCustomerAccess } from "./features/public/PublicCustomerAccess";
import { customerPageAt, ownerCabinetPath, ownerProfilePath, ownerWorkspacePageAt, publicPageAt } from "./features/app/routes";
import { useCabinetNavigation } from "./features/app/useCabinetNavigation";
import { SiteBrandProvider } from "./components/SiteBrand";
import { LocaleProvider, useLocale } from "./i18n/LocaleProvider";
import "./features/landing/landing.css";
import "./features/landing/landing-sign-in.css";
import "./styles.css";
import "./features/app/entry.css";

const initialSetup = readSetupEntry();
const emailConfirmation = takeEmailConfirmation();

// Start a direct visit alongside config and locale, not on every public page.
function entry<P extends object>(load: () => Promise<ComponentType<P>>) {
  return lazyNamed<P>(() => load().catch(() => () => <UnavailableEntry reason="server" />));
}
const ownerEntry = entry(async () => (await import("./features/owner/OwnerEntry")).OwnerEntry);
const customerEntry = entry(async () => (await import("./features/public/CustomerEntry")).CustomerEntry);
const ownerSetup = entry(async () => (await import("./features/setup/OwnerSetup")).OwnerSetup);
const ownerLogin = entry(async () => (await import("./features/owner/security/OwnerSignIn")).OwnerSignIn);
const ownerCabinet = entry(async () => (await import("./features/owner/customers/OwnerCustomerCabinet")).OwnerCustomerCabinet);
const landing = entry(async () => (await import("./features/public/CustomerLanding")).CustomerLanding);
const reading = entry(async () => (await import("./features/public/PublicPage")).PublicPage);
function initialEntry(url: URL) {
  if (initialSetup) return ownerSetup;
  if (url.pathname === "/admin/login") return ownerLogin;
  if (url.pathname + url.search === ownerCabinetPath || url.pathname + url.search === `${ownerProfilePath}?open=local-cabinet`) return ownerCabinet;
  if (ownerWorkspacePageAt(url.pathname)) return ownerEntry;
  if (customerPageAt(url)) return customerEntry;
  if (publicPageAt(url.pathname)) return reading;
  if (url.pathname === "/" || url.pathname === "/login") return landing;
}

async function prepareCustomer(signal: AbortSignal) {
  try {
    // Keep the landing page mounted until both the session and the UI are ready.
    const [ready] = await Promise.all([readCustomer(signal), customerEntry.prepare()]);
    return { ready };
  }
  catch (error) {
    return customerReadNeedsSignIn(error) ? { login: true as const } : { ready: null };
  }
}

function ReturnToLanding() {
  useEffect(() => { location.replace("/"); }, []);
  return null;
}

function ServerEntry() {
  const { ready: localeReady } = useLocale();
  const [site, setSite] = useState<ClosedSite | "loading" | null>("loading");
  const [{ setup, generation }, setSetup] = useState({ setup: initialSetup, generation: 0 });
  const [emailToken, setEmailToken] = useState(emailConfirmation);
  useEffect(() => {
    const openLink = () => {
      if (location.pathname === customerEmailCallbackPath && location.hash) {
        setEmailToken(takeEmailConfirmation());
        return;
      }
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
    void Promise.all([fetchPublicConfig(controller.signal), initialEntry(new URL(location.href))?.prepare()])
      .then(([config]) => { if (mounted) setSite(config); })
      .catch(() => { if (mounted) setSite(null); })
      .finally(() => window.clearTimeout(timer));
    return () => { mounted = false; window.clearTimeout(timer); controller.abort(); };
  }, []);
  if (site === "loading" || !localeReady) return null;
  return <SiteBrandProvider brand={site ?? { displayName: "API" }}>
    <Suspense fallback={null}>
      {setup ? <ownerSetup.Component key={generation} entry={setup} />
        : site ? <ServerPage site={site} emailToken={emailToken} /> : <UnavailableEntry reason="server" />}
    </Suspense>
  </SiteBrandProvider>;
}

function ServerPage({ site, emailToken }: { site: ClosedSite; emailToken: string | undefined }) {
  const { pathname, ready, loginUrl, restorePosition, onCabinetClick, returnFromLogin } = useCabinetNavigation(prepareCustomer);
  const localCabinet = site.localCabinet === true;
  if (pathname === "/admin/login") return <ownerLogin.Component localCabinet={localCabinet} />;
  const customerCabinet = canOpenCustomerCabinet(site);
  const url = pathname + location.search;
  if (customerCabinet && (url === ownerCabinetPath || localCabinet && url === `${ownerProfilePath}?open=local-cabinet`))
    return <ownerCabinet.Component />;
  const owner = ownerWorkspacePageAt(pathname);
  if (owner) return <ownerEntry.Component initialPage={owner} customerCabinet={customerCabinet} localCabinet={localCabinet} />;
  if (pathname === customerEmailCallbackPath) {
    const token = site.loginMethods?.some(m => m.id === "email") ? emailToken : undefined;
    return <CustomerEmailCallback key={token} token={token} />;
  }
  if (pathname === "/login" && !customerCabinet) return <ReturnToLanding />;
  if (pathname === "/" || pathname === "/login")
    return <landing.Component site={site} loginUrl={loginUrl} restorePosition={restorePosition}
      onCabinetClick={onCabinetClick} returnFromLogin={returnFromLogin} />;
  const customerPage = customerPageAt(new URL(location.href));
  if (customerPage)
    return customerCabinet ? <customerEntry.Component methods={site.loginMethods ?? []} page={customerPage}
      support={site.policyLinks?.support} initialAccount={ready} /> : <ReturnToLanding />;
  const publicPage = publicPageAt(pathname);
  if (!publicPage) return <UnavailableEntry />;
  return <PublicCustomerAccess methods={site.loginMethods} localCabinet={localCabinet}>{(action, signIn) =>
    <reading.Component kind={publicPage} site={site} action={action} signIn={signIn} />
  }</PublicCustomerAccess>;
}

createRoot(document.getElementById("root")!).render(<LocaleProvider><ServerEntry /></LocaleProvider>);
