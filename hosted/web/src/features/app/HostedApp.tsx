import { useEffect, useRef, useState, type ReactNode } from "react";
import type { CustomerReferralsData, ReferralAction } from "../../api/customerReferrals";
import { Bell } from "../../components/Icons";
import { SiteHomeLink, useSiteTitle } from "../../components/SiteBrand";
import { useTheme } from "../../components/useTheme";
import { BillingPage } from "../billing/BillingPage";
import { isTopUpAmount } from "../billing/model";
import type { TopUpRequest } from "../billing/model";
import { CustomerModelsPage } from "../models/CustomerModelsPage";
import { NotificationPopover } from "../notifications/NotificationPopover";
import { OverviewPage } from "../overview/OverviewPage";
import { CustomerAccountSettings } from "../public/CustomerAccountControls";
import { CustomerProfile } from "../public/CustomerProfile";
import { ReferralSummary } from "../public/CustomerReferrals";
import { StatusPage, type StatusPreview } from "../status/StatusPage";
import type { StatusModel } from "../status/model";
import { RequestDetails } from "../usage/RequestDetails";
import { UsagePage } from "../usage/UsagePage";
import { useLocale } from "../../i18n/LocaleProvider";
import type { RequestRecord } from "../usage/model";
import type { HostedSnapshot } from "./data";
import { customerAccountPages, customerMainPages, customerOwnerLink, customerPages, hostedPageUrl, legacyOwnerModelsPath, ownerAccountPages, ownerCustomerCabinetLink, ownerMainPages, ownerPages, ownerPoolModelsPath, ownerPoolPath, ownerReportPageAt, readHostedRoute } from "./routes";
import type { CustomerProfileSection, HostedPage, OwnerPage, OwnerPoolTab } from "./routes";
import { KeysPage } from "../keys/KeysPage";
import { OwnerWorkspace } from "../owner/OwnerWorkspace";
import type { OwnerReportReads } from "../owner/OwnerReports";
import { projectOwnerCatalog } from "../owner/modelRules";
import type { OwnerCatalogSettings } from "../owner/modelRules";
import { BalanceShortcut, HostedShell } from "./HostedShell";
import type { HostedNavItem } from "./HostedShell";
import "../billing/billing-history.css";
import "../owner/owner-resource-cards.css";

const previewCabinetLink = { ...ownerCustomerCabinetLink, href: `${ownerCustomerCabinetLink.href}?from=admin` };
const previewOwnerKey = "relay-hosted-preview-from-owner";

function hasOwnerHandoff(url: URL) {
  return url.pathname === ownerCustomerCabinetLink.href && url.searchParams.get("from") === "admin";
}

const previewReferrals: CustomerReferralsData = {
  code: "867a1f02-6ba2-445e-aa50-79b465e4be6b", rewardBps: 700, invited: 8, funded: 3, earned: 66_450_000n,
  available: 62_450_000n, pending: 4_000_000n, reserved: 0n, offsetDue: 0n, volume: 1_249_000_000n, threshold: 2_000_000_000n,
  nextRelease: 1796126400, nextPayout: 1796040000, canRedeem: true, welcome: null, promo: null,
  methods: [{ code: "usdt", fee: 1_000_000n }], payouts: [],
};

