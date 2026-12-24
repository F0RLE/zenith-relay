import { useState } from "react";
import { ControlError, isUuid } from "@/api/control";
import { updateCustomerDisplayName, type CustomerAccount, type CustomerLoginMethod } from "@/api/customer/customer";
import { useSiteTitle } from "@/components/SiteBrand";
import { useTheme } from "@/components/useTheme";
import { useLocale } from "@/i18n/LocaleProvider";
import { WorkspaceReadFailure } from "../app/WorkspaceFeedback";
import { BalanceShortcut, HostedShell, type HostedNavItem } from "../app/HostedShell";
import { useWorkspaceHandoff, WorkspacePagePane } from "../app/WorkspacePagePane";
import { WorkspaceTitle } from "../app/WorkspaceTitle";
import { customerAccountPages, customerKeysPath, customerMainPages, customerOwnerLink, customerPageAt, customerPages, customerProfilePath, profileSectionAt, type CustomerPage } from "../app/routes";
import { OwnTopUps } from "../billing/OwnTopUps";
import { BalancePanel } from "../billing/BillingPanels";
import { OwnWalletReceipt } from "../billing/OwnWalletReceipt";
import { OwnKeys } from "../keys/OwnKeys";
import { PublishedModels } from "../models/PublishedModels";
import { CustomerInbox } from "../notifications/CustomerInbox";
import { CustomerOverview } from "../overview/CustomerOverview";
import { StatusPage } from "../status/StatusPage";
import { OwnUsage } from "../usage/OwnUsage";
import { CustomerAccountSettings } from "./CustomerAccountControls";
import { CustomerProfile } from "./CustomerProfile";
import { CustomerReferrals } from "./CustomerReferrals";
import { useCustomerSetup } from "./CustomerSetup";
import { CustomerTotp } from "./CustomerTotp";
import "./customer-workspace.css";

