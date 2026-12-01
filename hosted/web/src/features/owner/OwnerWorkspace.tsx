import { useState } from "react";
import type { HostedSnapshot } from "../app/data";
import type { OwnerPage, OwnerPoolTab } from "../app/routes";
import { ownerPages } from "../app/routes";
import { OwnerReports, type OwnerReportReads } from "./OwnerReports";
import { ConnectionsPage, PoolPage } from "./OwnerResources";
import { OwnerNotificationsPage } from "./OwnerNotificationsPage";
import { OwnerProfile } from "./OwnerProfile";
import { updateConnections } from "./model";
import type { ConnectionAction } from "./model";
import type { OwnerCatalogSettings } from "./modelRules";
import { useLocale } from "../../i18n/LocaleProvider";
import "./owner-workspace.css";

export function OwnerWorkspace({ page, poolTab, onPoolTabChange, snapshot, catalogSettings, onCatalogSettingsChange, signOut, reports, navigate }: {
  page: OwnerPage; poolTab: OwnerPoolTab; onPoolTabChange: (tab: OwnerPoolTab) => void;
  snapshot?: HostedSnapshot; catalogSettings: OwnerCatalogSettings; onCatalogSettingsChange: (settings: OwnerCatalogSettings) => void;
  signOut: () => Promise<void>;
  reports?: OwnerReportReads | undefined;
  navigate: (url: URL) => void;
}) {
  const { t } = useLocale();
  const [resources, setResources] = useState(() => ({ connections: snapshot?.owner.connections ?? [], events: snapshot?.owner.events ?? [] }));
  const { connections } = resources;
  const [proxies, setProxies] = useState(() => snapshot?.owner.proxies ?? []);
  function change(action: ConnectionAction) {
    if (!snapshot) return;
    setResources(current => {
      const next = updateConnections(current.connections, action, Date.parse(snapshot.asOf));
      if (next === current.connections) return current;
      const names: Record<ConnectionAction["type"], string> = { add: "Connection added", selectPreviewMethod: "Sign-in method changed", savePreviewQuotaLimit: "Quota limit updated", addMembers: "Pool members added", saveSource: "API source configured", saveSourceModels: "API source models updated", saveMember: "Pool member configured", pool: "Pool membership changed", pause: "Availability changed", trash: "Moved to trash", restore: "Restored outside pool", purge: "Connections deleted", move: "Order changed" };
      const target = action.type === "add" ? action.connection.name : action.type === "saveSource" ? action.configuration.name
        : "ids" in action ? current.connections.filter(item => action.ids.includes(item.id)
          && (action.type === "purge" ? item.trashed : !item.inPool && !item.trashed)).map(item => item.name).join(", ")
        : current.connections.find(item => item.id === action.id)?.name ?? "Connection";
      return { connections: next, events: [{ id: crypto.randomUUID(), at: snapshot.asOf, action: names[action.type], target }, ...current.events] };
    });
  }
  const title = t(ownerPages.find(item => item.id === page)?.name ?? "owner.manageHosted");
  const profile = page === "profile" ? <OwnerProfile signOut={signOut} /> : null;
  if (!snapshot) return profile ?? <><header className="page-heading"><h1>{title}</h1></header><div className="hosted-empty"><h2>{t("shell.hostedApiIsNotConnected")}</h2><p>{t("owner.unavailable")}</p></div></>;
  return <>
    {reports && (page === "overview" || page === "usage" || page === "request")
      && <OwnerReports page={page} reads={reports} navigate={navigate} customerCases={false} />}
    <div className="owner-connections-preview" hidden={page !== "connections"}><ConnectionsPage connections={connections} models={snapshot.models} change={change} active={page === "connections"} asOf={snapshot.asOf} proxies={proxies} onProxiesChange={setProxies} /></div>
    <div hidden={page !== "pools"}><PoolPage connections={connections} models={snapshot.models} change={change}
      active={page === "pools"} asOf={snapshot.asOf} poolActivity={snapshot.owner.poolActivity}
      tab={poolTab} onTabChange={onPoolTabChange} catalogSettings={catalogSettings} onCatalogSettingsChange={onCatalogSettingsChange} /></div>
    <div hidden={page !== "notifications"}><OwnerNotificationsPage /></div>
    {profile}
  </>;
}