export function HostedApp({ snapshot, catalogController, modelsPreview, statusPreview, statusModels, securityPreview, notificationsPreview, ownerReports }: {
  snapshot?: HostedSnapshot;
  catalogController?: { settings: OwnerCatalogSettings; onChange: (settings: OwnerCatalogSettings) => void };
  modelsPreview?: ReactNode;
  statusPreview?: StatusPreview;
  statusModels?: readonly StatusModel[] | undefined;
  securityPreview?: ReactNode;
  notificationsPreview?: ((languageOpen: boolean) => ReactNode) | undefined;
  ownerReports?: OwnerReportReads;
}) {
  const { t } = useLocale();
  const records = snapshot?.requests ?? [];
  const [localCatalogSettings, setLocalCatalogSettings] = useState<OwnerCatalogSettings>(() => ({ rules: snapshot?.owner.modelRules ?? {}, modelDisplayOrder: snapshot?.owner.modelDisplayOrder ?? [] }));
  const catalogSettings = catalogController?.settings ?? localCatalogSettings;
  const changeCatalogSettings = catalogController?.onChange ?? setLocalCatalogSettings;
  const catalog = projectOwnerCatalog(snapshot?.models ?? [], catalogSettings);
  const asOf = snapshot?.asOf ?? "";
  const appearance = useTheme();
  const { theme } = appearance;
  const [route, setRoute] = useState(() => readHostedRoute(new URL(location.href)));
  const { area, page } = route;
  const owner = area === "owner";
  const [showOwnerLink] = useState(() => {
    if (hasOwnerHandoff(new URL(location.href))) return true;
    try { return sessionStorage.getItem(previewOwnerKey) === "1"; } catch { return false; }
  });
  const pages = owner ? ownerPages : customerPages;
  const [panel, setPanel] = useState<"notifications" | null>(null);
  const [selected, setSelected] = useState<RequestRecord | null>(null);
  const [balance, setBalance] = useState(snapshot?.balance ?? null);
  const [displayName, setDisplayName] = useState<string | null>(snapshot ? "Alex Volkov" : null);
  const [referrals, setReferrals] = useState(previewReferrals);
  const [signedOut, setSignedOut] = useState(false);
  const notificationTrigger = useRef<HTMLButtonElement>(null);
  const [operations, setOperations] = useState(snapshot?.payments ?? []);
  const [keys, setKeys] = useState(snapshot?.keys ?? []);
  const title = signedOut ? "shell.previewEnded" : !route.found ? "shell.pageNotFound"
    : page === "request" ? "ownerUsage.detail" : !owner && page === "profile" ? "profile.title"
      : pages.find(item => item.id === page)?.name ?? "shell.pageNotFound";
  useSiteTitle(t(title));
  useEffect(() => {
    const url = new URL(location.href);
    if (!hasOwnerHandoff(url)) return;
    try { sessionStorage.setItem(previewOwnerKey, "1"); } catch { return; }
    url.searchParams.delete("from");
    history.replaceState(history.state, "", url);
  }, []);
  useEffect(() => {
    const pop = () => { setRoute(readHostedRoute(new URL(location.href))); setPanel(null); setSelected(null); };
    window.addEventListener("popstate", pop);
    return () => window.removeEventListener("popstate", pop);
  }, []);
  useEffect(() => {
    if (page === "overview" && ["/app", "/app/", "/admin", "/admin/"].includes(location.pathname))
      history.replaceState(null, "", hostedPageUrl(area, "overview", new URL(location.href)));
    else if (owner && page === "pools" && location.pathname.replace(/\/$/, "") === legacyOwnerModelsPath)
      history.replaceState(history.state, "", ownerPoolModelsPath);
  }, [area, owner, page]);
  function visit(url: URL) {
    if (url.href === location.href) return;
    history.pushState(null, "", url);
    setRoute(readHostedRoute(url));
  }
  function navigate(next: HostedPage, section?: CustomerProfileSection) {
    if (!pages.some(item => item.id === next)) return;
    setPanel(null); setSelected(null);
    const url = hostedPageUrl(area, next, new URL(location.href), section);
    if (section && next === page && section === route.profileSection) {
      const heading = document.getElementById(section);
      heading?.scrollIntoView({ block: "start" });
      heading?.focus({ preventScroll: true });
    }
    visit(url);
  }
  function selectPoolTab(tab: OwnerPoolTab) {
    visit(new URL(tab === "models" ? ownerPoolModelsPath : ownerPoolPath, location.href));
  }
  function topUp({ microUsd, methodId }: TopUpRequest) {
    const method = snapshot?.paymentMethods.find(item => item.id === methodId);
    if (!snapshot || !method || balance === null || !isTopUpAmount(microUsd)) return null;
    const welcome = referrals.welcome;
    const bonus = welcome && !welcome.used && microUsd >= 10_000_000n ? microUsd * BigInt(welcome.rate) / 10000n : 0n;
    const credited = microUsd + (bonus > 15_000_000n ? 15_000_000n : bonus);
    setBalance(current => current === null ? null : current + credited);
    if (bonus > 0n && welcome) setReferrals(current => ({ ...current, welcome: { ...welcome, used: true } }));
    setOperations(current => [{ id: `demo_payment_${current.length + 1}`, at: asOf, kind: "billing.topUpOperation", amount: microUsd, status: "billing.credited" }, ...current]);
    return credited;
  }
  async function applyReferral(action: ReferralAction) {
    const { amount, fee, method, operation, due } = action;
    setReferrals(current => ({
      ...current, available: current.available - amount,
      ...(method !== "api" && { reserved: current.reserved + amount,
        payouts: [{ id: operation, amount, fee, method, due, state: "requested" as const }, ...current.payouts] }),
    }));
    if (method === "api") setBalance(current => current === null ? null : current + amount);
  }
  if (signedOut) return <div className="relay-app hosted-app" data-theme={theme} style={{ colorScheme: theme }}><main className="demo-signed-out hosted-state">
    <SiteHomeLink className="hosted-state-brand" markClass="hosted-brand-mark" /><h1>{t("shell.previewEnded")}</h1>
    <div className="button-row"><button type="button" className="button primary-button" onClick={() => location.reload()}>{t("shell.returnToDashboard")}</button><a className="button" href="/">{t("shell.home")}</a></div>
  </main></div>;
  if (!route.found) return <div className="relay-app hosted-app" data-theme={theme} style={{ colorScheme: theme }}><main className="integration-unavailable hosted-state"><SiteHomeLink className="hosted-state-brand" markClass="hosted-brand-mark" /><h1>{t("shell.pageNotFound")}</h1><div className="button-row"><a className="button primary-button" href={owner ? "/admin/overview" : "/app/overview"}>{t("shell.backToOverview")}</a><a className="button" href="/">{t("shell.home")}</a></div></main></div>;
  const navItem = ({ id, name }: (typeof pages)[number]): HostedNavItem => ({ id, name,
    current: page === id ? "page" : page === "request" && id === "usage" ? "location" : undefined, onSelect: () => navigate(id) });
  const accountNavigation = (owner ? ownerAccountPages : customerAccountPages).map(navItem);
  if (owner) accountNavigation.push(previewCabinetLink);
  else if (showOwnerLink) accountNavigation.push(customerOwnerLink);
  const unavailable = (Heading: "h2" | "h3") => <div className="hosted-empty"><Heading>{t("shell.hostedApiIsNotConnected")}</Heading><p>{t("shell.unavailableDetails")}</p></div>;
  return <HostedShell key={area} appearance={appearance} page={page} section={route.profileSection}
    {...(owner && { serverWorkspace: "owner" as const })}
    navigation={(owner ? ownerMainPages : customerMainPages).map(navItem)}
    accountNavigation={accountNavigation}
    onNavigate={owner ? url => {
      if (!ownerReportPageAt(url.pathname)) return false;
      visit(url);
      return true;
    } : undefined}
    onOpenLanguage={() => setPanel(current => current === "notifications" ? null : current)}
    beforeLanguage={languageOpen => !owner && <>
      <BalanceShortcut balance={balance} onSelect={() => navigate("profile", "balance")} />
      {notificationsPreview ? notificationsPreview(languageOpen) : <button ref={notificationTrigger} type="button" className="icon-button notification-button"
        data-language-companion inert={languageOpen} aria-hidden={languageOpen || undefined}
        data-unread="false" aria-label={t("shell.notificationsNoNewNotifications")} aria-haspopup="dialog"
        aria-expanded={panel === "notifications"} aria-controls={panel === "notifications" ? "notifications-panel" : undefined}
        onClick={() => setPanel(current => current === "notifications" ? null : "notifications")}><Bell aria-hidden="true" /></button>}
    </>}
    overlays={<>
      {panel === "notifications" && <NotificationPopover anchor={notificationTrigger} onClose={() => setPanel(null)} />}
      {selected && <RequestDetails key={selected.id} record={selected} onClose={() => setSelected(null)} />}
    </>}>
      {owner ? <OwnerWorkspace page={page as OwnerPage} poolTab={route.poolTab ?? "members"} onPoolTabChange={selectPoolTab}
        catalogSettings={catalogSettings} onCatalogSettingsChange={changeCatalogSettings}
        reports={ownerReports} navigate={visit}
        signOut={async () => { setSignedOut(true); }} {...(snapshot ? { snapshot } : {})} /> : <>
      {snapshot && <><div hidden={page !== "overview"}><OverviewPage records={records} asOf={asOf} /></div>
      <div hidden={page !== "usage"}><UsagePage records={records} asOf={asOf} onSelectRequest={setSelected} /></div>
      <div hidden={page !== "models"}>{modelsPreview ?? <CustomerModelsPage models={catalog} />}</div></>}
      <div hidden={page !== "profile"}><CustomerProfile
        balance={snapshot ? <BillingPage balance={balance!} operations={operations} paymentMethods={snapshot.paymentMethods}
          asOf={asOf} active={page === "profile"} onTopUp={topUp} /> : unavailable("h3")}
        referrals={snapshot ? <ReferralSummary origin="https://relay.example" data={referrals} apply={applyReferral} />
          : <p className="customer-profile-note">{t("profile.referralsUnavailable")}</p>}
        account={snapshot && <CustomerAccountSettings name={displayName} saveName={async name => { setDisplayName(name); }}
          twoFactor={securityPreview} signOut={async () => { setSignedOut(true); }} />}
      /></div>
      {page === "keys" && <KeysPage keys={keys} models={catalog} {...(snapshot ? { onChange: setKeys } : {})} />}
      {page === "status" && <StatusPage models={statusModels ?? catalog} asOf={asOf} preview={statusPreview} />}
      {!snapshot && page !== "keys" && page !== "status" && page !== "profile" && <><header className="page-heading"><h1>{t(pages.find(item => item.id === page)!.name)}</h1></header>{unavailable("h2")}</>}
      </>}
  </HostedShell>;
}
