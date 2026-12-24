import { memo } from "react";
import { sameRowProps } from "@shared/collections/sameSnapshot";
import { Cloud, ListMinus, Loader, Pencil, RefreshCw, UserRound } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import type { AccountSummary, CandidateRuntimeSnapshot, PoolRoutingMode } from "@/features/relay/api/types";
import { poolMemberKey, rotationModeName } from "@shared/pool/poolRotation";
import { useMemberClock } from "@/features/relay/hooks/useMemberClock";
import { ConnectionCardHeading } from "@shared/connections/ConnectionCardHeading";
import { ConnectionCardFrame } from "@shared/connections/ConnectionCardFrame";
import { sourceStatus } from "@shared/connections/connectionStatus";
import { SelectionControl } from "@shared/ui/SelectionCheck";
import { poolMemberDisplayStatus } from "./poolMembersModel";
import { accountStatusPresentation, cardIndicatorTone, operationalStatusTone } from "@/features/relay/accountStatus";
import { accountCardMetadata } from "@/features/relay/accountRoutes";
import { sourceErrorDetails, type SourceFailure } from "@/features/relay/components/sources/sourceError";
import { IconButton, StatusIcon, accountErrorLabel } from "@/features/relay/components/Ui";
import { AccountBody } from "@/features/relay/components/accounts/AccountBody";
import { AccountQuotaRefreshButton } from "@/features/relay/components/accounts/AccountQuotaRefreshButton";
import { AccountRouteBadges } from "@/features/relay/components/accounts/AccountRouteSelector";
import { candidateRetryHint } from "@/features/relay/poolFormatting";
import { activeRequestCount, upcomingModelRetries } from "@/features/relay/routingOrder";
import type { PoolMember } from "@/features/relay/poolHelpers";
import { SourceStatsPanel } from "@/features/relay/components/sources/SourceStatsPanel";
import type { SourceStatsState } from "@/features/relay/sourceStatsModel";
import { useAccountCardState } from "@/features/relay/state/relayStateContext";

type PoolMemberCardProps = {
  member: PoolMember;
  routes?: readonly AccountSummary[];
  routeBusy?: boolean;
  codexInterface: boolean;
  runtimeState: CandidateRuntimeSnapshot | undefined;
  selected: boolean;
  checked: boolean;
  onToggleSelected: (id: string) => void;
  isLastUsed: boolean;
  sourceState: SourceStatsState | undefined;
  rotationMode: PoolRoutingMode | null;
  onShowError: (failure: AccountSummary | SourceFailure) => void;
  onEdit: (id: string, focusCost?: boolean) => void;
  onRemove: (member: PoolMember, confirm: boolean) => void;
  onRefreshSource: ((id: string) => void) | undefined;
};

