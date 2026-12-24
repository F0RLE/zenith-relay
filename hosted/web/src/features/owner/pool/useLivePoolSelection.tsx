import { useEffect, useRef, useState, type RefObject } from "react";
import { localAccountCardId, type LocalAccount } from "@/api/accounts/localAccounts";
import { ActionConfirmationDialog } from "@/components/ActionConfirmationDialog";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import type { PoolMember } from "./livePool";
import { PoolBulkActions, type PoolSelection } from "./PoolWorkspace";
import type { PoolServingAction, useSourceServing } from "../sources/SourceServing";
import type { useLocalAccountInventory } from "../accounts/useLocalAccountInventory";
import { useResourceSelection } from "../connections/useResourceSelection";

type Entry = { id: string; revision: string } & (
  { kind: "account"; account: LocalAccount } | { kind: "source"; member: PoolMember }
);
const accountKey = (id: string) => `account:${id}`;
const sourceKey = (id: string) => `source:${id}`;

export function useLivePoolSelection({ members, accounts, local, lifecycle, editable, active, busy, addButton, focusTab }: {
  members: readonly PoolMember[]; accounts: readonly LocalAccount[];
  local: ReturnType<typeof useLocalAccountInventory>; lifecycle: ReturnType<typeof useSourceServing>;
  editable: boolean; active: boolean; busy: boolean; addButton: RefObject<HTMLButtonElement | null>; focusTab: () => void;
}) {
  const { t, locale } = useLocale();
  const [running, setRunning] = useState(false);
  const flight = useRef(false);
  const [review, setReview] = useState<Entry[]>();
  const entries: Entry[] = [
    ...(local.unavailable ? [] : accounts.map(account => ({
      id: accountKey(localAccountCardId(account)), revision: `${account.id}:${account.revision}`, kind: "account" as const, account,
    }))),
    ...members.map(member => ({ id: sourceKey(member.id), revision: member.serving.revision, kind: "source" as const, member })),
  ];
  const selection = useResourceSelection(entries);
  const { clear, deselect } = selection;
  useEffect(() => {
    if (!active) { clear(); setReview(undefined); }
  }, [active, clear]);

  function targetsFor(action: PoolServingAction) {
    return selection.selected.filter(item => action === "park" || (item.kind === "account"
      ? item.account.enabled !== (action === "resume")
      : editable && !item.member.serving.draining && item.member.serving.state === (action === "resume" ? "paused" : "enabled")));
  }
  function blocked(targets: readonly Entry[]) {
    return busy || running || !targets.length || targets.some(item => item.kind === "source"
      ? lifecycle.blocked || lifecycle.waiting(item.member)
      : local.unavailable || local.changing || local.refreshing);
  }
  async function apply(targets: readonly Entry[], action: PoolServingAction) {
    if (flight.current || blocked(targets)) return;
    flight.current = true;
    setRunning(true);
    setReview(undefined);
    try {
      const selectedAccounts = targets.flatMap(item => item.kind === "account" ? [item.account] : []);
      const selectedSources = targets.flatMap(item => item.kind === "source" ? [item.member] : []);
      const applied = await local.changePoolSelection(selectedAccounts, action);
      if (applied.length) deselect(applied.map(accountKey));
      if (applied.length === selectedAccounts.length)
        await lifecycle.applyBatch(selectedSources, action, id => deselect([sourceKey(id)]));
    } finally {
      flight.current = false;
      setRunning(false);
    }
  }
  function actionFor(action: PoolServingAction) {
    const targets = targetsFor(action);
    return { disabled: blocked(targets), run: () => {
      if (action === "park") setReview(targets);
      else void apply(targets, action);
    } };
  }
  function card(selectionId: string) {
    return { selectionId, checked: selection.selectedIds.has(selectionId), toggle: selection.toggle, selectionDisabled: running };
  }
  const current = review && new Map(entries.map(entry => [entry.id, entry.revision]));
  const changed = review?.some(entry => current?.get(entry.id) !== entry.revision);
  const controls: PoolSelection = {
    selectable: entries.length, count: selection.selected.length, busy: running, clear,
    toggleAll: selection.toggleAll, addButton,
    actions: <PoolBulkActions pause={actionFor("pause")} resume={actionFor("resume")} remove={actionFor("park")} confirmRemove />,
  };
  const dialog = active && review && <ActionConfirmationDialog title={t("connections.removeFromPool")}
    subject={t("connections.selectedCount", { count: review.length.toLocaleString(locale) })}
    consequence={t(review.some(item => item.kind === "source") ? "pool.removeSelectedSourcesEffect" : "pool.removeSelectedAccountsEffect")}
    confirmLabel={t("sourceServing.confirmPark")} focusFallback={focusTab}
    blocked={changed === true || blocked(review)} close={() => setReview(undefined)} confirm={() => void apply(review, "park")}>
    {changed && <FailureNotice message={t("pool.selectionChanged")} />}
  </ActionConfirmationDialog>;
  return {
    controls, dialog, running,
    accountCard: (account: LocalAccount) => card(accountKey(localAccountCardId(account))),
    sourceCard: (id: string) => card(sourceKey(id)),
  };
}
