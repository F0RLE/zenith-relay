import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { RefreshCw, RotateCcw, Trash, UserRound, X } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { relayCommands } from "@/features/relay/api/commands";
import type { TrashedAccountSummary } from "@/features/relay/api/types";
import { Button, EmptyState, IconButton, StatusIcon, useConfirm } from "@/features/relay/components/Ui";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { createQueryMatcher } from "@shared/collections/collectionHelpers";
import { useIdSelection } from "@shared/hooks/useIdSelection";
import { ConnectionCard } from "./ConnectionCard";
import { NoResults } from "./connectionHelpers";

export function AccountTrashView() {
  const { t, i18n } = useTranslation();
  const { mode, perform, busy } = useRelayState();
  const confirm = useConfirm();
  const [accounts, setAccounts] = useState<TrashedAccountSummary[]>([]);
  const { ids: selected, selectedIds, clear, replace, retain, toggle } = useIdSelection();
  const [query, setQuery] = useState("");
  const [loading, setLoading] = useState(true);
  const [loadFailed, setLoadFailed] = useState(false);
  const requestRevision = useRef(0);
  const mutationPending = useRef(false);
  const currentBusy = useRef(busy);
  currentBusy.current = busy;

  const load = useCallback(async () => {
    const revision = ++requestRevision.current;
    setLoading(true);
    setLoadFailed(false);
    try {
      const entries = await relayCommands.accountTrash();
      if (revision !== requestRevision.current) return;
      setAccounts(entries);
      retain(entries);
    } catch {
      if (revision === requestRevision.current) setLoadFailed(true);
    } finally {
      if (revision === requestRevision.current) setLoading(false);
    }
  }, [mode, retain]);

  useEffect(() => {
    setAccounts([]);
    clear();
    setQuery("");
    void load();
    return () => { requestRevision.current += 1; };
  }, [clear, load]);

  const mutate = async (trashIds: string[], permanently: boolean) => {
    if (busy || mutationPending.current || !trashIds.length) return;
    mutationPending.current = true;
    const revision = requestRevision.current;
    try {
      if (permanently && !await confirm(t("trash.permanentConfirm", { count: trashIds.length }), {
        title: t("trash.deletePermanently"), confirmLabel: t("trash.deletePermanently"), danger: true,
      })) return;
      if (revision !== requestRevision.current || currentBusy.current) return;
      await perform(permanently ? "trash-purge" : "trash-restore", async () => {
        if (permanently) await relayCommands.purgeAccountTrash(trashIds);
        else await relayCommands.restoreAccountTrash(trashIds);
      }, permanently ? "feedback.deleted" : "trash.restored", { backgroundRefresh: true });
      if (revision === requestRevision.current) await load();
    } finally {
      mutationPending.current = false;
    }
  };

  const visibleAccounts = useMemo(() => {
    const matches = createQueryMatcher(query);
    return matches ? accounts.filter((account) => matches(account.label)) : accounts;
  }, [accounts, query]);
  const disabled = Boolean(busy) || loading;

  return <div className="account-trash-view">
    <div className="account-trash-toolbar">
      <div className="inline-actions">
        <input type="checkbox" aria-label={t("trash.selectAll")} disabled={!visibleAccounts.length || disabled}
          checked={Boolean(visibleAccounts.length) && visibleAccounts.every((entry) => selectedIds.has(entry.id))}
          onChange={(event) => replace(event.target.checked ? visibleAccounts.map((entry) => entry.id) : [])} />
        <label className="search-field">
          <span className="sr-only">{t("common.search")}</span>
          <input value={query} onChange={(event) => setQuery(event.target.value)} placeholder={t("common.search")} />
        </label>
      </div>
      <div className="inline-actions">
        {selected.length ? <>
          <span>{t("trash.selected", { count: selected.length })}</span>
          <Button variant="secondary" icon={<RotateCcw aria-hidden />} disabled={disabled} onClick={() => void mutate([...selected], false)}>{t("trash.restore")}</Button>
          <Button variant="danger" icon={<Trash />} disabled={disabled} onClick={() => void mutate([...selected], true)}>{t("trash.deletePermanently")}</Button>
          <IconButton label={t("accounts.clearSelection")} icon={<X aria-hidden />} disabled={disabled} onClick={clear} />
        </> : null}
        <IconButton label={t("common.refresh")} icon={<RefreshCw aria-hidden />} busy={loading} disabled={Boolean(busy)} onClick={() => void load()} />
      </div>
    </div>
    {loading ? <p role="status">{t("common.working")}</p>
      : loadFailed ? <EmptyState title={t("trash.loadFailed")} description={t("trash.retryHint")} action={<Button variant="secondary" onClick={() => void load()}>{t("common.refresh")}</Button>} />
      : !accounts.length ? <EmptyState title={t("trash.emptyTitle")} description={t("trash.emptyDescription")} />
      : !visibleAccounts.length ? <NoResults />
      : <div className="account-list" role="list" aria-label={t("trash.title")}>{visibleAccounts.map((entry) =>
        <ConnectionCard
          key={entry.id}
          label={entry.label}
          selected={selectedIds.has(entry.id)}
          selectionDisabled={disabled}
          onToggleSelected={() => toggle(entry.id)}
          icon={<StatusIcon className="account-kind-icon connection-card-indicator" status="disabled" label={t("trash.title")}><UserRound aria-hidden /></StatusIcon>}
          details={<small>{t("trash.deletedAt", { date: new Date(entry.trashedAtMs).toLocaleString(i18n.resolvedLanguage ?? i18n.language) })}</small>}
          actions={<>
            <IconButton label={t("trash.restore")} icon={<RotateCcw aria-hidden />} disabled={disabled} onClick={() => void mutate([entry.id], false)} />
            <IconButton className="danger" label={t("trash.deletePermanently")} icon={<Trash />} disabled={disabled} onClick={() => void mutate([entry.id], true)} />
          </>}
        />
      )}</div>}
  </div>;
}
