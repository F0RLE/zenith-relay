import { useState } from "react";
import { useTranslation } from "react-i18next";
import { accountRouteNames } from "../../../accountRoutes";
import { SelectionBar, SelectionCheck, TransferSearch } from "./TransferControls";
import type { ExportGroup } from "./transferModel";

export function ExportContents({ groups, checked, busy, onChange }: {
  groups: ExportGroup[]; checked: ReadonlySet<string>; busy: boolean;
  onChange: (ids: string[], enabled: boolean) => void;
}) {
  const { t } = useTranslation();
  const [search, setSearch] = useState("");
  const query = search.trim().toLocaleLowerCase();
  const visible = groups.filter(({ account }) => !query || account.label.toLocaleLowerCase().includes(query));
  const available = (items: ExportGroup[]) => items.flatMap(({ connections }) => connections.filter((c) => c.secretAvailable).map((c) => c.id));
  const visibleIds = available(visible);
  return <section className="transfer-contents" aria-label={t("accounts.exportMethods")}>
    <SelectionBar title={t("accounts.transferContents")} selected={checked} ids={available(groups)} visibleIds={visibleIds}
      search={(groups.length > 6 || !!search) && <TransferSearch value={search} onChange={setSearch} />}
      label={t(query ? "accounts.selectVisibleConnections" : "accounts.selectAllConnections")} disabled={busy} onChange={(on) => onChange(visibleIds, on)} />
    <ul className="transfer-list export-entries">
      {visible.map((group) => <ExportRow key={group.account.id} {...{ group, checked, busy, onChange }} />)}
      {!visible.length ? <li className="transfer-empty">{t(query ? "accounts.transferNoMatch" : "accounts.noExportAccounts")}</li> : null}
    </ul>
  </section>;
}

function ExportRow({ group: { account, connections, ordinals }, checked, busy, onChange }: {
  group: ExportGroup; checked: ReadonlySet<string>; busy: boolean; onChange: (ids: string[], enabled: boolean) => void;
}) {
  const { t } = useTranslation();
  const title = <strong className="transfer-account-label">{account.label}</strong>;
  const methodName = (kind: typeof account.oauthClientKind) => kind ? accountRouteNames[kind] : t("common.unknown");
  const only = connections.length === 1 ? connections[0] : undefined;
  if (only) {
    const name = methodName(only.oauthClientKind);
    return <li><div role="group" aria-label={account.label}>
      <label className="transfer-account-single" data-relay-tooltip={only.secretAvailable ? undefined : t("accounts.credentialsUnavailable")}
        tabIndex={only.secretAvailable ? undefined : 0}>
        <input type="checkbox" aria-label={name} checked={only.secretAvailable && checked.has(only.id)}
          disabled={busy || !only.secretAvailable} onChange={(event) => onChange([only.id], event.target.checked)} />
        {title}<span className="transfer-single-method">{name}</span>
      </label>
    </div></li>;
  }
  const ids = connections.filter((c) => c.secretAvailable).map((c) => c.id);
  return <li className="transfer-export-row">
    <label className="transfer-account-group">
      <SelectionCheck label={t("accounts.select", { name: account.label })} selected={checked} ids={ids} disabled={busy}
        onChange={(on) => onChange(ids, on)} />{title}
    </label>
    <div className="transfer-methods" role="group" aria-label={account.label}>
      {connections.map((connection) => {
        const kind = methodName(connection.oauthClientKind);
        const ordinal = ordinals.get(connection.id);
        const name = ordinal ? `${kind} ${ordinal}` : kind;
        const hint = !connection.secretAvailable ? t("accounts.credentialsUnavailable")
          : ordinal ? [name, !connection.routeInactive && t("accounts.currentMethod"), connection.label !== account.label && connection.label]
            .filter(Boolean).join(", ") : undefined;
        return <label className="transfer-method" key={connection.id} data-relay-tooltip={hint} tabIndex={connection.secretAvailable ? undefined : 0}>
          <input type="checkbox" aria-label={name} checked={connection.secretAvailable && checked.has(connection.id)}
            disabled={busy || !connection.secretAvailable} onChange={(event) => onChange([connection.id], event.target.checked)} />
          <span>{name}</span>
        </label>;
      })}
    </div>
  </li>;
}
