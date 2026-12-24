import { memo, useId, type ReactNode } from "react";
import { sameRowProps } from "@shared/collections/sameSnapshot";
import { useRowAction } from "@shared/hooks/useRowAction";
import { SelectionControl } from "@shared/ui/SelectionCheck";
import { connectionActions } from "@shared/connections/connectionActions";
import { ListMinus } from "@/components/Icons";
import { ResourceMenu } from "@/components/ResourceMenu";
import { useLocale } from "@/i18n/LocaleProvider";
import { poolSourceHealth } from "@/features/owner/connections/connectionHealth";
import { liveMemberOrder, livePoolActivity, type PoolActivityView, type PoolMember } from "../livePool";
import { OwnerPoolRuntime } from "../OwnerPoolRuntime";
import { PoolMemberEditButton, ResourceCardHeading } from "@/features/owner/connections/ResourceCardControls";
import { PoolMemberGrid, PoolResourceControls, type PoolCommands, type PoolSelection } from "../PoolWorkspace";
import { sourcePoolStatus } from "./poolMemberPresentation";
import { poolStatusCounts, type PoolStatusCounts } from "@shared/pool/poolStatus";
import { SourceSpending } from "@/features/owner/sources/SourceSpending";

type CardSelection = { selectionId: string; checked: boolean; toggle: (id: string) => void; selectionDisabled: boolean };

const MemberCard = memo(function MemberCard({ member, requests, onEdit, onRemove, onToggleServing, blocked, costsRevision,
  active, checked, selectionId, selectionDisabled, toggle }: CardSelection & {
  member: PoolMember; requests: number | undefined; onEdit: (id: string) => void; onRemove: (member: PoolMember) => void; blocked: boolean;
  onToggleServing: ((member: PoolMember) => void) | undefined; costsRevision: number | undefined; active: boolean;
}) {
  const { t, locale } = useLocale();
  const activityId = useId();
  const { serving, label, proxy, models } = member;
  const health = poolSourceHealth(serving, member.hasVerifiedModels);
  const state = serving.draining ? "sourceServing.draining" : serving.state === "paused" ? "connections.paused" : undefined;
  const remove = t("connections.removeFromPool");
  return <article className="owner-resource-card live-pool-card" aria-label={label}
    aria-describedby={requests ? activityId : undefined} data-source-id={member.id} data-kind="api"
    data-status={health.tone} data-in-pool={serving.in_pool} data-selected={checked || undefined}
    data-active-requests={requests} data-current={requests === undefined ? undefined : requests > 0}>
    {requests ? <span id={activityId} className="sr-only">{t("pool.activity.requestsUnknown", { count: requests })}</span> : null}
    <ResourceCardHeading name={label} api tone={health.tone} actions={<>
      {onToggleServing && !serving.draining &&
        <ResourceMenu name={label} active={active} actions={[{ label: t(serving.state === "paused" ? "connections.resume" : "connections.pause"),
          icon: serving.state === "paused" ? connectionActions.resume : connectionActions.pause,
          disabled: blocked, run: () => onToggleServing(member) }]} />}
      <SelectionControl label={t("connections.select", { name: label })}
        checked={checked} disabled={selectionDisabled} onChange={() => toggle(selectionId)} />
    </>} status={t(health.label)}
      meta={<><span>{t(proxy ? "connections.proxyAssigned" : "connections.noProxyAssigned")}</span>{state && <span>{t(state)}</span>}</>} />
    <div className="owner-source-body">
      <div className="owner-source-models"><span>{t("sourceCatalog.poolModels")}</span><strong>{models.length.toLocaleString(locale)}</strong></div>
      {costsRevision !== undefined && <SourceSpending source={member.id} revision={costsRevision} />}
    </div>
    <footer className="owner-resource-footer relay-card-action-strip">
      <button type="button" className="relay-icon-button owner-membership-action" aria-label={remove} aria-pressed="true"
        aria-haspopup="dialog" data-relay-tooltip={remove} disabled={blocked} onClick={() => onRemove(member)}><ListMinus aria-hidden="true" /></button>
      <PoolMemberEditButton name={label} onClick={() => onEdit(member.id)} />
    </footer>
  </article>;
}, (a, b) => sameRowProps(a, b, ["member"]));

export function PoolMembers({ view, members, onEdit, onRemove, onToggleServing, blocked, spendingVisible, revision,
  commands, active, accounts, selection, selectCard }: {
  view: PoolActivityView | undefined; members: PoolMember[]; onEdit: (id: string) => void;
  onRemove: (member: PoolMember) => void; blocked: (member: PoolMember) => boolean; spendingVisible: boolean; revision: number;
  onToggleServing: ((member: PoolMember) => void) | undefined; commands: PoolCommands; active: boolean;
  accounts?: { total: number; statuses: PoolStatusCounts; cards: ReactNode; economics: Parameters<typeof PoolResourceControls>[0]["economics"] } | undefined;
  selection: PoolSelection; selectCard: (id: string) => CardSelection;
}) {
  const remove = useRowAction(onRemove);
  const toggleServing = useRowAction((member: PoolMember) => onToggleServing?.(member));
  const activity = livePoolActivity(view, members);
  const ordered = liveMemberOrder(members, view);
  const statuses = poolStatusCounts(members, member => ({ status: sourcePoolStatus(member) }), accounts?.statuses);
  const total = members.length + (accounts?.total ?? 0);
  return <>
    <PoolResourceControls total={total} statuses={statuses} economics={accounts?.economics} commands={commands} selection={selection}
      activity={view?.strategy !== null && <OwnerPoolRuntime activity={activity} />} />
    <PoolMemberGrid count={total}>{accounts?.cards}{ordered.map(member =>
      <MemberCard key={member.id} member={member} requests={activity.observed ? activity.requests.get(member.id) ?? 0 : undefined}
        onEdit={onEdit} onRemove={remove} blocked={blocked(member)} active={active}
        onToggleServing={onToggleServing && toggleServing}
        costsRevision={spendingVisible ? revision : undefined} {...selectCard(member.id)} />)}
    </PoolMemberGrid>
  </>;
}
