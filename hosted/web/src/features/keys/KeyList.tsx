import { useEffect, useRef, type ReactNode } from "react";
import type { KeyStatus } from "../../api/keys";
import { ArrowDown, ArrowUp, ArrowUpDown } from "../../components/Icons";
import { observeOutsideInteraction } from "../../components/observeOutsideInteraction";
import { OptionMenu } from "../../components/OptionMenu";
import { ResourceMenu, type ResourceAction } from "../../components/ResourceMenu";
import { useLocale } from "../../i18n/LocaleProvider";
import { useFormatters } from "../../i18n/format";
import type { MessageKey } from "../../i18n/types";

export type KeyIntent = "reissue" | "revoke";
export type SortField = "name" | "status" | "dailyLimit" | "expires" | "lastRequestAt";
export type KeySort = { field: SortField; direction: "ascending" | "descending" };
const sortLabels: Record<SortField, MessageKey> = {
  name: "common.name", status: "common.status", dailyLimit: "keys.dailyLimit",
  expires: "keys.expiration", lastRequestAt: "keys.lastRequest",
};
const columns = ["name", "status", "policy", "lastRequestAt", "actions"] as const;
const statusLabel: Record<KeyStatus, MessageKey> = {
  active: "status.active", paused: "keys.paused", expired: "account.expired", revoked: "status.revoked",
};

export interface KeyListRow {
  id: string; name: string; mask: string; status: KeyStatus;
  policy: ReactNode; lastRequestAt: number | null;
  actions: ResourceAction[]; detail?: ReactNode;
}
type Ordering = { sort: KeySort | null; change: (next: KeySort | null) => void };

function SortPicker({ ordering, policyOnly = false }: { ordering: Ordering; policyOnly?: boolean }) {
  const { t } = useLocale();
  const fields: SortField[] = policyOnly ? ["dailyLimit", "expires"] : Object.keys(sortLabels) as SortField[];
  const options = [
    { value: "original", label: t("keys.originalOrder"), shortLabel: t("keys.sort"), sort: null },
    ...fields.flatMap(field => (["ascending", "descending"] as const).map(direction => ({
      value: `${field}:${direction}`, sort: { field, direction },
      label: t(direction === "ascending" ? "keys.sortAscendingBy" : "keys.sortDescendingBy", { column: t(sortLabels[field]) }),
    }))),
  ];
  const label = t(policyOnly ? "keys.constraints" : "keys.sortKeys");
  const current = options.find(o => o.sort && o.sort.field === ordering.sort?.field && o.sort.direction === ordering.sort.direction);
  return <OptionMenu label={label} value={current?.value ?? "original"} options={policyOnly
    ? options.map(o => ({ ...o, shortLabel: label })) : options}
    onChange={value => ordering.change(options.find(o => o.value === value)?.sort ?? null)} />;
}

export function focusKey(id: string, action = false) {
  requestAnimationFrame(() => {
    const title = document.getElementById(`key-title-${id}`);
    const menu = action && title?.closest("tr")?.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');
    (menu || title)?.focus();
  });
}

export function KeyConfirmation({ name, kind, busy = false, onCancel, onConfirm }: {
  name: string; kind: KeyIntent; busy?: boolean; onCancel: (restore: boolean) => void; onConfirm: () => void;
}) {
  const { t } = useLocale();
  const panel = useRef<HTMLDivElement>(null);
  useEffect(() => { panel.current?.querySelector("button")?.focus(); }, []);
  useEffect(() => {
    if (busy) return;
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape") { event.preventDefault(); onCancel(true); }
    };
    const stopDismissal = observeOutsideInteraction(() => onCancel(false), [panel], { events: ["click"], capture: true });
    document.addEventListener("keydown", escape);
    return () => {
      stopDismissal();
      document.removeEventListener("keydown", escape);
    };
  }, [busy, onCancel]);
  return <div className="key-confirmation" ref={panel} role="group" aria-label={t("connections.actionsFor", { name })}>
    <button type="button" className="button" disabled={busy} onClick={() => onCancel(true)}>{t("common.cancel")}</button>
    <button type="button" className={`button key-confirm-action ${kind === "revoke" ? "danger-button" : "primary-button"}`}
      disabled={busy} onKeyDown={e => { if (e.repeat && ["Enter", " "].includes(e.key)) e.preventDefault(); }}
      onClick={e => { if (e.detail <= 1) onConfirm(); }}>{t(kind === "revoke" ? "keys.yesRevoke" : "keys.yesReissue")}</button>
  </div>;
}

