import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { AccountPlanBadge } from "@/features/relay/components/Ui";
import { accountRouteNames } from "@/features/relay/accountRoutes";
import { importGroups, isImportable, type ImportRow } from "./transferModel";
import { SelectionCheck, SelectionControl, TransferSearch } from "./TransferControls";

type CheckRows = {
  checked: ReadonlySet<string>;
  busy: boolean;
  onChange: (ids: string[], enabled: boolean) => void;
};

const methodName = (row: ImportRow) =>
  row.oauthClientKind ? accountRouteNames[row.oauthClientKind] : row.authMode === "api_key" ? row.sourceName : "";
const available = (rows: readonly ImportRow[]) => rows.filter(isImportable).map((row) => row.itemId);
const importStatus = (row: ImportRow) => row.restoreNotes ? "notes"
  : row.oauthClientKind === "siwc" && !row.existing && isImportable(row) ? "needs_sign_in"
  : row.status === "ready" && !isImportable(row) ? "warning" : row.status;

export function ImportContents({ rows, ...controls }: CheckRows & { rows: ImportRow[] }) {
  const { t } = useTranslation();
  const [search, setSearch] = useState("");
  const query = search.trim().toLocaleLowerCase();
  const groups = importGroups(rows);
  const visible = groups.filter(({ methods }) => !query || methods.some((row) =>
    [row.label, row.identity, methodName(row)].some((value) => value.toLocaleLowerCase().includes(query))));
  const visibleIds = available(visible.flatMap(({ methods }) => methods));
  const bulk = groups.length > 2 && rows.some(isImportable);
  const selectLabel = t(query ? "accounts.selectVisibleConnections" : "accounts.selectAllImport");
  return <section className="transfer-contents" aria-label={t("accounts.importReady")}>
    {(bulk || rows.length > 6) && <div className="transfer-list-heading">
      {bulk && <label className="transfer-select-all">
        <SelectionCheck label={selectLabel} ids={visibleIds} selected={controls.checked} disabled={controls.busy}
          onChange={(on) => controls.onChange(visibleIds, on)} />
        {selectLabel}
      </label>}
      {rows.length > 6 && <TransferSearch value={search} onChange={setSearch} />}
    </div>}
    <ul className="transfer-list import-account-list">
      {visible.map(({ key, account, methods }) => {
        if (methods.length === 1) {
          return <li key={key}><ImportConnection row={account} {...controls} /></li>;
        }
        const ids = available(methods);
        const name = account.label || t("accounts.importUnknownAccount");
        return <li key={key} className="transfer-import-group">
          <div role="group" aria-label={name}>
            <label className="transfer-import-group-heading">
              <SelectionCheck label={t("accounts.selectImportRow", { name })}
                ids={ids} selected={controls.checked} disabled={controls.busy} onChange={(on) => controls.onChange(ids, on)} />
              <strong className="transfer-account-label">{name}</strong>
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
  const details = useId();
  const selectable = isImportable(row);
  const selected = selectable && checked.has(row.itemId);
  const method = methodName(row);
  const title = (methodOnly && method) || row.label || t("accounts.importUnknownAccount");
  const status = importStatus(row);
  const note = row.error ? t(`accounts.importIssues.${row.error.code}`, { defaultValue: t("accounts.importIssue") })
    : row.warnings.map(({ code }) => t(`accounts.importWarnings.${code}`, { defaultValue: t("accounts.importWarning") })).join("; ");
  return <label className="transfer-import-row" data-method={methodOnly || undefined} data-blocked={!selectable || undefined}>
    <SelectionControl as="span" label={t("accounts.selectImportRow", { name: title })}
      describedBy={status === "ready" ? details : `${details}-status ${details}`}
      checked={selected} disabled={busy || !selectable}
      onChange={(on) => onChange([row.itemId], on)} />
    <span className="transfer-record">
      <span className="transfer-record-title">
        <strong>{title}</strong>
        {status !== "ready" && <small id={`${details}-status`} className="transfer-row-state" data-status={status}>
          {t(`accounts.importStatus.${status}`, { defaultValue: t("accounts.importStatus.warning") })}
        </small>}
      </span>
      <span id={details} className="transfer-record-meta">
        {methodOnly && row.bundleRoute?.selected && <span>{t("accounts.importPreferredMethod")}</span>}
        {!methodOnly && method && <span>{method}</span>}
        {!methodOnly && row.identity && row.identity !== row.label && row.identity !== "unknown" && <span>{row.identity}</span>}
        {!methodOnly && row.plan && <AccountPlanBadge planType={row.plan} unknown={t("common.unknown")} />}
        {note && <small>{note}</small>}
      </span>
    </span>
  </label>;
}
