import { memo, useRef, useState } from "react";
import { sameRowProps } from "@shared/collections/sameSnapshot";
import { useMemberClock } from "@/features/relay/hooks/useMemberClock";
import { connectionActions } from "@shared/connections/connectionActions";
import {
  Download,
  ExternalLink,
  FileText,
  History,
  ListMinus,
  ListPlus,
  LogIn,
  Network,
  Pencil,
  ShieldAlert,
  TriangleAlert,
  UserRound,
} from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { ConnectionCard } from "./ConnectionCard";
import { relayCommands } from "@/features/relay/api/commands";
import type { AccountSummary, CandidateRuntimeSnapshot } from "@/features/relay/api/types";
import { accountStatusPresentation, canLaunchCodexAccount, cardIndicatorTone } from "@/features/relay/accountStatus";
import { accountCardMetadata } from "@/features/relay/accountRoutes";
import {
  ActionMenu,
  ActionMenuItem,
  Dialog,
  IconButton,
  StatusIcon,
  accountErrorLabel,
  useConfirm,
} from "@/features/relay/components/Ui";
import { AccountBody } from "@/features/relay/components/accounts/AccountBody";
import { accountCardAccess } from "@shared/connections/connectionStatus";
import { AccountQuotaRefreshButton } from "@/features/relay/components/accounts/AccountQuotaRefreshButton";
import { candidateRetryHint } from "@/features/relay/poolFormatting";
import { upcomingModelRetries } from "@/features/relay/routingOrder";
import { useAccountSignIn } from "@/features/relay/hooks/useAccountSignIn";
import { canAccountJoinPool, updatePoolMembership } from "@/features/relay/poolMembership";
import { useAccountCardState } from "@/features/relay/state/relayStateContext";
import { usePendingFlag } from "@shared/hooks/usePendingFlag";
import { accountParticipates } from "./accountTableModel";
import { AccountLoginNotes } from "@/features/relay/components/accounts/AccountLoginNotes";
import { PoolMemberEditor } from "@/features/relay/components/PoolMemberEditor";
import { AccountRouteBadges } from "@/features/relay/components/accounts/AccountRouteSelector";
import { useConnectionAccountRemoval } from "./accountRemoval";

type AccountCardProps = {
  account: AccountSummary;
  routes: readonly AccountSummary[];
  routeBusy: boolean;
  selected: boolean;
  runtimeState: CandidateRuntimeSnapshot | undefined;
  onToggleSelected: (accountId: string) => void;
  onShowError: (account: AccountSummary) => void;
  onProxy: (account: AccountSummary) => void;
  onExport: (accountIds: string[], anchor: HTMLElement) => void;
};

