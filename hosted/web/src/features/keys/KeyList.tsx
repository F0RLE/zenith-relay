import { useEffect, useId, useRef, type ReactNode } from "react";
import type { KeyStatus, OwnKey } from "@/api/customer/keys";
import { observeOutsideInteraction } from "@/components/observeOutsideInteraction";
import { ResourceMenu, type ResourceAction } from "@/components/ResourceMenu";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { ChevronDown } from "@/components/Icons";

export type KeyIntent = "reissue" | "revoke";
const columns = ["name", "models", "last", "expires", "actions"] as const;
const statusLabel: Record<Exclude<KeyStatus, "active">, MessageKey> = {
  paused: "keys.paused", expired: "account.expired", revoked: "status.revoked",
};

export interface KeyListRow {
  key: OwnKey; disabled: boolean;
  editModels: (() => void) | undefined; editBudget: (() => void) | undefined;
  actions: ResourceAction[]; detail?: ReactNode;
}

export function focusKey(id: string, action = false) {
  requestAnimationFrame(() => {
    const title = document.getElementById(`key-title-${id}`);
    const menu = action && title?.closest("tr, .key-detail")?.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');
    (menu || title?.closest("button") || title)?.focus();
  });
}

export function KeyConfirmation({ source, kind, busy = false, onCancel, onConfirm }: {
  source: OwnKey; kind: KeyIntent; busy?: boolean; onCancel: (restore: boolean) => void; onConfirm: () => void;
}) {
  const { t } = useLocale();
  const hint = useId();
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
  return <div className="key-confirmation" ref={panel} role="group" aria-label={t("connections.actionsFor", { name: source.name })}>
    {kind === "reissue" && <p id={hint} className="key-note">
      {t(source.status === "paused" ? "keys.reissuePaused" : "keys.reissueActive")}
    </p>}
    <div className="key-editor-actions">
      <button type="button" className="button quiet-button" disabled={busy} onClick={() => onCancel(true)}>{t("common.cancel")}</button>
      <button type="button" className={`button ${kind === "revoke" ? "danger-button" : "primary-button"}`}
        aria-describedby={kind === "reissue" ? hint : undefined} disabled={busy}
        onKeyDown={e => { if (e.repeat && ["Enter", " "].includes(e.key)) e.preventDefault(); }}
        onClick={e => { if (e.detail <= 1) onConfirm(); }}>{t(kind === "revoke" ? "keys.yesDelete" : "keys.reissue")}</button>
    </div>
  </div>;
}

export function KeyTimestamp({ at, expiry = false }: { at: number | null; expiry?: boolean }) {
  const { locale, t } = useLocale();
  if (at === null) return <span className="key-note">{t("keys.noRecordedRequest")}</span>;
  const date = new Date(at * 1000), now = new Date();
  const full = date.toLocaleString(locale, { dateStyle: "long", timeStyle: "medium" });
  const soon = expiry && date > now && date.getTime() - now.getTime() < 7 * 86400000;
  const day = date.toDateString() === now.toDateString() ? t("period.today") : date.toLocaleDateString(locale, {
    month: "short", day: "numeric", ...(expiry || date.getFullYear() !== now.getFullYear() ? { year: "numeric" } : {}),
  });
  return <time dateTime={date.toISOString()} aria-label={full} data-relay-tooltip={full} data-soon={soon || undefined}>
    <span>{day}</span><span>{date.toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" })}</span>
  </time>;
}

export function KeyState({ status }: { status: KeyStatus }) {
  const { t } = useLocale();
  return status !== "active" && <span className="key-state" data-status={status}>{t(statusLabel[status])}</span>;
}

export function ModelCount({ count }: { count: number }) {
  const { t, locale } = useLocale();
  const plural = new Intl.PluralRules(locale).select(count);
  return t(plural === "one" ? "keys.oneModel" : plural === "few" ? "keys.fewModels" : "keys.manyModels",
    { count: count.toLocaleString(locale) });
}

export function ModelAccess({ row }: { row: KeyListRow }) {
  const { t } = useLocale();
  const models = row.key.allowed_models;
  const label = models ? <ModelCount count={models.length} /> : t("usage.all");
  return row.editModels
    ? <button className="key-access" type="button" aria-haspopup="dialog" disabled={row.disabled}
      onClick={row.editModels} data-relay-tooltip={models?.join(", ") ?? t("keys.allModels")}>{label}<ChevronDown /></button>
    : <span data-relay-tooltip={models?.join(", ")}>{label}</span>;
}

export function KeyList({ rows, select }: { rows: KeyListRow[]; select: (id: string) => void }) {
  const { t } = useLocale();
  const headers = { name: t("common.apiKey"), models: t("nav.models"), last: t("keys.lastRequest"), expires: t("keys.validUntil") };
  return <div className="keys-list table-shell">
    <table className="keys-table" aria-label={t("nav.keys")}>
      <colgroup>{columns.map(c => <col key={c} className={`key-col-${c}`} />)}</colgroup>
      <thead><tr>{columns.map(c => {
        if (c === "actions") return <th key={c} scope="col"><span className="sr-only">{t("common.actions")}</span></th>;
        return <th key={c} scope="col">{headers[c]}</th>;
      })}</tr></thead>
      {rows.map(row => <tbody key={row.key.id}>
        <tr className="key-row" aria-labelledby={`key-title-${row.key.id}`}>
          <td className="key-identity">
            <button className="key-open" type="button" onClick={() => select(row.key.id)} disabled={row.disabled}>
              <span id={`key-title-${row.key.id}`}>{row.key.name}</span>
              <KeyState status={row.key.status} />
              <code className="key-token">{row.key.prefix}…</code>
            </button>
          </td>
          <td className="key-models"><span className="key-cell-label">{headers.models}</span><ModelAccess row={row} /></td>
          <td className="key-last"><span className="key-cell-label">{headers.last}</span><KeyTimestamp at={row.key.last_request_at_s} /></td>
          <td className="key-expiry"><span className="key-cell-label">{headers.expires}</span><KeyTimestamp at={row.key.expires_at_s} expiry /></td>
          <td className="key-actions-cell">{row.actions.length > 0 && <ResourceMenu name={row.key.name} actions={row.actions} />}</td>
        </tr>
        {row.detail && <tr className="key-editor-row"><td colSpan={columns.length}>{row.detail}</td></tr>}
      </tbody>)}
    </table>
  </div>;
}
