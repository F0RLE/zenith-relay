import { useCallback, useEffect, useRef, type ReactNode, type RefObject } from "react";
import { selectionState } from "@shared/collections/collectionHelpers";
import { useSelectionBar } from "@shared/connections/useSelectionBar";
import { DollarSign, Layers, ListMinus, Pause, Play, Plus, SlidersHorizontal, X } from "@/components/Icons";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { ownerPoolTabs, type OwnerPoolTab } from "@/features/app/routes";
import { AccountIdentityButton, ConnectionCommandButton, ConnectionRefreshButton, type AccountIdentityCommand, type ConnectionRefresh } from "../connections/ConnectionControls";
import type { PoolStatusCounts } from "@shared/pool/poolStatus";
import { poolSummaryStats } from "@shared/connections/summaryStats";
import { OwnerResourceSummary } from "../connections/OwnerResourceSummary";
import { OwnerSectionHeader } from "../components/OwnerSectionHeader";
import { SelectionControl } from "@shared/ui/SelectionCheck";
import "./owner-pool-runtime.css";

type Action = { run: () => void; disabled?: boolean };
type AddButtonRef = RefObject<HTMLButtonElement | null>;
export type PoolSelection = {
  count: number; selectable?: number; busy?: boolean; toggleAll: () => void;
  clear?: () => void; actions: ReactNode; addButton?: AddButtonRef;
};
export type PoolCommands = {
  rotation?: Action | undefined;
  values: Action & { label: MessageKey; hideLabel?: MessageKey; visible: boolean };
  identities?: AccountIdentityCommand | undefined;
  refresh?: ConnectionRefresh;
};

export function PoolBulkActions({ pause, resume, remove, confirmRemove = false, modelAccess = false }: {
  pause: Action; resume: Action; remove?: Action; confirmRemove?: boolean; modelAccess?: boolean;
}) {
  const { t } = useLocale();
  function button(label: MessageKey, icon: ReactNode, action: Action, dialog = false) {
    const name = t(label);
    return <button type="button" className="relay-button" aria-label={name} data-relay-tooltip={name}
      aria-haspopup={dialog ? "dialog" : undefined} disabled={action.disabled} onClick={action.run}>{icon}<span>{name}</span></button>;
  }
  return <>
    {button(modelAccess ? "localAccounts.disable" : "connections.pause", <Pause aria-hidden="true" />, pause)}
    {button(modelAccess ? "localAccounts.enable" : "connections.resume", <Play aria-hidden="true" />, resume)}
    {remove && button("connections.removeFromPool", <ListMinus aria-hidden="true" />, remove, confirmRemove)}
  </>;
}

export function PoolWorkspace({ tab, select, add, addButton, feedback, members, models, children }: {
  tab: OwnerPoolTab; select: (tab: OwnerPoolTab) => void;
  add?: Action | undefined; addButton?: AddButtonRef;
  feedback?: ReactNode; members: ReactNode; models: ReactNode; children?: ReactNode;
}) {
  const { t } = useLocale();
  return <>
    <OwnerSectionHeader title="nav.pool" group="pool.poolSection" tabs={ownerPoolTabs} tab={tab} select={select}
      action={tab === "members" && add && <button ref={addButton} className="relay-button primary owner-pool-add" type="button"
        aria-label={t("pool.addMember")} aria-haspopup="dialog" disabled={add.disabled} onClick={add.run}>
        <Plus aria-hidden="true" /><span>{t("common.add")}</span>
      </button>} />
    {feedback}
    <div hidden={tab !== "members"}>{members}</div>
    <div hidden={tab !== "models"}>{models}</div>
    {children}
  </>;
}

