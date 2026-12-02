import { Check, Cloud, ListMinus, Loader2, Pencil, RefreshCw, Square, UserRound } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { AccountSummary, CandidateRuntimeSnapshot, PoolRoutingMode } from "../../api/types";
import { rotationModeName } from "./rotationModes";
import { poolMemberDisplayStatus } from "./poolMembersModel";
import { accountQuotaRefreshState, accountStatusLabelKey, accountSurfaceTone, currentAccountErrorCode, operationalStatusTone, transientCandidateTone } from "../../accountStatus";
import { refreshOneAccountQuota } from "../../accountQuotaRefresh";
import { accountCardMetadata } from "../../accountRoutes";
import { ResetCreditsControl } from "../../components/ResetCreditsControl";
import { IconButton, StatusIcon, accountErrorLabel } from "../../components/Ui";
import { AccountValueStrip } from "../../components/AccountValueStrip";
import { AccountProviderQuotaStrip } from "../../components/AccountProviderQuotaStrip";
import { AccountQuotaPanel } from "../../components/AccountQuotaPanel";
import { AccountSubscriptionLine } from "../../components/AccountSubscriptionLine";
import { AccountTokenExpiry } from "../../components/AccountTokenExpiry";
import { AccountRouteBadges } from "../../components/AccountRouteSelector";
import { candidateRetryHint } from "../../poolFormatting";
import { activeRequestCount, upcomingModelRetries } from "../../routingOrder";
import type { PoolMember } from "../../poolHelpers";
import { SourceStatsPanel } from "../../components/SourceStatsPanel";
import type { SourceStatsState } from "../../sourceStatsModel";
import { useRelayState } from "../../state/relayStateContext";

type PoolMemberCardProps = {
  member: PoolMember;
  nowMs: number;
  runtimeState: CandidateRuntimeSnapshot | undefined;
  selected: boolean;
  checked: boolean;
  onToggleSelected: () => void;
  isLastUsed: boolean;
  sourceState: SourceStatsState | undefined;
  rotationMode: PoolRoutingMode | null;
  canRefreshQuota: boolean;
  onShowError: (account: AccountSummary) => void;
  onEdit: () => void;
  onRemove: () => void;
  onConfirmRemove: () => void;
  onRefreshSource: () => void;
  onReauthenticate: (account: AccountSummary, automatic?: boolean) => void;
};

