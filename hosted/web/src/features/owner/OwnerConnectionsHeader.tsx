import { useEffect, useState, type ReactNode } from "react";
import { LogIn, Upload } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import { ownerConnectionsTabs, type OwnerConnectionsTab } from "../app/routes";
import { OwnerSectionHeader } from "./OwnerSectionHeader";
import "./owner-connections.css";

export function ownerConnectionsTabAt(search: string): OwnerConnectionsTab {
  const raw = new URLSearchParams(search).get("tab");
  return ownerConnectionsTabs.find(([id]) => id === raw)?.[0] ?? "accounts";
}

export function ownerConnectionsTabUrl(current: URL, tab: OwnerConnectionsTab): URL {
  if (tab === ownerConnectionsTabAt(current.search)) return current;
  const url = new URL(current);
  if (tab === "accounts") url.searchParams.delete("tab");
  else url.searchParams.set("tab", tab);
  return url;
}

export function useOwnerConnectionsTab(active = true) {
  const [tab, setTab] = useState(() => ownerConnectionsTabAt(location.search));
  useEffect(() => {
    if (!active) return;
    const read = () => setTab(ownerConnectionsTabAt(location.search));
    read();
    window.addEventListener("popstate", read);
    return () => window.removeEventListener("popstate", read);
  }, [active]);
  function select(next: OwnerConnectionsTab) {
    const url = new URL(location.href);
    const target = ownerConnectionsTabUrl(url, next);
    if (target.href !== url.href) history.pushState(history.state, "", target);
    setTab(next);
  }
  return [tab, select] as const;
}

export function OwnerConnectionsHeader({ tab, select, action, accountActions, apiActions }: {
  tab: OwnerConnectionsTab; select: (tab: OwnerConnectionsTab) => void; action?: ReactNode;
  accountActions: { openImport: () => void; openSignIn: () => void } | { unavailable: string; inspect: () => void };
  apiActions?: ReactNode;
}) {
  const { t } = useLocale();
  const available = "openImport" in accountActions;
  const dialog = available ? "dialog" : undefined;
  const description = available ? undefined : accountActions.unavailable;
  return <OwnerSectionHeader title="nav.connections" group="connections.connectionType"
    tabs={ownerConnectionsTabs} tab={tab} select={select} action={action} wrapControls
    headingActions={tab === "accounts" ? <>
      <button className="relay-button" type="button" aria-haspopup="dialog"
        onClick={available ? accountActions.openImport : accountActions.inspect}><Upload />{t(available ? "connections.import" : "connections.inspectFile")}</button>
      <button className="relay-button primary" type="button" aria-haspopup={dialog} aria-describedby={description}
        disabled={!available} onClick={available ? accountActions.openSignIn : undefined}><LogIn />{t("connections.signIn")}</button>
    </> : tab === "api" ? apiActions : undefined} />;
}
