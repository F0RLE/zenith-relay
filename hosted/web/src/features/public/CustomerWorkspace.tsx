import { useEffect, useState } from "react";
import { ControlError, uuidText } from "../../api/control";
import { updateCustomerDisplayName, type CustomerAccount, type CustomerLoginMethod } from "../../api/customer";
import { useSiteTitle } from "../../components/SiteBrand";
import { useTheme } from "../../components/useTheme";
import { useLocale } from "../../i18n/LocaleProvider";
import { BalanceShortcut, HostedShell, type HostedNavItem } from "../app/HostedShell";
import { customerAccountPages, customerMainPages, customerOwnerLink, customerPages, hostedPageUrl, readHostedRoute, type CustomerPage } from "../app/routes";
import { OwnTopUps } from "../billing/OwnTopUps";
import { OwnKeys } from "../keys/OwnKeys";
import { PublishedModels } from "../models/PublishedModels";
import { CustomerInbox } from "../notifications/CustomerInbox";
import { CustomerOverview } from "../overview/CustomerOverview";
import { StatusPage } from "../status/StatusPage";
import { OwnUsage } from "../usage/OwnUsage";
import { OwnWalletHistory } from "../usage/OwnWalletHistory";
import { useFormatters } from "../../i18n/format";
import { AccountSessions } from "./AccountSessions";
import { CustomerAccountSettings } from "./CustomerAccountControls";
import { CustomerProfile } from "./CustomerProfile";
import { CustomerReferrals } from "./CustomerReferrals";
import { CustomerTotp } from "./CustomerTotp";
import "./customer-workspace.css";

export function CustomerWorkspace({ page, account, methods, support, failed, onSignOut, refresh, onRefresh }: {
  page: CustomerPage; account: CustomerAccount; support: string | undefined;
  methods: readonly CustomerLoginMethod[];
  failed: boolean; onSignOut: () => Promise<void>; refresh: number; onRefresh: () => void;
}) {
  const { t } = useLocale();
  const { formatUsd } = useFormatters();
  const appearance = useTheme();
  const [url] = useState(() => new URL(location.href));
  const query = url.searchParams;
  const [usageOverview, setUsageOverview] = useState<string>();
  const [securityRevision, setSecurityRevision] = useState(0);
  const [savedName, setSavedName] = useState<string | null>();
  const name = savedName === undefined ? account.displayName : savedName;
  const [profileSection, setProfileSection] = useState(() => page === "profile" ? readHostedRoute(url).profileSection : undefined);
  const title = t(page === "profile" ? "profile.title" : customerPages.find(p => p.id === page)!.name);
  const report = page === "usage" ? query.get("report") : null;
  const overviewUrl = report && uuidText.test(report) ? "/app/overview?" + new URLSearchParams(
    [...query].filter(([key]) => key === "report" || key === "hours" || key === "model"),
  ) : "/app/overview";
  const navItem = ({ id, name }: (typeof customerPages)[number]): HostedNavItem => ({
    id, name, href: id === "overview" ? usageOverview ?? overviewUrl : `/app/${id}`,
    current: id === page ? "page" : undefined,
  });
  const accountNavigation = customerAccountPages.map(navItem);
  if (account.ownerSessionActive) accountNavigation.push(customerOwnerLink);
  async function saveName(value: string | null) {
    try { setSavedName(await updateCustomerDisplayName(account.csrf, value)); }
    catch (error) {
      if (error instanceof ControlError && error.status === 401) location.replace("/login");
      throw error;
    }
  }
  const notices = <>
    {failed && <p className="customer-workspace-error" role="alert">{t("unavailable.server")}</p>}
    {account.paused && <p className="customer-workspace-maintenance" role="status">{t("customer.maintenance")}</p>}
  </>;

  useSiteTitle(title);
  useEffect(() => {
    if (page !== "profile") return;
    const jump = () => setProfileSection(readHostedRoute(new URL(location.href)).profileSection);
    window.addEventListener("hashchange", jump);
    return () => window.removeEventListener("hashchange", jump);
  }, [page]);

  return <HostedShell page={page} section={profileSection} serverWorkspace="customer" appearance={appearance}
    navigation={customerMainPages.map(navItem)} accountNavigation={accountNavigation}
    beforeLanguage={languageOpen => <>
      <BalanceShortcut balance={account.available} href={hostedPageUrl("customer", "profile", url, "balance").href} />
      <CustomerInbox csrf={account.csrf} languageOpen={languageOpen} />
    </>}>
    {page === "usage" && <header className="page-heading customer-page-heading"><h1>{title}</h1></header>}
    {page !== "profile" && notices}
    {page === "overview" && <CustomerOverview csrf={account.csrf} />}
    {page === "keys" && <OwnKeys csrf={account.csrf} workspace={account.workspaceId} paused={account.paused} />}
    {page === "models" && <PublishedModels />}
    {page === "status" && <StatusPage live />}
    {page === "usage" && <OwnUsage csrf={account.csrf} support={support} onOverview={setUsageOverview} />}
    {page === "profile" && <CustomerProfile notices={notices}
      balance={<>
        <dl className="entry-wallet"><dt>{t("billing.availableBalance")}</dt><dd>{formatUsd(account.available)}</dd>
          {account.reserved > 0n && <><dt>{t("refund.totalReserved")}</dt><dd>{formatUsd(account.reserved)}</dd></>}
        </dl>
        {account.reserved > 0n && <dl className="wallet-reserve-breakdown">
          {account.inference > 0n && <><dt>{t("refund.inferenceReserved")}</dt><dd>{formatUsd(account.inference)}</dd></>}
          {account.refund > 0n && <><dt>{t("refund.refundReserved")}</dt><dd>{formatUsd(account.refund)}</dd></>}
        </dl>}
        {!query.has("id") && <OwnTopUps csrf={account.csrf} workspace={account.workspaceId} onRefresh={onRefresh} />}
        <OwnWalletHistory refresh={refresh} />
      </>}
      referrals={<CustomerReferrals csrf={account.csrf} refresh={refresh} onRefresh={onRefresh} />}
      account={<CustomerAccountSettings name={name} passwordResetUrl={account.passwordResetUrl} saveName={saveName}
        twoFactor={<CustomerTotp csrf={account.csrf} onChange={() => setSecurityRevision(n => n + 1)} />}
        linkOptions={{ methods, csrf: account.csrf, paused: account.paused,
          result: query.get("login_link"), confirmation: query.get("link_confirmation") }}
        signOut={onSignOut} />}
      sessions={<AccountSessions key={securityRevision} workspace={account.workspaceId} csrf={account.csrf} support={support} />}
    />}
  </HostedShell>;
}
