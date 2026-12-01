import { useCallback, useEffect, useRef, useState } from "react";
import { Dialog } from "../../components/Dialog";
import { RotateCcw, Search, Trash, X } from "../../components/Icons";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { useLocale } from "../../i18n/LocaleProvider";
import { ConnectionTrashCard, ConnectionTrashToolbar } from "./ConnectionTrash";
import type { ConnectionAction, OwnerConnection } from "./model";
import { ResourceSelection } from "./ResourceSelection";
import { useResourceSelection } from "./useResourceSelection";

export function PreviewConnectionTrash({ connections, change, active }: {
  connections: readonly OwnerConnection[]; change: (action: ConnectionAction) => void; active: boolean;
}) {
  const { t, locale } = useLocale();
  const [query, setQuery] = useState("");
  const [review, setReview] = useState<readonly OwnerConnection[]>();
  const searchRef = useRef<HTMLInputElement>(null);
  const search = query.trim().toLocaleLowerCase(locale);
  const visible = connections.filter(item => item.trashed && item.name.toLocaleLowerCase(locale).includes(search));
  const selection = useResourceSelection(visible);
  const { clear } = selection;
  const count = selection.selected.length;
  const restoreLabel = t("connections.restore");
  const removeLabel = t("sourceServing.remove");
  const clearLabel = t("connections.clearSelection");
  const focusSearch = useCallback(() => searchRef.current?.focus({ preventScroll: true }), []);

  useEffect(() => { if (!active) { setReview(undefined); clear(); } }, [active, clear]);

  function restore(items: readonly OwnerConnection[]) {
    for (const item of items) change({ type: "restore", id: item.id });
    clear();
    focusSearch();
  }

  return <>
    <ConnectionTrashToolbar query={query} searchRef={searchRef} onQuery={value => { setQuery(value); clear(); }}
      selection={<ResourceSelection label={t("connections.selectAllVisibleConnections")} disabled={!visible.length}
        checked={count > 0 && count === visible.length} mixed={count > 0 && count < visible.length} onChange={selection.toggleAll} />} />
    {count > 0 && <div className="owner-trash-bulk" role="group" aria-label={t("connections.actionsForSelectedConnections")}>
      <span role="status">{t("connections.selectedCount", { count: count.toLocaleString(locale) })}</span>
      <button className="relay-button" type="button" aria-label={restoreLabel} data-relay-tooltip={restoreLabel}
        onClick={() => restore(selection.selected)}><RotateCcw aria-hidden="true" /><span>{restoreLabel}</span></button>
      <button className="relay-button danger-button" type="button" aria-label={removeLabel} data-relay-tooltip={removeLabel}
        aria-haspopup="dialog" onClick={() => setReview(selection.selected)}><Trash aria-hidden="true" /><span>{removeLabel}</span></button>
      <button className="relay-icon-button" type="button" aria-label={clearLabel} data-relay-tooltip={clearLabel}
        onClick={() => { clear(); focusSearch(); }}><X aria-hidden="true" /></button>
    </div>}
    {visible.length > 0 ? <div className="owner-resource-grid">{visible.map(item => {
      const selected = selection.selected.some(entry => entry.id === item.id);
      return <ConnectionTrashCard key={item.id} id={item.id} name={item.name} api={item.kind === "api"}
        trashedAtMs={item.trashedAtMs} selected={selected}
        selection={<ResourceSelection label={t("connections.select", { name: item.name })}
          checked={selected} onChange={() => selection.toggle(item.id)} />}
        restore={() => restore([item])} remove={() => setReview([item])} />;
    })}</div> : <WorkspaceEmpty icon={search ? Search : Trash}
      title={t(search ? "connections.noConnectionsFound" : "connections.trashIsEmpty")} />}
    {review && <Dialog title={removeLabel} className="owner-source-dialog" onClose={() => setReview(undefined)} focusFallback={focusSearch}>
      <strong>{review.length === 1 ? review[0]!.name : t("connections.selectedCount", { count: review.length.toLocaleString(locale) })}</strong>
      <p id="trash-purge-effect">{t("connections.purgeEffect")}</p>
      <div className="button-row">
        <button className="key-button key-secondary" data-initial-focus type="button" onClick={() => setReview(undefined)}>{t("common.cancel")}</button>
        <button className="key-button key-secondary danger-button" type="button" aria-describedby="trash-purge-effect" onClick={() => {
          change({ type: "purge", ids: review.map(item => item.id) });
          clear();
          setReview(undefined);
        }}>{t("sourceServing.confirmRemove")}</button>
      </div>
    </Dialog>}
  </>;
}
