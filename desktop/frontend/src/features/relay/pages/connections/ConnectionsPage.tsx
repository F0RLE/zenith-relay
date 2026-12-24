import { useCallback, useEffect, useState } from "react";
import { ChevronDown, LogIn, Plus, Upload } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { FailureNotice } from "@shared/ui/FailureNotice";
import type { AccountSummary, SourceSummary, WakeTask } from "@/features/relay/api/types";
import { Button, PageHeader, Tabs } from "@/features/relay/components/Ui";
import { useAccountSignIn } from "@/features/relay/hooks/useAccountSignIn";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { useSetupTarget, type SetupTarget } from "@/features/relay/shell/setupNavigation";
import { AccountProxyDialog, BulkProxyDialog, ProxyImportDialog, ProxyStorageView } from "./proxies/ProxyDialogs";
import { connectionInitialView, connectionViews, type ConnectionView } from "./connectionViewState";
import { AccountsTable } from "./AccountsTable";
import { AccountTrashView } from "./AccountTrashView";
import { SourceDialog } from "@/features/relay/components/sources/SourceDialog";
import { AccountExportDialog } from "./AccountExportDialog";
import { AutomationDialog, AutomationsList } from "./automations/AutomationsView";
import { SourcesList } from "./SourcesList";
import { useProxyChecks } from "./proxies/useProxyChecks";
type DialogKind = "source" | "automation" | "accountProxy" | "bulkProxies" | "proxyImport" | null;
const CONNECTIONS_VIEW_REQUEST = "relay.connections.requestedView";
const primaryLabels = {
  accounts: "accounts.signIn",
  sources: "sources.add",
  proxies: "proxies.import",
  automations: "automations.add",
} as const;

