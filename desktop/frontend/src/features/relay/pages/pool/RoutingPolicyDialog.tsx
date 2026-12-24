import { Suspense, useState } from "react";
import { CircleHelp } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { RotationEditor } from "@shared/pool/RotationEditor";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { poolMemberKey, poolSupplyOptions, usesManualOrder, type RotationLoad } from "@shared/pool/poolRotation";
import type { CandidateRuntimeSnapshot } from "@/features/relay/api/types";
import { activeRequestCount } from "@/features/relay/routingOrder";
import { indexRuntimeCandidates } from "@/features/relay/runtimeCandidateIndex";
import { Dialog, IconButton, OptionMenu, ToggleSwitch } from "@/features/relay/components/Ui";
import { operationalStatusTone } from "@/features/relay/accountStatus";
import { HelpTopicDialog } from "@/features/relay/help/loadHelp";
import { memberName } from "@/features/relay/poolHelpers";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { orderedPoolMembers, poolMembersFromRuntime } from "./poolMembersModel";
import { usePoolRoutingEditor } from "./usePoolRoutingEditor";

function memberLoad(row: CandidateRuntimeSnapshot | undefined, kind: "source" | "account"): RotationLoad | undefined {
  if (row?.dispatchSlots == null) return;
  const load = { active: activeRequestCount(row), slots: row.dispatchSlots };
  if (row.available) return load;
  if (row.minuteWait) return { ...load, pressure: "minute" };
  if (row.quotaWait || row.linkedQuotaWait || row.allModelsHaveRetry) return { ...load, pressure: "provider" };
  if (row.runtimeWait) return { ...load, pressure: "server" };
  return row.capacityWait ? { ...load, pressure: kind } : load;
}

export function RoutingPolicyDialog({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const { runtime } = useRelayState();
  const { policy, memberOrder, edit, saving, errorKey, available, close } = usePoolRoutingEditor(onClose);
  const [helpOpen, setHelpOpen] = useState(false);
  const members = new Map(poolMembersFromRuntime(runtime).map(member => [poolMemberKey(member), member]));
  const candidates = indexRuntimeCandidates(runtime?.gateway.routingOrder);
  const queued = runtime?.gateway.poolRotation?.queuedRequests;
  const rules = usesManualOrder(policy.mode) ? policy.members : orderedPoolMembers(policy.members, memberOrder);
  const rows = rules.map(rule => {
    const member = members.get(poolMemberKey(rule));
    const status = member?.operationalStatus ?? "unavailable";
    return { ...rule, name: member ? memberName(member) : rule.id, status,
      load: memberLoad(candidates.get(poolMemberKey(rule)), rule.kind),
      tone: operationalStatusTone(status), statusLabel: t(`pool.memberStatus.${status}`) };
  });
  return <>
    <Dialog wide className="pool-routing-dialog" title={t("pool.routingSettingsTitle")} onClose={() => void close()}
      headerActions={<IconButton label={t("pool.routingSettingsHelp")} icon={<CircleHelp aria-hidden />} onClick={() => setHelpOpen(true)} />}>
      <RotationEditor mode={policy.mode} rows={rows} onEdit={edit} saving={saving} disabled={!available}
        orderActionsClass="inline-actions" OrderButton={IconButton} ShareSwitch={ToggleSwitch}
        strategyControls={runtime?.capabilities.features.includes("rotation_supply") && <>
          <h3>{t("pool.supply.title")}</h3>
          <OptionMenu label={t("pool.supply.title")} align="start" fitContent
            value={policy.supply ?? "mixed"} disabled={!available || saving}
            hint={t("pool.supply.hint")}
            options={poolSupplyOptions.map(value => ({ value, label: t(`pool.supply.${value}`) }))}
            onChange={value => {
              const supply = poolSupplyOptions.find(item => item === value);
              if (supply) edit({ type: "supply", supply });
            }} />
        </>}
        capabilities={{
          strategies: {
            automatic: "enabled", round_robin: "enabled", failover: "enabled",
            subscription_expiry: runtime?.capabilities.features.includes("rotation_subscription_expiry") ? "enabled" : "hidden",
          },
          requestShares: true, concurrencyLimits: true,
          minuteLimits: runtime?.capabilities.features.includes("rotation_rpm") === true,
        }}
        labels={{
          strategy: t("pool.routingStrategy"), mode: id => t(`pool.rotationModes.${id}`), weighted: t("pool.weightedRoundRobin"),
          order: t("pool.memberOrder"), members: t("pool.rotationMembers"), weight: t("pool.rotationWeight"),
          maxConcurrency: t("pool.rotationConcurrency"), unlimited: t("pool.unlimitedConcurrency"),
          requestsPerMinute: t("pool.requestsPerMinute"), noMinuteLimit: t("pool.noMinuteLimit"),
          minuteHeading: t("pool.minuteHeading"),
          memberRpm: name => t("pool.memberRpm", { name }),
          load: (active, slots) => t("pool.rotationLoad", { active, slots }),
          pressure: id => t(`pool.rotationPressure.${id}`),
          account: t("pool.accountMember"), source: t("pool.apiMember"),
          memberWeight: name => t("pool.memberWeight", { name }), memberConcurrency: name => t("pool.memberConcurrency", { name }),
          reorder: name => t("pool.reorderMember", { name }), moveUp: name => t("pool.moveMemberUp", { name }),
          moveDown: name => t("pool.moveMemberDown", { name }),
        }}
        feedback={errorKey || !available ? <FailureNotice message={t(errorKey || "common.unsupported")} />
          : queued ? <small>{t("pool.rotationPressure.queue")}: {queued}</small> : null} />
    </Dialog>
    {helpOpen && <Suspense fallback={null}><HelpTopicDialog topic="pool-rotation" onClose={() => setHelpOpen(false)} /></Suspense>}
  </>;
}
