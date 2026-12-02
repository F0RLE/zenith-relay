import { useState } from "react";
import { useTranslation } from "react-i18next";
import { AccountPlanBadge } from "../../../components/Ui";
import { accountRouteNames } from "../../../accountRoutes";
import { importGroups, isImportable, type ImportRow } from "./transferModel";
import { SelectionBar, SelectionCheck, TransferSearch } from "./TransferControls";

type CheckRows = {
  checked: ReadonlySet<string>;
  busy: boolean;
  onChange: (ids: string[], enabled: boolean) => void;
};

const methodName = (row: ImportRow) =>
  row.oauthClientKind ? accountRouteNames[row.oauthClientKind] : row.authMode === "api_key" ? row.sourceName : "";
const available = (rows: readonly ImportRow[]) => rows.filter(isImportable).map((row) => row.itemId);

export function ImportContents({ rows, ...controls }: CheckRows & { rows: ImportRow[] }) {
  const { t } = useTranslation();
  const [search, setSearch] = useState("");
  const query = search.trim().toLocaleLowerCase();
  const groups = importGroups(rows);
  const visible = groups.filter(({ methods }) => !query || methods.some((row) =>
    [row.label, row.identity, methodName(row)].some((value) => value.toLocaleLowerCase().includes(query))));
  const visibleIds = available(visible.flatMap(({ methods }) => methods));
  return <section className="transfer-contents" aria-label={t("accounts.importReady")}>
    <SelectionBar title={t("accounts.importReady")} selected={controls.checked} ids={available(rows)} visibleIds={visibleIds}
      search={(rows.length > 6 || !!search) && <TransferSearch value={search} onChange={setSearch} />}
      label={t(query ? "accounts.selectVisibleConnections" : "accounts.selectAllImport")} disabled={controls.busy}
      onChange={(on) => controls.onChange(visibleIds, on)} />
    <ul className="transfer-list import-account-list">
      {visible.map(({ key, account, methods }) => {
        if (methods.length === 1) {
          return <li key={key}><ImportConnection row={account} {...controls} /></li>;
        }
        const ids = available(methods);
        return <li key={key} className="transfer-import-group">
          <div role="group" aria-label={account.label}>
            <label className="transfer-import-group-heading">
              <SelectionCheck label={t("accounts.selectImportRow", { name: account.label })}
                ids={ids} selected={controls.checked} disabled={controls.busy} onChange={(on) => controls.onChange(ids, on)} />
              <strong className="transfer-account-label">{account.label}</strong>
              {account.plan && <AccountPlanBadge planType={account.plan} unknown={t("common.unknown")} />}
            </label>
            <div className="transfer-import-methods">
              {methods.map((row) => <ImportConnection key={row.itemId} row={row} methodOnly {...controls} />)}
            </div>
          </div>
        </li>;
      })}
      {!visible.length && <li className="transfer-empty">{t(query ? "accounts.transferNoMatch" : "accounts.noImportRecords")}</li>}
    </ul>
  </section>;
}

function ImportConnection({ row, methodOnly = false, checked, busy, onChange }: CheckRows & { row: ImportRow; methodOnly?: boolean }) {
  const { t } = useTranslation();
  const selectable = isImportable(row);
  const method = methodName(row);
  const title = methodOnly ? method || row.label : row.label;
  const status = row.restoreNotes ? "notes"
    : row.oauthClientKind === "siwc" && !row.existing && selectable ? "needs_sign_in"
    : row.status;
  const note = row.error ? t(`accounts.importIssues.${row.error.code}`, { defaultValue: t("accounts.importIssue", { code: row.error.code }) })
    : row.warnings.map(({ code }) => t(`accounts.importWarnings.${code}`, { defaultValue: code })).join("; ");
  return <label className="transfer-import-row" data-method={methodOnly || undefined} data-blocked={!selectable || undefined}>
    <input type="checkbox" aria-label={t("accounts.selectImportRow", { name: title })}
      checked={selectable && checked.has(row.itemId)} disabled={busy || !selectable}
      onChange={(event) => onChange([row.itemId], event.target.checked)} />
    <span className="transfer-record">
      <span className="transfer-record-title">
        <strong>{title}</strong>
        {row.bundleRoute?.selected && <small className="transfer-row-preferred">{t("accounts.importPreferredMethod")}</small>}
      </span>
      {!methodOnly && <span className="transfer-record-meta">
        {method && <span>{method}</span>}
        {row.identity && row.identity !== row.label && row.identity !== "unknown" && <span>{row.identity}</span>}
        {row.plan && <AccountPlanBadge planType={row.plan} unknown={t("common.unknown")} />}
      </span>}
      {row.bundleProxyEndpoint && !row.existing && <small>{t("accounts.importProxyEndpoint", { endpoint: row.bundleProxyEndpoint })}</small>}
      {note && <small>{note}</small>}
    </span>
    {status !== "ready" && <small className="transfer-row-state" data-status={status}>
      {t(`accounts.importStatus.${status}`, { defaultValue: status })}
    </small>}
  </label>;
}