export function CustomerWorkspace({ page, url, navigate, account, methods, support, failed, onSignOut, sessionChecked, refresh, onRefresh }: {
  url: URL; navigate: (next: URL) => boolean;
  page: CustomerPage; account: CustomerAccount; support: string | undefined;
  methods: readonly CustomerLoginMethod[];
  failed: import("@/i18n/types").MessageKey | undefined; onSignOut: () => Promise<void>; sessionChecked: boolean; refresh: number; onRefresh: () => void;
}) {
  const { t } = useLocale();
  const appearance = useTheme();
  // Same-tab changes and entry flows that open a modal don't stage a hidden pane.
  const modal = (page === "usage" && url.searchParams.has("id")) ||
    (page === "profile" && (url.searchParams.has("totp") || url.searchParams.has("login_link")));
  const { visibleUrl, staging, reveal } = useWorkspaceHandoff(url, customerPageAt, modal);
  const visiblePage = customerPageAt(visibleUrl) ?? page;
  const [createFor, setCreateFor] = useState<URL>();
  const [modelVisit, revisitModel] = useState(0);
  function follow(next: URL) {
    // A second click on the same notice must restore the model after manual paging.
    if (page === "models" && next.href === url.href && next.searchParams.has("model")) revisitModel(n => n + 1);
    return navigate(next);
  }
  const setup = useCustomerSetup(account, () => {
    const next = page === "keys" ? url : new URL(customerKeysPath, url);
    if (navigate(next)) setCreateFor(next);
  });
  const [usageOverview, setUsageOverview] = useState<string>();
  const [savedName, setSavedName] = useState<string | null>();
  const name = savedName === undefined ? account.displayName : savedName;
  const query = visibleUrl.searchParams;
  const profileSection = visiblePage === "profile" ? profileSectionAt(visibleUrl) : undefined;
  const title = t(visiblePage === "profile" ? "profile.title" : customerPages.find(p => p.id === visiblePage)!.name);
  const report = visiblePage === "usage" ? query.get("report") : null;
  const overviewUrl = isUuid(report) ? "/app/overview?" + new URLSearchParams(
    [...query].filter(([key]) => key === "report" || key === "hours" || key === "model"),
  ) : "/app/overview";
  const navItem = ({ id, name }: (typeof customerPages)[number]): HostedNavItem => ({
    id, name, href: id === "overview" && visiblePage === "usage" ? usageOverview ?? overviewUrl : `/app/${id}`,
    current: id === visiblePage ? "page" : undefined,
    busy: staging && id === page,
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
  const notices = account.paused && <p className="customer-workspace-maintenance" role="status">{t("customer.maintenance")}</p>;

  useSiteTitle(title);

  function pane(tab: CustomerPage, target: URL, visible: boolean) {
    const q = target.searchParams;
    const active = visible && target === url;
    const walletEntry = q.get("id");
    return <WorkspacePagePane key={target.pathname + target.search} visible={visible}
      onReady={!visible && sessionChecked ? reveal : undefined}>
      {tab === "usage" && <header className="page-heading customer-page-heading"><WorkspaceTitle>{t("nav.usage")}</WorkspaceTitle></header>}
      {tab !== "profile" && notices}
      {tab === "overview" && <CustomerOverview csrf={account.csrf} url={target} active={active} navigate={navigate} />}
      {tab === "keys" && <OwnKeys csrf={account.csrf} workspace={account.workspaceId} paused={account.paused}
        createRequested={active && sessionChecked && !failed && createFor === target}
        onCreateHandled={() => setCreateFor(undefined)} onKeysChanged={setup.refresh}
        apiEnabled={account.apiEnabled} onRefresh={onRefresh} />}
      {tab === "models" && <PublishedModels key={modelVisit} target={q.get("model")} active={active} />}
      {tab === "status" && <StatusPage />}
      {tab === "usage" && <OwnUsage csrf={account.csrf} url={target} active={active} support={support} onOverview={setUsageOverview}
        navigate={href => navigate(new URL(href, target))} />}
      {tab === "profile" && <CustomerProfile notices={notices}
        balance={walletEntry !== null ? <div className="billing-layout">
          <BalancePanel balance={account} />
          <OwnWalletReceipt id={walletEntry} refresh={refresh} />
        </div> : <OwnTopUps balance={account} csrf={account.csrf} workspace={account.workspaceId} onRefresh={onRefresh} />}
        referrals={<CustomerReferrals csrf={account.csrf} workspace={account.workspaceId} refresh={refresh} onRefresh={onRefresh} />}
        account={<CustomerAccountSettings name={name} fallbackName={account.emailName}
          setup={setup.setting}
          passwordResetUrl={account.passwordResetUrl} saveName={saveName}
          twoFactor={<CustomerTotp csrf={account.csrf} result={q.get("totp")} confirmation={q.get("totp_confirmation")}
            previewEnabled={methods.some(method => method.id === "email" && method.preview === true)} />}
          closure={support ? { url: support, workspace: account.workspaceId } : undefined}
          linkOptions={{ methods, csrf: account.csrf, paused: account.paused,
            result: q.get("login_link"), confirmation: q.get("link_confirmation") }}
          signOut={onSignOut} />}
      />}
    </WorkspacePagePane>;
  }

  return <HostedShell page={visiblePage} section={profileSection} serverWorkspace="customer" appearance={appearance} onNavigate={follow}
    navigation={customerMainPages.map(navItem)} accountNavigation={accountNavigation} setup={setup.sidebar}
    beforeLanguage={languageOpen => <>
      <BalanceShortcut balance={account.available} href={`${customerProfilePath}#balance`} />
      <CustomerInbox csrf={account.csrf} languageOpen={languageOpen} />
    </>}>
    {failed && <WorkspaceReadFailure message={t(failed)} retry={onRefresh} />}
    {pane(visiblePage, visibleUrl, true)}
    {staging && pane(page, url, false)}
  </HostedShell>;
}
