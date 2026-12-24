import { useCallback, useEffect, useRef, useState } from "react";
import { createQueryMatcher } from "@shared/collections/collectionHelpers";
import type { SavedSource } from "@/api/connections/connections";
import type { TrashedLocalAccount } from "@/api/accounts/localAccounts";
import { ActionConfirmationDialog } from "@/components/ActionConfirmationDialog";
import { Search, Trash } from "@/components/Icons";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { useWorkspaceLoad, WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { WorkspaceChangeFailure } from "@/features/app/WorkspaceFeedback";
import { InventoryFailure } from "./InventoryFailure";
import { ConnectionInventoryGrid } from "./ConnectionInventoryControls";
import { ConnectionTrashCard, ConnectionTrashToolbar } from "./ConnectionTrash";
import type { useSourceServing } from "../sources/SourceServing";
import type { useLocalAccountInventory } from "../accounts/useLocalAccountInventory";
import { useResourceSelection } from "./useResourceSelection";

type Entry = { id: string; source: SavedSource; account?: never } | { id: string; account: TrashedLocalAccount; source?: never };
type Review = { entries: readonly Entry[]; action: "restore" | "remove"; opener: Element | null };
const entryName = (entry: Entry) => entry.source ? entry.source.label ?? entry.source.id : entry.account.label;
const matchingTrash = (previous: Entry, current: Entry) => previous.id === current.id && (previous.source
  ? previous.source.serving?.revision === current.source?.serving?.revision
  : previous.account.trash_id === current.account?.trash_id);

export function SavedConnectionTrash({ sources, local, lifecycle, failed, loaded, paged, refreshing, refresh, focusTab }: {
  sources: readonly SavedSource[];
  local: ReturnType<typeof useLocalAccountInventory> | undefined;
  lifecycle: ReturnType<typeof useSourceServing>;
  failed: boolean; loaded: boolean; paged: boolean; refreshing: boolean;
  refresh: () => void; focusTab: () => void;
}) {
  const { t, locale } = useLocale();
  const [query, setQuery] = useState("");
  const [review, setReview] = useState<Review>();
  const [running, setRunning] = useState(false);
  const flight = useRef(false);
  const purgeFocus = useRef<Element | null | undefined>(undefined);
  const search = useRef<HTMLInputElement>(null);
  const focusSearch = useCallback(() => {
    if (search.current && !search.current.closest("[inert]")) search.current.focus({ preventScroll: true });
    else focusTab();
  }, [focusTab]);
  useEffect(() => {
    if (review || purgeFocus.current === undefined) return;
    const opener = purgeFocus.current;
    purgeFocus.current = undefined;
    if (document.activeElement === opener || document.activeElement === document.body) focusSearch();
  }, [review, focusSearch]);
  const matches = createQueryMatcher(query, locale);
  const entries: Entry[] = [
    ...sources.map(source => ({ id: `api:${source.id}`, source })),
    ...(local?.inventory?.trashed ?? []).map(account => ({ id: `account:${account.trash_id}`, account })),
  ];
  const visible = matches ? entries.filter(entry => matches(entryName(entry))) : entries;
  const selectable = visible.filter(entry => entry.account || entry.source.serving && !entry.source.serving.draining);
  const selection = useResourceSelection(selectable);
  const blocked = (entry: Entry) => running || (entry.source
    ? lifecycle.blocked || lifecycle.waiting(entry.source) || !entry.source.serving || entry.source.serving.draining
    : !local || local.unavailable || local.changing || local.refreshing);
  const selectionBlocked = selection.selected.some(blocked);
  const loading = !loaded || !!local && !local.inventory && !local.unavailable;
  useWorkspaceLoad(loading && !failed && !local?.unavailable);
  const reviewChanged = review?.entries.some(entry => !entries.some(current => matchingTrash(entry, current)));

  async function apply(targets: readonly Entry[], action: Review["action"]) {
    if (flight.current || !targets.length || targets.some(blocked)) return;
    const sources = targets.flatMap(entry => entry.source ?? []);
    const accounts = targets.flatMap(entry => entry.account ?? []);
    const accountReview = action === "remove" && !sources.length;
    flight.current = true;
    const opener = document.activeElement;
    if (!accountReview) setReview(undefined);
    local?.clearWriteFailure();
    setRunning(true);
    try {
      if (sources.length) {
        const count = await lifecycle.applyBatch(sources, action, id => selection.deselect([`api:${id}`]));
        if (count !== sources.length) return;
      }
      const applied = new Set<string>();
      const done = await local?.changeTrashSelection(accounts, action === "remove" ? "purge" : "restore", account => {
        const id = `account:${account.trash_id}`;
        applied.add(id);
        selection.deselect([id]);
      });
      if (accountReview && review) {
        if (done) purgeFocus.current = review.opener;
        setReview(done ? undefined : { ...review, entries: targets.filter(entry => !applied.has(entry.id)) });
      }
    } finally {
      flight.current = false;
      setRunning(false);
      if (!accountReview) requestAnimationFrame(() => {
        if (document.activeElement === opener || document.activeElement === document.body) focusSearch();
      });
    }
  }

  const request = (targets: readonly Entry[], action: Review["action"]) => {
    if (!targets.length || targets.some(blocked)) return;
    if (action === "remove" || targets.some(entry => entry.source)) {
      local?.clearWriteFailure();
      setReview({ entries: targets, action, opener: document.activeElement });
    }
    else void apply(targets, action);
  };
  const hasSource = review?.entries.some(entry => entry.source);
  const purge = review?.action === "remove";

  return <>
    <ConnectionTrashToolbar query={query} searchRef={search} paged={paged}
      onQuery={value => { setQuery(value); selection.clear(); }}
      refresh={{ run: () => { refresh(); local?.refresh(); }, disabled: running || refreshing || !!local?.refreshing }}
      selection={{ visible: selectable.length, count: selection.selected.length, ...(!running && { toggleAll: selection.toggleAll }),
        clear: selection.clear }}
      blocked={selectionBlocked} reviewRestore={selection.selected.some(entry => entry.source)}
      restore={() => request(selection.selected, "restore")} remove={() => request(selection.selected, "remove")} />
    {local && <InventoryFailure state={local} />}
    {!review && local?.writeFailed && <WorkspaceChangeFailure partial={local.partial} message={t(local.writeFailed)}
      cause={local.writeCause} />}
    {visible.length > 0 ? <ConnectionInventoryGrid items={visible} renderCard={entry => <ConnectionTrashCard
      key={entry.id} id={entry.source ? entry.source.id : entry.account.id} name={entryName(entry)} api={!!entry.source}
      trashedAtMs={entry.source?.trashed_at_ms ?? entry.account?.trashed_at_ms} draining={entry.source?.serving?.draining}
      selected={selection.selectedIds.has(entry.id)} toggleSelection={() => selection.toggle(entry.id)}
      blocked={blocked(entry)} reviewRestore={!!entry.source}
      restore={() => {
        if (entry.source) lifecycle.select(entry.source, "restore");
        else request([entry], "restore");
      }} remove={() => {
        if (entry.source) lifecycle.select(entry.source, "remove");
        else request([entry], "remove");
      }} />} /> : !failed && !local?.unavailable && (loading ? <WorkspacePending className="form-note" />
      : <WorkspaceEmpty icon={paged || matches ? Search : Trash}
        title={t(paged ? "connections.noResultsOnPage" : matches ? "connections.noConnectionsFound" : "connections.trashIsEmpty")} />)}
    {review && <ActionConfirmationDialog title={t(purge ? "sourceServing.remove" : "connections.restoreOutsidePool")}
      subject={review.entries.length === 1 ? entryName(review.entries[0]!)
        : t("connections.selectedCount", { count: review.entries.length.toLocaleString(locale) })}
      consequence={t(purge ? hasSource ? "sourceServing.removeEffect" : "connections.purgeEffect" : "sourceServing.restoreEffect")}
      confirmLabel={t(purge ? "sourceServing.confirmRemove" : "sourceServing.confirmRestore")}
      destructive={purge} busy={running} blocked={!!reviewChanged || review.entries.some(blocked)}
      close={() => setReview(undefined)} focusFallback={focusSearch} confirm={() => void apply(review.entries, review.action)}>
      {local?.writeFailed && <FailureNotice title={local.partial ? t("change.partialTitle") : undefined} message={t(local.writeFailed)} />}
      {reviewChanged && <FailureNotice message={t("sourceServing.changed")} />}
    </ActionConfirmationDialog>}
  </>;
}