export function PoolMemberCard({
  member,
  nowMs,
  runtimeState,
  selected,
  checked,
  onToggleSelected,
  isLastUsed,
  sourceState,
  rotationMode,
  canRefreshQuota,
  onShowError,
  onEdit,
  onRemove,
  onConfirmRemove,
  onRefreshSource,
  onReauthenticate,
}: PoolMemberCardProps) {
  const { t } = useTranslation();
  const { mode, runtime, perform, refresh, busy, accountValueVisible, codexPoolOauthSelection } = useRelayState();
  const metadata = member.kind === "account" ? accountCardMetadata(member, runtime?.accounts ?? [], nowMs) : null;
  const statusKey = poolMemberDisplayStatus(member, runtimeState);
  const statusTone = statusKey === "draining" ? "disabled"
    : statusKey === "cooldown" || statusKey === "busy" ? "warning" : operationalStatusTone(statusKey);
  const quotaStatus = member.kind === "account" ? accountQuotaRefreshState(member) : "updated";
  const errorCode = member.kind === "account" ? currentAccountErrorCode(member) : null;
  const displayedErrorCode = quotaStatus === "refreshing" ? null : errorCode;
  const codexInterface = member.kind === "account" && codexPoolOauthSelection === member.id;
  const identity = member.kind === "source" ? member.name : member.identityHint || member.label;
  const detail = member.kind === "source" ? member.baseUrl : member.label;
  const activeRequests = activeRequestCount(runtimeState);
  const isCurrent = activeRequests > 0;
  const modelRetries = upcomingModelRetries(runtimeState, nowMs);
  const memberErrorCode = member.kind === "source" ? member.lastErrorCode?.trim() : errorCode;
  const visibleMemberErrorCode = member.kind === "source" ? memberErrorCode : displayedErrorCode;
  const runtimeTone = statusKey === "rotation"
    ? member.kind === "source"
      ? transientCandidateTone(runtimeState, nowMs, true)
      : modelRetries.length > 0
        ? "warning"
        : transientCandidateTone(runtimeState, nowMs, false)
    : null;
  const surfaceTone = member.kind === "account"
    ? accountSurfaceTone(member, undefined, runtimeState)
    : visibleMemberErrorCode ? "error" : statusTone;
  const indicatorTone = statusKey === "disabled" || statusKey === "draining" || statusKey === "cooldown" || statusKey === "busy" || statusKey === "unavailable"
    ? statusTone
    : surfaceTone === "ready" ? runtimeTone ?? statusTone : surfaceTone;
  const runtimeHint = runtimeState?.linkedQuotaWait ? undefined : candidateRetryHint(runtimeState, modelRetries, nowMs, t);
  const memberName = member.kind === "source" ? member.name : member.label;
  const editLabel = `${t("pool.editMember")}: ${memberName}`;
  const removeLabel = `${t("pool.removeMember")}: ${memberName}`;
  const removing = busy === `pool-remove-${member.id}`;
  const statusLabel = t(member.kind === "account" ? accountStatusLabelKey(member, statusKey, runtimeState) : `pool.memberStatus.${statusKey}`);
  const errorLabel = visibleMemberErrorCode
    ? member.kind === "account" ? accountErrorLabel(visibleMemberErrorCode, t) : t("pool.runtimeError", { code: visibleMemberErrorCode })
    : null;
  const indicatorLabel = errorLabel
    ? statusKey === "rotation" || statusKey === "unavailable" ? errorLabel : `${statusLabel} · ${errorLabel}`
    : quotaStatus === "updated" || quotaStatus === "not_available" ? statusLabel : `${t(`accounts.quotaRefreshStatus.${quotaStatus}`)} · ${statusLabel}`;
  const indicatorHint = [indicatorLabel, runtimeHint].filter(Boolean).join(" · ");

  return (
    <article
      className={`pool-member-card${selected || checked ? " selected" : ""}${isCurrent ? " current" : ""}${isLastUsed ? " last-used" : ""}`}
      role="listitem"
      data-member-label={memberName}
      data-current={isCurrent ? "true" : "false"}
      data-last-used={isLastUsed ? "true" : "false"}
      data-member-kind={member.kind}
      data-selected={checked}
    >
      <header className="pool-member-card-header">
        {member.kind === "account" && displayedErrorCode
          ? (
            <IconButton
              className="pool-member-kind-icon"
              data-status={indicatorTone}
              label={indicatorHint}
              icon={<UserRound aria-hidden />}
              onClick={() => onShowError(member)}
            />
          )
          : (
            <StatusIcon
              className="pool-member-kind-icon"
              status={indicatorTone}
              label={[indicatorHint, codexInterface ? t("pool.codexInterfaceHint") : null].filter(Boolean).join(" · ")}
              showTooltip={!(member.kind === "source" && visibleMemberErrorCode)}
            >
              {member.kind === "source" ? <Cloud aria-hidden /> : <UserRound aria-hidden />}
            </StatusIcon>
          )}
        <div className="pool-member-identity">
          <strong
            className="pool-member-name"
            data-relay-tooltip={member.kind === "account" && identity !== detail ? `${identity} · ${detail}` : identity}
          >
            {identity}
          </strong>
          <div className="pool-member-meta">
            {member.kind === "account"
              ? <AccountRouteBadges account={member} plan={metadata!.plan} nowMs={nowMs} />
              : <small data-relay-tooltip={detail}>{detail}</small>}
          </div>
        </div>
        <div className="account-card-header-actions">
          <IconButton className="account-select-button"
            label={t(checked ? "accounts.deselect" : "accounts.select", { name: memberName })}
            icon={checked ? <Check aria-hidden /> : <Square aria-hidden />}
            aria-pressed={checked} disabled={Boolean(busy)} onClick={onToggleSelected} />
        </div>
      </header>
      <div className={`pool-member-card-quota${member.kind === "account" ? " compact-quota-layout" : ""}`}>
        {member.kind === "account"
          ? <AccountQuotaPanel account={member} quotaSource={metadata!.quota} nowMs={nowMs} quotaWaiting={statusKey === "quotaWait"} onReauthenticate={onReauthenticate} />
          : <SourceStatsPanel source={member} {...(sourceState ? { state: sourceState } : {})} />}
        {mode === "local" && member.kind === "account" ? <ResetCreditsControl account={member} onCompleted={() => refresh()} /> : null}
      </div>
      {member.kind === "account" ? <AccountProviderQuotaStrip account={member} /> : null}
      {member.kind === "account" ? (
        <>
          <AccountTokenExpiry account={member} nowMs={nowMs} />
          <AccountSubscriptionLine accountId={member.id} source={metadata!.subscription} nowMs={nowMs} />
        </>
      ) : (
        <div className="pool-member-context" data-kind="source">
          <div className="pool-member-runtime-meta">
            {rotationMode ? <div><span>{t("pool.operationMode")}</span><strong>{t(`pool.rotationModes.${rotationModeName(rotationMode)}`)}</strong></div> : null}
            <div><span>{t("pool.activeRequestCount")}</span><strong>{activeRequests}</strong></div>
          </div>
        </div>
      )}
      {member.kind === "account" && accountValueVisible ? <AccountValueStrip account={member} /> : null}
      <footer className="pool-member-card-footer" data-kind={member.kind}>
        <div className="pool-member-actions">
          <IconButton
            className="danger"
            data-relay-context-action
            label={removeLabel}
            icon={removing ? <Loader2 className="spin" aria-hidden /> : <ListMinus aria-hidden />}
            disabled={removing}
            onClick={onConfirmRemove}
            onContextMenu={(event) => {
              event.preventDefault();
              event.stopPropagation();
              onRemove();
            }}
          />
          {member.kind === "source" ? (
            <IconButton
              label={t("pool.refreshSourceStats")}
              icon={sourceState?.loading ? <Loader2 className="spin" aria-hidden /> : <RefreshCw aria-hidden />}
              disabled={!member.secretAvailable || sourceState?.loading}
              onClick={onRefreshSource}
            />
          ) : null}
          {member.kind === "account" ? (
            <IconButton
              label={t("accounts.refreshQuota")}
              icon={busy === `pool-account-quota-${member.id}`
                ? <Loader2 className="spin" aria-hidden />
                : <RefreshCw aria-hidden />}
              disabled={!canRefreshQuota || !member.secretAvailable || busy === `pool-account-quota-${member.id}`}
              onClick={() => void perform(
                `pool-account-quota-${member.id}`,
                () => refreshOneAccountQuota(mode, member.id),
                "feedback.refreshed",
                { backgroundRefresh: true },
              )}
            />
          ) : null}
          <IconButton label={editLabel} icon={<Pencil aria-hidden />} aria-haspopup="dialog" onClick={onEdit} />
        </div>
      </footer>
    </article>
  );
}