export function KeyTimestamp({ at, showYear = false }: { at: number; showYear?: boolean }) {
  const { locale } = useLocale();
  const { formatTime } = useFormatters();
  const date = new Date(at), iso = date.toISOString(), full = `${formatTime(iso)} UTC`;
  return <time dateTime={iso} aria-label={full} data-relay-tooltip={full}>{date.toLocaleString(locale, {
    timeZone: "UTC", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit",
    ...(showYear || date.getUTCFullYear() !== new Date().getUTCFullYear() ? { year: "numeric" } : {}),
  })}</time>;
}

export function KeyList({ rows, policyKind = "expiration", ordering }: {
  rows: KeyListRow[]; policyKind?: "constraints" | "expiration"; ordering?: Ordering;
}) {
  const { t } = useLocale();
  const policyLabel = policyKind === "constraints" ? t("keys.constraints") : `${t("keys.expiration")} (UTC)`;
  const timeLabel = `${t("keys.lastRequest")} (UTC)`;
  return <div className="keys-list table-shell">
    {ordering && <div className="keys-mobile-sort"><SortPicker ordering={ordering} /></div>}
    <table className="keys-table" aria-label={t("nav.keys")}>
      <colgroup>{columns.map(c => <col key={c} className={`key-col-${c}`} />)}</colgroup>
      <thead><tr>{columns.map(c => {
        if (c === "actions") return <th key={c} scope="col"><span className="sr-only">{t("common.actions")}</span></th>;
        if (c === "policy") {
          const sort = ordering?.sort;
          return <th key={c} scope="col" className={ordering ? "key-policy-sort" : undefined}
            aria-sort={sort?.field === "expires" || sort?.field === "dailyLimit" ? sort.direction : undefined}
            aria-description={sort?.field === "expires" || sort?.field === "dailyLimit" ? t(sortLabels[sort.field]) : undefined}>
            {ordering ? <SortPicker ordering={ordering} policyOnly /> : policyLabel}
          </th>;
        }
        const direction = ordering?.sort?.field === c ? ordering.sort.direction : undefined;
        const label = c === "lastRequestAt" ? timeLabel : t(c === "name" ? "common.apiKey" : sortLabels[c]);
        const Icon = direction === "ascending" ? ArrowUp : direction === "descending" ? ArrowDown : ArrowUpDown;
        return <th key={c} scope="col" aria-sort={ordering ? direction ?? "none" : undefined}>
          {ordering ? <button className="key-sort" type="button" data-relay-tooltip-placement="top"
            data-relay-tooltip={t(direction === "ascending" ? "keys.sortDescending" : "keys.sortAscending")}
            onClick={() => ordering.change({ field: c, direction: direction === "ascending" ? "descending" : "ascending" })}>
            {label}<Icon aria-hidden="true" /></button> : label}</th>;
      })}</tr></thead>
      {rows.map(row => <tbody key={row.id}>
        <tr className="key-row" data-revoked={row.status === "revoked"} aria-labelledby={`key-title-${row.id}`}>
          <td className="key-identity">
            <h2 tabIndex={-1} id={`key-title-${row.id}`} data-relay-tooltip={row.name}>{row.name}</h2>
            <code className="key-token">{row.mask}</code>
          </td>
          <td className="key-status"><span className="status-badge" data-status={row.status} aria-live="polite">{t(statusLabel[row.status])}</span></td>
          <td className="key-policy-cell"><span className="key-cell-label">{policyLabel}</span><div className="key-policy">{row.policy}</div></td>
          <td className="key-last"><span className="key-cell-label">{timeLabel}</span>
            {row.lastRequestAt !== null ? <KeyTimestamp at={row.lastRequestAt} /> :
              <span className="key-inherited" data-relay-tooltip={t("keys.noRecordedRequest")}><span aria-hidden="true">—</span><span className="sr-only">{t("keys.noRecordedRequest")}</span></span>}
          </td>
          <td className="key-actions-cell">{row.actions.length > 0 && <ResourceMenu name={row.name} actions={row.actions} />}</td>
        </tr>
        {row.detail && <tr className="key-editor-row"><td colSpan={columns.length}>{row.detail}</td></tr>}
      </tbody>)}
    </table>
  </div>;
}
