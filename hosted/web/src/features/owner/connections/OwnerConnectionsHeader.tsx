import { type ReactNode, type RefObject } from "react";
import { LogIn, Upload } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import type { OwnerConnectionsTab } from "@/features/app/routes";
import { ConnectionRefreshButton, type ConnectionRefresh } from "./ConnectionControls";
import { OwnerSectionHeader } from "../components/OwnerSectionHeader";
import { ResourceAddButton } from "./ResourceAddButton";
import "./owner-connections.css";

type ConnectionTabs<T extends OwnerConnectionsTab> = readonly [
  readonly [T, MessageKey], ...(readonly [T, MessageKey])[],
];

export function ownerConnectionsTabAt<T extends OwnerConnectionsTab>(search: string, tabs: ConnectionTabs<T>, fallback: T = tabs[0][0]): T {
  const raw = new URLSearchParams(search).get("tab");
  return tabs.find(([id]) => id === raw)?.[0] ?? fallback;
}

export function ownerConnectionsTabUrl<T extends OwnerConnectionsTab>(current: URL, tab: T, tabs: ConnectionTabs<T>, fallback: T = tabs[0][0]): URL {
  if (tab === ownerConnectionsTabAt(current.search, tabs, fallback)) return current;
  const url = new URL(current);
  if (tab === fallback) url.searchParams.delete("tab");
  else url.searchParams.set("tab", tab);
  return url;
}

export function OwnerConnectionsHeader<T extends OwnerConnectionsTab>({ tabs, tab, select, accountActions, apiActions, openProxyImport, automationActions }: {
  tabs: ConnectionTabs<T>; tab: T; select: (tab: T) => void;
  accountActions?: { importAccounts?: () => void; signIn?: () => void };
  apiActions?: ReactNode;
  openProxyImport: (() => void) | undefined;
  automationActions?: { add: () => void; addButton: RefObject<HTMLButtonElement | null>; refresh?: ConnectionRefresh };
}) {
  const { t } = useLocale();
  const actions = {
    accounts: accountActions && <>
      {accountActions.importAccounts && <ResourceAddButton variant={accountActions.signIn ? "secondary" : "primary"} label={t("connections.import")} icon={<Upload aria-hidden="true" />}
        onClick={accountActions.importAccounts} />}
      {accountActions.signIn && <ResourceAddButton variant="primary" label={t("connections.signIn")} icon={<LogIn aria-hidden="true" />}
        onClick={accountActions.signIn} />}
    </>,
    api: apiActions,
    proxies: openProxyImport && <ResourceAddButton variant="primary" icon={<Upload aria-hidden="true" />}
      label={t("ownerProxies.import")} onClick={openProxyImport} />,
    automations: automationActions && <>
      {automationActions.refresh && <ConnectionRefreshButton refresh={automationActions.refresh} />}
      <ResourceAddButton ref={automationActions.addButton} variant="primary" label={t("common.add")} onClick={automationActions.add} />
    </>,
    trash: undefined,
  };
  return <OwnerSectionHeader title="nav.connections" group="connections.connectionType"
    tabs={tabs} tab={tab} select={select} wrapControls action={actions[tab]} />;
}