export function ConnectionsPage({ onImport, setupTarget }: { onImport: (anchor: HTMLElement) => void; setupTarget: SetupTarget | undefined }) {
  const { t } = useTranslation();
  const { mode, runtime, busy } = useRelayState();
  const [view, setView] = useState<ConnectionView>(() => connectionInitialView(
    "accounts",
    sessionStorage.getItem(CONNECTIONS_VIEW_REQUEST),
  ));
  const [dialog, setDialog] = useState<DialogKind>(null);
  const [query, setQuery] = useState("");
  const [editingSource, setEditingSource] = useState<SourceSummary | null>(null);
  const [editingAutomation, setEditingAutomation] = useState<WakeTask | null>(null);
  const [proxyAccount, setProxyAccount] = useState<AccountSummary | null>(null);
  const [bulkProxyAccountIds, setBulkProxyAccountIds] = useState<string[]>([]);
  const [exportRequest, setExportRequest] = useState<{ accountIds: string[]; anchor: HTMLElement } | null>(null);
  const openExport = useCallback((accountIds: string[], anchor: HTMLElement) => {
    setExportRequest(previous => previous?.anchor === anchor ? null : { accountIds, anchor });
  }, []);
  const openAccountProxy = useCallback((account: AccountSummary) => {
    setProxyAccount(account);
    setDialog("accountProxy");
  }, []);
  const [proxyRevision, setProxyRevision] = useState(0);
  const proxyChecks = useProxyChecks(mode);
  const signIn = useAccountSignIn();
  const startOAuth = () => signIn.start(setupTarget?.action === "connection" && !runtime?.accounts.length
    && signIn.methods.includes("siwc") ? "siwc" : undefined);
  const availableViews = connectionViews();

  useEffect(() => {
    const requested = sessionStorage.getItem(CONNECTIONS_VIEW_REQUEST);
    setView((previousView) => connectionInitialView(previousView, requested));
    setDialog(null);
    setEditingSource(null);
    setEditingAutomation(null);
    setProxyAccount(null);
    setBulkProxyAccountIds([]);
    setExportRequest(null);
  }, [mode]);

  useEffect(() => setQuery(""), [mode, view]);
  useSetupTarget(setupTarget, () => {
    const tab = setupTarget?.action === "review-source" || (setupTarget?.action === "connection" && view === "sources")
      ? "sources" : "accounts";
    if (view === tab) return true;
    setView(tab);
    return false;
  });

  const tabLabels: Record<ConnectionView, string> = {
    accounts: t("connections.accounts"),
    sources: t("connections.sources"),
    proxies: t("proxies.storage"),
    automations: t("connections.automations"),
    trash: t("trash.title"),
  };
  const tabs = availableViews.map((viewId) => ({ id: viewId, label: tabLabels[viewId] }));

  const primaryAction = () => {
    if (view === "accounts") {
      startOAuth();
      return;
    }
    if (view === "proxies") {
      setDialog("proxyImport");
      return;
    }
    if (view === "sources") {
      setEditingSource(null);
      setDialog("source");
      return;
    }
    if (view === "automations") {
      setEditingAutomation(null);
      setDialog("automation");
    }
  };

  return (
    <section className="relay-page relay-workspace-page" data-view={view}>
      <PageHeader
        title={t("nav.connections")}
        controls={<Tabs value={view} items={tabs} onChange={(nextView) => { if (nextView === "sources") sessionStorage.setItem(CONNECTIONS_VIEW_REQUEST, nextView); else sessionStorage.removeItem(CONNECTIONS_VIEW_REQUEST); setView(nextView as ConnectionView); }} label={t("connections.views")} />}
        actions={view === "trash" ? undefined :
          <>
            {view === "accounts" ? (
              <Button className="transfer-trigger" variant="secondary" icon={<Upload aria-hidden />} aria-haspopup="menu"
                onClick={event => onImport(event.currentTarget)}>
                {t("connections.import")}<ChevronDown aria-hidden />
              </Button>
            ) : null}
            <Button
              data-action="connection"
              variant="primary"
              icon={view === "accounts"
                ? <LogIn aria-hidden />
                : view === "proxies"
                  ? <Upload aria-hidden />
                  : <Plus aria-hidden />}
              busy={view === "accounts" && busy === "oauth-start"}
              disabled={view === "sources" && Boolean(busy) || view === "accounts" && !signIn.methods.length}
              aria-haspopup={view === "sources" ? "dialog" : undefined}
              onClick={primaryAction}
            >
              {t(primaryLabels[view])}
            </Button>
          </>
        }
      />
      {view === "accounts" && runtime && !signIn.methods.length && <FailureNotice message={t("accounts.noSignInMethod")} />}
      {view === "sources" ? <SourcesList query={query} onQuery={setQuery}
        onEdit={(source) => { setEditingSource(source); setDialog("source"); }} /> : null}
      {view === "accounts" ? (
        <AccountsTable
          query={query}
          onQuery={setQuery}
          onImport={onImport}
          onSignIn={startOAuth}
          onProxy={openAccountProxy}
          onBulkProxies={(accountIds) => { setBulkProxyAccountIds(accountIds); setDialog("bulkProxies"); }}
          onExport={openExport}
        />
      ) : null}
      {view === "trash" ? <AccountTrashView /> : null}
      {view === "proxies" ? <ProxyStorageView revision={proxyRevision} diagnostics={proxyChecks} /> : null}
      {view === "automations" ? <AutomationsList onEdit={(task) => { setEditingAutomation(task); setDialog("automation"); }} /> : null}

      {dialog === "source" ? <SourceDialog source={editingSource} onClose={() => { setDialog(null); setEditingSource(null); }} /> : null}
      {dialog === "automation" ? <AutomationDialog task={editingAutomation} onClose={() => { setDialog(null); setEditingAutomation(null); }} /> : null}
      {dialog === "accountProxy" && proxyAccount ? <AccountProxyDialog key={proxyAccount.id} account={proxyAccount} onClose={() => { setDialog(null); setProxyAccount(null); }} /> : null}
      {dialog === "bulkProxies" ? <BulkProxyDialog accountIds={bulkProxyAccountIds} onClose={() => setDialog(null)} /> : null}
      {dialog === "proxyImport" ? <ProxyImportDialog diagnostics={proxyChecks} onImported={() => setProxyRevision((revision) => revision + 1)} onClose={() => setDialog(null)} /> : null}
      {exportRequest && <AccountExportDialog {...exportRequest} onClose={() => setExportRequest(null)} />}
      {busy ? <span className="sr-only" aria-live="polite">{t("common.working")}</span> : null}
    </section>
  );
}
