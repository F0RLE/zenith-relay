import { useState, type ReactNode } from "react";
import { PoolPickerRow, PoolPickerToolbar, usePoolPicker } from "@shared/pool/PoolPicker";
import type { PoolPickerEntry } from "@shared/pool/poolPickerModel";
import { OptionMenu } from "@/components/OptionMenu";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { PoolPickerConnectionLinks, PoolPickerDialog, PoolPickerNavigation } from "./PoolPickerDialog";

export type PoolConnectionOption = PoolPickerEntry & {
  status: MessageKey; endpoint?: string | null | undefined; route?: string | undefined;
  model?: string | undefined; unavailable?: MessageKey;
};

export function PoolConnectionPicker({ entries, confirm, close, create, feedback, ready = true, busy = false, blocked = false,
  accountsAvailable = true, accountLimit }: {
  entries: readonly PoolConnectionOption[]; confirm: (ids: string[]) => void; close: () => void;
  create?: { checking?: boolean; render: (close: () => void, saved: () => void) => ReactNode } | undefined;
  feedback?: ReactNode; ready?: boolean; busy?: boolean; blocked?: boolean;
  accountsAvailable?: boolean; accountLimit?: number | undefined;
}) {
  const { t, locale } = useLocale();
  const picker = usePoolPicker(entries, { locale, unknownPlan: t("common.unknown"), separateKinds: true });
  const { view, setView, query, setQuery, listRef, selectedKind, selected, selectable,
    planFor, plans, activePlan, accounts, sources, clear, toggle } = picker;
  const [creatingSource, setCreatingSource] = useState(false);
  const [focusNewSource, setFocusNewSource] = useState(false);
  const [sourceSaved, setSourceSaved] = useState(false);
  const overLimit = selectedKind === "account" && accountLimit !== undefined && selected.length > accountLimit;

  if (creatingSource && create) return create.render(() => setCreatingSource(false), () => {
    setQuery("");
    setView(accountsAvailable ? "sources" : "all");
    setSourceSaved(true);
  });

  const option = (item: PoolConnectionOption) => {
    const status = t(item.status);
    const unavailable = item.unavailable && t(item.unavailable);
    const detail = item.endpoint || item.model;
    const otherKind = !item.unavailable && !selectable(item) && t("pool.selectConnectionKind");
    const description = [status, item.endpoint, unavailable !== status && unavailable, otherKind].filter(Boolean).join(" · ");
    const badges = item.kind === "account"
      ? <><span>{planFor(item).label}</span>{item.route && <span className="owner-pool-picker-route">{item.route}</span>}</>
      : item.endpoint && item.model && <span data-relay-tooltip={item.model}>{item.model}</span>;
    return <PoolPickerRow key={item.id} kind={item.kind}
      name={item.name} status={item.tone} statusLabel={status} detail={detail} unavailable={unavailable}
      badge={badges && <span className="owner-pool-picker-badges">{badges}</span>}
      label={item.model ? `${item.name} ${item.model}` : item.name} description={description}
      checked={picker.checked(item)} disabled={blocked || busy || !selectable(item)} onChange={() => toggle(item.id)} />;
  };

  const empty = view === "selected" && !selected.length ? "pool.noSelectedMembers"
    : !entries.length ? "pool.noConnectionsOutsideThePool" : "pool.noMatchingMembers";
  const sourceFollowUp = sourceSaved && (view === "all" || view === "sources");
  const focusCreate = focusNewSource && !blocked && !busy;
  const createAction = create && {
    checking: create.checking ?? false, initialFocus: focusCreate, disabled: blocked || busy,
    run: () => { setFocusNewSource(true); setCreatingSource(true); setSourceSaved(false); },
  };
  return <PoolPickerDialog onClose={close} busy={busy} selection={{
    count: selected.length, disabled: blocked || !selected.length || overLimit,
    confirm: () => { if (!blocked && !busy && selected.length && !overLimit) confirm(selected.map(item => item.id)); },
  }}
    sidebar={<PoolPickerNavigation active={view} select={setView} selectedCount={selected.length} create={createAction}
      accountsAvailable={accountsAvailable} initialFocus={!entries.length && !focusCreate} />}>
    {entries.length > 0 && <PoolPickerToolbar
      health={picker.health} healthLabel={key => t(`poolHealth.${key}`)}
      search={{ label: t("pool.searchMembers"), placeholder: t("pool.searchMembersPlaceholder"),
        query, onQuery: setQuery, initialFocus: !focusCreate }}
      filter={view === "accounts" && plans.length > 1 && <OptionMenu label={t("pool.filterByPlan")} value={activePlan}
        options={[{ value: "all", label: t("pool.allPlans") }, ...plans.map(option => ({ value: option.id, label: option.label }))]}
        onChange={picker.setPlan} />}
      selection={{ ...picker.shown, label: t("pool.selectVisible"), disabled: busy || blocked || !picker.canToggleShown,
        toggle: picker.toggleShown,
        clear: selected.length > 0 && <button type="button" disabled={busy || blocked} onClick={clear}>{t("pool.clearSelection")}</button> }} />}
    <div ref={listRef} className="owner-pool-picker-list">
      {feedback}
      {sourceFollowUp && <PoolPickerConnectionLinks view="sources" accountsAvailable={false} sourceSaved />}
      {overLimit && <p className="form-note" role="alert">{t("pool.accountSelectionLimit", { count: accountLimit! })}</p>}
      {accounts.length > 0 && <section className="owner-pool-member-options" aria-label={t("pool.accountConnections")}>{accounts.map(option)}</section>}
      {sources.length > 0 && <section className="owner-pool-member-options" aria-label={t("pool.apiSources")}>{sources.map(option)}</section>}
      {ready && !picker.visibleCount && <p className="owner-pool-picker-empty" role="status">{t(empty)}</p>}
      {!sourceFollowUp && ready && !entries.length && view !== "selected"
        && <PoolPickerConnectionLinks view={view} accountsAvailable={accountsAvailable} />}
    </div>
  </PoolPickerDialog>;
}
