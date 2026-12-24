import type { ReactNode } from "react";
import { RotationEditor, type OrderButtonProps, type ShareSwitchProps } from "@shared/pool/RotationEditor";
import { poolMemberKey, usesManualOrder, type PoolRotationStrategy, type PoolRoutingPolicy, type RotationLoad } from "@shared/pool/poolRotation";
import { operationalStatusTone, type PoolMemberStatus } from "@shared/pool/poolStatus";
import { apiConcurrencyMax, isPoolMode, type PoolRotation } from "@/api/pool/poolRotation";
import { Dialog } from "@/components/Dialog";
import { Layers } from "@/components/Icons";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { applyRotationEdit } from "./poolRotation";
import "./owner-pool-rotation.css";

function MoveButton({ label, icon, ...props }: OrderButtonProps) {
  return <button type="button" aria-label={label} data-relay-tooltip={label} {...props}>{icon}</button>;
}

function WeightedSwitch({ label, onChange, ...props }: ShareSwitchProps) {
  return <input type="checkbox" role="switch" aria-label={label} {...props} onChange={event => onChange(event.currentTarget.checked)} />;
}

export function PoolRotationDialog({ close, busy = false, children, footer }: {
  close: () => void; busy?: boolean; children: ReactNode; footer?: ReactNode;
}) {
  const { t } = useLocale();
  return <Dialog className="owner-rotation-dialog" title={t("pool.routingSettings")} onClose={close} dismissible={!busy}>
    <div className="owner-rotation-pane">{children}</div>
    {footer}
  </Dialog>;
}

const STATUS_LABELS = {
  rotation: "pool.status.rotation",
  waiting: "pool.rotation.waiting",
  error: "localAccounts.accountUnavailable",
  disabled: "connections.paused",
} as const satisfies Record<PoolMemberStatus, MessageKey>;

export type RotationConnection = {
  id: string; kind: "account" | "api"; name: string; paused: boolean;
  status?: PoolMemberStatus;
  load?: RotationLoad | undefined;
  limitsEditable?: boolean;
};

export function OwnerPoolRotation({ policy, connections, onChange, restricted = false, minuteLimits = true, executor }: {
  policy: PoolRoutingPolicy;
  connections: readonly RotationConnection[];
  onChange: (policy: PoolRoutingPolicy) => void;
  restricted?: boolean;
  minuteLimits?: boolean;
  executor?: PoolRotation["executor"];
}) {
  const { t } = useLocale();
  const inventory = new Map(connections.map(connection => [poolMemberKey({ id: connection.id,
    kind: connection.kind === "api" ? "source" : "account" }), connection]));
  const rows = policy.members.map(rule => {
    const member = inventory.get(poolMemberKey(rule));
    const status = member?.status ?? (member && !member.paused ? "rotation" : "disabled");
    return { ...rule, name: member?.name ?? rule.id, paused: member?.paused ?? true, tone: operationalStatusTone(status),
      load: member?.load, limitsLocked: restricted && !member?.limitsEditable,
      limitCeiling: restricted ? apiConcurrencyMax : undefined,
      enabled: status === "rotation",
      statusLabel: member && t(member.status ? STATUS_LABELS[member.status] : member.paused ? "connections.paused" : "pool.enabled") };
  });
  if (!usesManualOrder(policy.mode)) rows.sort((a, b) => Number(a.paused) - Number(b.paused));
  const limits = !restricted || rows.some(row => !row.limitsLocked);
  const availability = (choice: PoolRotationStrategy) => !restricted || (isPoolMode(choice)
    && (!usesManualOrder(choice) || choice === policy.mode || rows.length > 0)) ? "enabled" : "disabled";
  return <section className="owner-pool-rotation" aria-label={t("pool.rotation.title")}>
    <RotationEditor mode={policy.mode} rows={rows} OrderButton={MoveButton} ShareSwitch={WeightedSwitch}
      feedback={executor && <div className="pool-routing-load">
        {t("pool.rotation.executor", executor)}
        {executor.active >= executor.capacity && ` · ${t("pool.rotation.pressure.server")}`}
      </div>}
      onEdit={edit => onChange(applyRotationEdit(policy, edit))}
      capabilities={{
        strategies: {
          automatic: availability("automatic"), subscription_expiry: availability("subscription_expiry"),
          round_robin: availability("round_robin"), failover: availability("failover"),
        },
        requestShares: !restricted, concurrencyLimits: limits, minuteLimits: limits && minuteLimits,
      }}
      labels={{
        strategy: t("pool.rotation.strategy"), mode: id => t(`pool.rotation.modes.${id}`), weighted: t("pool.rotation.weighted"),
        order: t("pool.rotation.order"), members: t("pool.members"), weight: t("pool.rotation.weight"),
        maxConcurrency: t("pool.rotation.concurrency"), unlimited: t("pool.rotation.unlimited"),
        requestsPerMinute: t("pool.rotation.requestsPerMinute"), noMinuteLimit: t("pool.rotation.noMinuteLimit"),
        minuteHeading: t("pool.rotation.minuteHeading"),
        memberRpm: name => t("pool.rotation.memberRpm", { name }),
        load: (active, slots) => t("pool.rotation.load", { active, slots }),
        pressure: id => t(`pool.rotation.pressure.${id}`),
        account: t("pool.rotation.account"), source: t("pool.rotation.api"),
        memberWeight: name => t("pool.rotation.memberWeight", { name }), memberConcurrency: name => t("pool.rotation.memberConcurrency", { name }),
        reorder: name => t("pool.rotation.reorder", { name }), moveUp: name => t("pool.rotation.moveUp", { name }),
        moveDown: name => t("pool.rotation.moveDown", { name }),
      }}
      empty={<WorkspaceEmpty compact icon={Layers} title={t("pool.noAdmittedMembers")} />} />
  </section>;
}