export function PoolResourceControls({ total, statuses, activity, commands, selection, economics }: {
  total: number;
  statuses: PoolStatusCounts;
  activity?: ReactNode;
  commands: PoolCommands;
  selection?: PoolSelection;
  economics?: Parameters<typeof OwnerResourceSummary>[0]["economics"];
}) {
  const { t } = useLocale();
  const { rotation, values, identities, refresh } = commands;
  return <section className="owner-resource-controls" aria-label={t("pool.members")}>
    <OwnerResourceSummary label="pool.statuses" stats={poolSummaryStats(statuses, {
      rotation: "pool.status.rotation", waiting: "pool.status.waiting", errors: "pool.status.errors", disabled: "pool.status.disabled",
    })} economics={economics} />
    <PoolSelectionToolbar total={total} activity={activity} selection={selection} sticky>
      {rotation && <ConnectionCommandButton label="pool.routingSettings" icon={<SlidersHorizontal aria-hidden="true" />}
        dialog disabled={rotation.disabled ?? false} onClick={rotation.run} />}
      <ConnectionCommandButton label={values.label} hint={values.visible ? values.hideLabel ?? values.label : values.label}
        icon={<DollarSign aria-hidden="true" />} pressed={values.visible} disabled={values.disabled ?? false} onClick={values.run} />
      {identities && <AccountIdentityButton {...identities} />}
      {refresh && <ConnectionRefreshButton refresh={refresh} />}
    </PoolSelectionToolbar>
  </section>;
}

export function PoolSelectionToolbar({ total, activity, selection, selectAllLabel, sticky, children }: {
  total: number; activity?: ReactNode; selection: PoolSelection | undefined; selectAllLabel?: string; sticky?: boolean; children: ReactNode;
}) {
  const { t, locale } = useLocale();
  const selectAll = useRef<HTMLDivElement>(null);
  const selecting = !!selection?.count;
  const selectionBar = useSelectionBar(selecting && !!sticky);
  const selectable = selection?.selectable ?? total;
  const visibleSelection = selectionState(selectable, selection?.count ?? 0);
  const wasSelecting = useRef(false);
  const addButton = selection?.addButton;
  const focusSelection = useCallback(() => {
    const checkbox = selectAll.current?.querySelector<HTMLInputElement>("input:not(:disabled)");
    (checkbox ?? addButton?.current)?.focus({ preventScroll: true });
  }, [addButton]);
  useEffect(() => {
    if (wasSelecting.current && !selecting && document.activeElement === document.body && selectAll.current?.getClientRects().length)
      focusSelection();
    wasSelecting.current = selecting;
  }, [selecting, focusSelection]);
  return <div ref={selectionBar} className="owner-resource-toolbar owner-pool-toolbar">
      {(selection || activity) && <div className="owner-resource-selection">
        {selection && <div ref={selectAll} className="owner-pool-select-all">
          <SelectionControl label={selectAllLabel ?? t("connections.selectAllVisibleConnections")}
            tooltip={selectAllLabel ?? t("connections.selectAll")}
            {...visibleSelection} disabled={!selectable || selection.busy === true}
            onChange={selection.toggleAll} />
        </div>}
        {selection && selecting ? <span role="status">{t("connections.selectedCount", { count: selection.count.toLocaleString(locale) })}</span> : activity}
      </div>}
      {selecting ? <div className="owner-resource-bulk" role="group" aria-label={t("connections.actionsForSelectedConnections")}
        aria-busy={selection.busy || undefined}>
        {selection.actions}
        {selection.clear && <ConnectionCommandButton label="connections.clearSelection" icon={<X aria-hidden="true" />}
          disabled={selection.busy ?? false} onClick={() => { focusSelection(); selection.clear?.(); }} />}
      </div>
        : <div className="owner-pool-actions">{children}</div>}
  </div>;
}

export function PoolMemberGrid({ count, children }: { count: number; children: ReactNode }) {
  const { t } = useLocale();
  return count > 0 ? <div className="owner-resource-grid owner-pool-grid">{children}</div>
    : <WorkspaceEmpty icon={Layers} title={t("pool.noAdmittedMembers")} />;
}