export const PoolMemberCard = memo(function PoolMemberCard({
  member,
  routes = [],
  routeBusy = false,
  codexInterface,
  runtimeState,
  selected,
  checked,
  onToggleSelected,
  isLastUsed,
  sourceState,
  rotationMode,
  onShowError,
  onEdit,
  onRemove,
  onRefreshSource,
}: PoolMemberCardProps) {
  const { t } = useTranslation();
  const { busy } = useAccountCardState();
  const nowMs = useMemberClock(routes, runtimeState);
  const metadata = member.kind === "account" ? accountCardMetadata(member, routes, nowMs) : null;
  const accountStatus = member.kind === "account" ? accountStatusPresentation(member, runtimeState, metadata?.quota, nowMs) : null;
  const statusKey = accountStatus?.status ?? poolMemberDisplayStatus(member, runtimeState);
  const statusTone = operationalStatusTone(statusKey);
  const identity = member.kind === "source" ? member.name : member.identityHint || member.label;
  const detail = member.kind === "source" ? member.baseUrl : member.label;
  const activeRequests = activeRequestCount(runtimeState);
  const isCurrent = activeRequests > 0;
  const modelRetries = upcomingModelRetries(runtimeState, nowMs);
  const displayedErrorCode = member.kind === "source" ? member.lastErrorCode?.trim() : accountStatus?.displayedErrorCode;
  const surfaceTone = member.kind === "source" && statusKey === "rotation"
    ? sourceStatus(member, runtimeState, nowMs).tone : accountStatus?.tone ?? statusTone;
  const indicatorTone = cardIndicatorTone(surfaceTone, runtimeState, nowMs, modelRetries.length > 0);
  const runtimeHint = candidateRetryHint(runtimeState, modelRetries, nowMs, t);
  const memberName = member.kind === "source" ? member.name : member.label;
  const editLabel = `${t("pool.editMember")}: ${memberName}`;
  const removeLabel = `${t("pool.removeMember")}: ${memberName}`;
  const removing = busy === `pool-remove-${member.id}`;
  const statusLabel = t(accountStatus?.statusLabelKey ?? `pool.memberStatus.${statusKey}`);
  const failure = member.kind === "source" ? sourceErrorDetails(displayedErrorCode, t, member.catalogIssue)
    : displayedErrorCode ? member : null;
  const errorLabel = failure && statusKey !== "paymentRequired"
    ? "summary" in failure ? failure.summary : accountErrorLabel(displayedErrorCode!, t) : null;
  const quotaStatusLabelKey = accountStatus?.quotaStatusLabelKey;
  const indicatorHint = (errorLabel
    ? [statusKey === "rotation" || statusKey === "unavailable" ? null : statusLabel, errorLabel, runtimeHint]
    : [quotaStatusLabelKey ? t(quotaStatusLabelKey) : null, statusLabel, runtimeHint]
  ).filter(Boolean).join(" · ");

  const icon = member.kind === "source" ? <Cloud aria-hidden /> : <UserRound aria-hidden />;
  return (
    <ConnectionCardFrame
      className={`pool-member-card${selected || checked ? " selected" : ""}${isCurrent ? " current" : ""}${isLastUsed ? " last-used" : ""}`}
      role="listitem"
      data-member-label={memberName}
      data-current={isCurrent ? "true" : "false"}
      data-last-used={isLastUsed ? "true" : "false"}
      data-member-kind={member.kind}
      data-selected={checked}
      footerClass="pool-member-card-footer" actionsClass="pool-member-actions" kind={member.kind}
      heading={<ConnectionCardHeading classes={{ header: "pool-member-card-header", identity: "pool-member-identity" }}
        icon={failure
          ? (
            <IconButton
              className="pool-member-kind-icon connection-card-indicator"
              data-status={indicatorTone}
              label={indicatorHint}
              icon={icon}
              onClick={() => onShowError(failure)}
            />
          )
          : (
            <StatusIcon
              className="pool-member-kind-icon connection-card-indicator"
              status={indicatorTone}
              label={[indicatorHint, codexInterface ? t("pool.codexInterfaceHint") : null].filter(Boolean).join(" · ")}
            >
              {icon}
            </StatusIcon>
          )}
        title={<strong
          className="pool-member-name"
          data-relay-tooltip={member.kind === "account" && identity !== detail ? `${identity} · ${detail}` : identity}
        >
          {identity}
        </strong>}
        details={<div className="pool-member-meta">
          {member.kind === "account"
            ? <AccountRouteBadges account={member} routes={routes} routeBusy={routeBusy} plan={metadata!.plan} nowMs={nowMs} />
            : <small data-relay-tooltip={detail}>{detail}</small>}
        </div>}
        actions={<SelectionControl label={t("accounts.select", { name: memberName })}
          tooltip={t(checked ? "accounts.deselect" : "accounts.select", { name: memberName })}
          checked={checked} disabled={Boolean(busy)} onChange={() => onToggleSelected(poolMemberKey(member))} />} />}
      actions={<>
        <IconButton
          className="danger"
          data-relay-context-action
          label={removeLabel}
          icon={removing ? <Loader className="spin" /> : <ListMinus aria-hidden />}
          disabled={removing}
          onClick={() => onRemove(member, true)}
          onContextMenu={(event) => {
            event.preventDefault();
            event.stopPropagation();
            onRemove(member, false);
          }}
        />
        {member.kind === "account" ? <AccountQuotaRefreshButton account={member} /> :
          <IconButton
            label={t("pool.refreshSourceStats")}
            icon={sourceState?.loading ? <Loader className="spin" /> : <RefreshCw aria-hidden />}
            disabled={!member.secretAvailable || sourceState?.loading}
            onClick={() => onRefreshSource?.(member.id)}
          />}
        <IconButton label={editLabel} icon={<Pencil aria-hidden />} aria-haspopup="dialog" onClick={() => onEdit(poolMemberKey(member))} />
      </>}
    >
      {member.kind === "account" ? (
        <AccountBody account={member} routes={routes} metadata={metadata!} status={accountStatus!} nowMs={nowMs}
          quotaClass="pool-member-card-quota" editCost={() => onEdit(poolMemberKey(member), true)} />
      ) : (<>
        <div className="pool-member-card-quota">
          <SourceStatsPanel source={member} {...(sourceState ? { state: sourceState } : {})} />
        </div>
        <div className="pool-member-context" data-kind="source">
          <div className="pool-member-runtime-meta">
            {rotationMode ? <div><span>{t("pool.operationMode")}</span><strong>{t(`pool.rotationModes.${rotationModeName(rotationMode)}`)}</strong></div> : null}
            <div><span>{t("pool.activeRequestCount")}</span><strong>{activeRequests}</strong></div>
          </div>
        </div>
      </>)}
    </ConnectionCardFrame>
  );
}, (before, after) => sameRowProps(before, after, ["member", "routes", "runtimeState"]));
