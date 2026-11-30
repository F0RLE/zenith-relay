import type { ReactNode, Ref } from "react";
import { RefreshCw, RotateCcw, Trash } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import { ResourceCardHeading } from "./OwnerResourceCard";
import "./connection-trash.css";

export function ConnectionTrashToolbar({ query, onQuery, searchRef, paged, selection, refresh }: {
  query: string; onQuery: (query: string) => void; searchRef?: Ref<HTMLInputElement>;
  paged?: boolean; selection?: ReactNode; refresh?: { run: () => void; disabled: boolean };
}) {
  const { t } = useLocale();
  const refreshLabel = t("connections.refreshConnections");
  const refreshButton = <button className="relay-icon-button" type="button" aria-label={refreshLabel}
    data-relay-tooltip={refresh ? refreshLabel : undefined} disabled={!refresh} aria-disabled={refresh?.disabled || undefined}
    onClick={() => { if (refresh && !refresh.disabled) refresh.run(); }}><RefreshCw aria-hidden="true" /></button>;
  return <div className="owner-trash-toolbar">
    {selection}
    <input ref={searchRef} className="owner-trash-search" type="search"
      aria-label={t(paged ? "connections.searchPage" : "connections.searchConnections")}
      placeholder={t(paged ? "connections.searchPage" : "common.search")} value={query}
      onChange={event => onQuery(event.currentTarget.value)} />
    {refresh ? refreshButton : <span className="owner-disabled-action" tabIndex={0}
      data-relay-tooltip={t("connections.refreshUnavailable")}>{refreshButton}</span>}
  </div>;
}

export function ConnectionTrashCard({ id, name, api, trashedAtMs, draining, selected, selection,
  blocked, reviewRestore, restore, remove }: {
  id: string; name: string; api: boolean; trashedAtMs?: number | undefined; draining?: boolean | undefined;
  selected?: boolean; selection?: ReactNode; blocked?: boolean; reviewRestore?: boolean;
  restore: () => void; remove: () => void;
}) {
  const { t, locale } = useLocale();
  const date = trashedAtMs === undefined ? undefined : new Date(trashedAtMs);
  const status = t("connections.inTrash");
  const restoreLabel = t(reviewRestore ? "connections.restoreOutsidePool" : "connections.restore");
  const removeLabel = t("sourceServing.remove");
  return <article className="owner-resource-card owner-trash-card" aria-label={name} data-source-id={id}
    data-kind={api ? "api" : "account"} data-status="disabled" data-selected={selected || undefined}>
    <ResourceCardHeading name={name} api={api} status={status} actions={selection}
      meta={<small className="owner-trash-meta">
        {date ? <time dateTime={date.toISOString()}>{t("connections.trashedAt", { date: date.toLocaleString(locale) })}</time> : status}
        {draining && <span role="status">{t("sourceServing.draining")}</span>}
      </small>} />
    <footer className="owner-resource-footer">
      <button className="relay-icon-button" type="button" aria-label={restoreLabel} data-relay-tooltip={restoreLabel}
        aria-haspopup={reviewRestore ? "dialog" : undefined} aria-disabled={blocked || undefined}
        onClick={() => { if (!blocked) restore(); }}><RotateCcw aria-hidden="true" /></button>
      <button className="relay-icon-button danger-button" type="button" aria-label={removeLabel} data-relay-tooltip={removeLabel}
        aria-haspopup="dialog" aria-disabled={blocked || undefined}
        onClick={() => { if (!blocked) remove(); }}><Trash aria-hidden="true" /></button>
    </footer>
  </article>;
}
