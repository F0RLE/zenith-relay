import { useTranslation } from "react-i18next";
import { AccountExportSelection, type ExportAccountGroup } from "@shared/accounts/transfer/AccountExportWorkspace";
import { accountRouteNames } from "@/features/relay/accountRoutes";
import type { ExportGroup } from "./transferModel";

export function ExportContents({ groups, checked, busy, onChange }: {
  groups: ExportGroup[]; checked: ReadonlySet<string>; busy: boolean;
  onChange: (ids: readonly string[], enabled: boolean) => void;
}) {
  const { t } = useTranslation();
  const items = groups.map(({ account, connections, ordinals }): ExportAccountGroup => {
    const methods = connections.map(connection => {
      const kind = connection.oauthClientKind ? accountRouteNames[connection.oauthClientKind] : t("common.unknown");
      const ordinal = ordinals.get(connection.id);
      const label = ordinal ? `${kind} ${ordinal}` : kind;
      const hint = !connection.secretAvailable ? t("accounts.credentialsUnavailable")
        : ordinal ? [label, !connection.routeInactive && t("accounts.currentMethod"), connection.label !== account.label && connection.label]
          .filter(Boolean).join(", ") : undefined;
      return { id: connection.id, label, hint, selectable: connection.secretAvailable };
    });
    const only = methods.length === 1 ? methods[0] : undefined;
    return { id: account.id, label: account.label, methods,
      selectLabel: only?.label ?? t("accounts.select", { name: account.label }) };
  });
  return <AccountExportSelection groups={items} selected={checked} disabled={busy} onChange={onChange}
    labels={{
      region: t("accounts.exportMethods"), heading: t("accounts.transferContents"),
      selectAll: t("accounts.selectAllConnections"), empty: t("accounts.noExportAccounts"),
      count: (selected, total) => items.some(group => group.methods.length > 1)
        ? t("accounts.exportCardCount", {
          cards: items.filter(group => group.methods.some(method => method.selectable && checked.has(method.id))).length,
          selected, total,
        })
        : t("accounts.importReadyHint", { selected, total }),
    }} />;
}