export const AccountCard = memo(function AccountCard({
  account,
  routes,
  routeBusy,
  selected,
  runtimeState,
  onToggleSelected,
  onShowError,
  onProxy,
  onExport,
}: AccountCardProps) {
  const { t } = useTranslation();
  const signIn = useAccountSignIn();
  const [notesOpen, setNotesOpen] = useState(false);
  const [editor, setEditor] = useState<"models" | "cost" | null>(null);
  const confirm = useConfirm();
  const membershipPending = useRef(false);
  const { mode, codexTextModelsEnabled, perform, activateCodexProfile, busy, accountIdentitiesVisible } = useAccountCardState();
  const nowMs = useMemberClock(routes, runtimeState);
  const metadata = accountCardMetadata(account, routes, nowMs);
  const { remove, openDeleteMenu, permanentDeleteMenu } = useConnectionAccountRemoval();
  const participation = usePendingFlag(accountParticipates(account));
  const enabledFlag = usePendingFlag(account.enabled);
  const participates = participation.checked;
  const accountEnabled = enabledFlag.checked;
  const status = accountStatusPresentation(account, runtimeState, metadata.quota, nowMs);
  const { recoveryRequired, quotaStatus, status: operationalStatus, tone: surfaceTone } = status;
  const showNotes = mode === "local" && !recoveryRequired && account.secretAvailable;
  const operationalLabel = recoveryRequired ? t("accounts.recoveryRequiredHint") : t(status.statusLabelKey);
  const modelRetries = upcomingModelRetries(runtimeState, nowMs);
  const runtimeHint = candidateRetryHint(runtimeState, modelRetries, nowMs, t);
  const proxyLabel = account.proxyAvailable === false && account.proxyMode === "direct" ? t("proxies.modes.blocked") : t(`proxies.modes.${account.proxyMode ?? "direct"}`);
  const poolActionLabel = participates ? t("accounts.excludeFromPool") : t(account.oauthClientKind === "codex" && !codexTextModelsEnabled ? "accounts.includeImagesInPool" : "accounts.includeInPool");
  const { displayedErrorCode } = status;
  const access = accountCardAccess(quotaStatus, showNotes && !!account.oauthClientKind
    && signIn.methods.includes(account.oauthClientKind));
  const canLaunch = canLaunchCodexAccount(account);
  const indicatorTone = cardIndicatorTone(surfaceTone, runtimeState, nowMs, modelRetries.length > 0);
  const indicatorLabel = [
    status.clientAuthRequired ? t("accounts.clientAuthWarning") : null,
    status.quotaStatusLabelKey ? t(status.quotaStatusLabelKey) : null,
    operationalLabel,
    runtimeHint,
  ].filter(Boolean).join(" · ");
  const errorLabel = displayedErrorCode ? accountErrorLabel(displayedErrorCode, t) : null;
  const issue = status.issueLabelKey && t(status.issueLabelKey);
  const errorIndicatorLabel = [
    operationalStatus === "rotation" || operationalStatus === "unavailable" ? null : operationalLabel,
    errorLabel,
    runtimeHint,
  ].filter(Boolean).join(" · ");

  const updateParticipation = async (participate: boolean) => {
    if (membershipPending.current || participation.saving || (participate && !canAccountJoinPool(account))) return;
    membershipPending.current = true;
    try {
      const save = perform(
        `pool-${account.id}`,
        () => updatePoolMembership(mode, { accountIds: [account.id], sourceIds: [], inPool: participate }),
        "feedback.saved",
        { backgroundRefresh: true, uiLock: false },
      );
      participation.select(participate, () => save);
      await save;
    } finally {
      membershipPending.current = false;
    }
  };
  const recoverLocally = async () => {
    if (!await confirm(t("accounts.localRecoveryConfirm", { name: account.label }), {
      title: t("accounts.localRecovery"),
      confirmLabel: t("accounts.localRecoveryAction"),
      danger: true,
    })) return;
    await perform(`recover-account-${account.id}`, () => relayCommands.recoverLocalAccount(account.id), "feedback.accountRecoveredLocally", { backgroundRefresh: true });
  };
  const setEnabled = (enabled: boolean) => enabledFlag.select(enabled, () => perform(
    `enable-${account.id}`,
    () => relayCommands.setAccountEnabled(account.id, enabled),
    "feedback.saved",
    { backgroundRefresh: true, uiLock: false },
  ));
  const deleteAccount = (permanently = false) => remove([account.id], permanently, `delete-${account.id}`, recoveryRequired);

  return (
    <>
      <ConnectionCard
        label={account.label}
        identityVisible={accountIdentitiesVisible}
        selected={selected}
        onToggleSelected={() => onToggleSelected(account.id)}
        icon={displayedErrorCode
          ? (
            <IconButton
              className="account-kind-icon connection-card-indicator"
              data-status={indicatorTone}
              label={errorIndicatorLabel}
              icon={<TriangleAlert aria-hidden />}
              aria-haspopup="dialog"
              onClick={() => onShowError(account)}
            />
          )
          : (
            <StatusIcon className="account-kind-icon connection-card-indicator" status={indicatorTone} label={indicatorLabel}>
              <UserRound aria-hidden />
            </StatusIcon>
          )}
        details={<div className="account-identity-meta">
          <AccountRouteBadges account={account} routes={routes} routeBusy={routeBusy} plan={metadata.plan} nowMs={nowMs} />
        </div>}
        menu={
          <ActionMenu className="account-row-menu">
            {showNotes ? (
              <ActionMenuItem icon={<FileText />} onClick={() => setNotesOpen(true)}>
                {t("accounts.loginDetails")}
              </ActionMenuItem>
            ) : null}
            {access.signIn === "menu" ? (
              <ActionMenuItem icon={<LogIn aria-hidden />} disabled={Boolean(busy) || signIn.active} onClick={() => signIn.reauthenticate(account)}>
                {t("accounts.signInAgain")}
              </ActionMenuItem>
            ) : null}
            {recoveryRequired ? (
              <ActionMenuItem danger icon={<History />} disabled={busy === `recover-account-${account.id}`} onClick={() => void recoverLocally()}>
                {t("accounts.localRecovery")}
              </ActionMenuItem>
            ) : null}
            <ActionMenuItem
              icon={<Network aria-hidden />}
              disabled={recoveryRequired}
              onClick={() => onProxy(account)}
            >
              {t("proxies.proxy")}: {proxyLabel}
            </ActionMenuItem>
            <ActionMenuItem
              icon={<Download aria-hidden />}
              disabled={!account.secretAvailable && !routes.some((connection) => connection.secretAvailable)}
              aria-haspopup="menu"
              onClick={event => {
                const anchor = event.currentTarget.closest("details")?.querySelector("summary");
                if (anchor) onExport([account.id], anchor);
              }}
            >
              {t("accounts.exportOne", { name: account.label })}
            </ActionMenuItem>
            {!recoveryRequired ? (
              <ActionMenuItem icon={accountEnabled ? connectionActions.pause : connectionActions.resume} disabled={enabledFlag.saving} onClick={() => { void setEnabled(!accountEnabled); }}>
                {accountEnabled ? t("common.disable") : t("common.enable")}
              </ActionMenuItem>
            ) : null}
            <ActionMenuItem
              danger icon={connectionActions.trash} disabled={Boolean(busy)}
              data-relay-context-action
              title={t("trash.deleteHint")}
              onClick={() => void deleteAccount()}
              onContextMenu={(event) => openDeleteMenu(event, () => void deleteAccount(true))}
            >
              {t("common.delete")}
            </ActionMenuItem>
          </ActionMenu>
        }
        actions={<>
          {recoveryRequired ? (
            <IconButton label={t("accounts.recoveryRequiredHint")} icon={<ShieldAlert aria-hidden />} disabled />
          ) : participates || canAccountJoinPool(account) ? (
            <IconButton
              className={participates ? "danger" : ""}
              label={poolActionLabel}
              icon={participates ? <ListMinus aria-hidden /> : <ListPlus aria-hidden />}
              disabled={participation.saving}
              onClick={() => void updateParticipation(!participates)}
            />
          ) : null}
          <AccountQuotaRefreshButton account={account} />
          {mode === "local" && !recoveryRequired && <IconButton
            label={t("pool.editMember")} icon={<Pencil aria-hidden />} aria-haspopup="dialog"
            onClick={() => setEditor("models")} />}
          {mode === "local" && account.oauthClientKind !== "excel_bps" && account.oauthClientKind !== "siwc" ? (
            <IconButton
              label={t("accounts.launchAccount")}
              icon={<ExternalLink />}
              disabled={!canLaunch || busy === `launch-account-${account.id}`}
              title={recoveryRequired
                ? t("accounts.recoveryRequiredHint")
                : !account.secretAvailable
                  ? t("accounts.credentialsUnavailable")
                  : !account.enabled
                    ? t("common.disabled")
                  : !canLaunch
                    ? accountErrorLabel(status.errorCode ?? account.routingBlockReason ?? "auth_requires_reauth", t)
                    : t("accounts.launchAccount")}
              onClick={() => void activateCodexProfile(
                `launch-account-${account.id}`,
                () => relayCommands.launchCodexAccount(account.id),
                true,
              )}
            />
          ) : null}
        </>}
      >
        <AccountBody account={account} routes={routes} metadata={metadata} status={status} nowMs={nowMs}
          quotaClass="account-card-quota" editCost={() => setEditor("cost")}
          issue={issue && <button type="button" className="account-issue" data-status={indicatorTone}
            aria-haspopup="dialog" onClick={() => onShowError(account)}>{issue}</button>} />
      </ConnectionCard>
      {permanentDeleteMenu}
      {editor && <PoolMemberEditor member={{ ...account, kind: "account" }} focusCost={editor === "cost"} onClose={() => setEditor(null)} />}
      {showNotes && notesOpen && <AccountLoginNotes accountId={account.id} renderDialog={(actions, fields) =>
        <Dialog className="account-login-dialog" title={t("accounts.loginDetails")}
          headerActions={actions} onClose={() => setNotesOpen(false)}>{fields}</Dialog>
      } />}
    </>
  );
}, (a, b) => sameRowProps(a, b, ["account", "routes", "runtimeState"]));
