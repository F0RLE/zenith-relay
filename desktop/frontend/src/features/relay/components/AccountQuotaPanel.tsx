import { CheckCheck, Clock3, Info, Loader2, LogIn, RefreshCw } from "lucide-react";
import { useId } from "react";
import { useTranslation } from "react-i18next";
import { relayCommands } from "../api/commands";
import type { AccountSummary } from "../api/types";
import { accountQuotaRefreshState, canDisplayAccountQuota } from "../accountStatus";
import { accountMetadataPresentation, accountRouteConnections, preferredAccountRouteConnection } from "../accountRoutes";
import { useAccountSignIn } from "../hooks/useAccountSignIn";
import { fullQuotaBasisPoints } from "../../../../../../shared/frontend/quota";
import { hasBaseQuotaCounters, isFastSupplementalQuota } from "../../../../../../shared/frontend/quotaFormatting";
import { Button, QuotaStack } from "./Ui";
import { useRelayState } from "../state/RelayStateProvider";

const quotaSignInKinds = ["excel_bps", "codex"] as const;

function quotaSignInOptions(account: AccountSummary, accounts: readonly AccountSummary[]) {
  const connections = accountRouteConnections(account, accounts);
  return quotaSignInKinds
    .map((kind) => ({ kind, saved: preferredAccountRouteConnection(connections, kind) }))
    .filter(({ saved }) => {
      if (!saved) return true;
      if (saved.recoveryRequired) return false;
      const status = accountQuotaRefreshState(saved);
      return status === "requires_reauth"
        || (status === "failed" && saved.quota.error?.code === "quota_unauthorized");
    });
}

function QuotaSignIn({ account, options }: { account: AccountSummary; options: ReturnType<typeof quotaSignInOptions> }) {
  const { t } = useTranslation();
  const { busy } = useRelayState();
  const signIn = useAccountSignIn();
  const labelId = useId();
  return <>
    <div className="account-quota-sign-in" role="group" aria-labelledby={labelId}>
      <span className="account-quota-refresh-state" id={labelId}><LogIn aria-hidden />{t("accounts.quotaSignIn")}</span>
      <div className="account-quota-sign-in-actions">
        {options.map(({ kind, saved }) => {
          const client = kind === "excel_bps" ? "Excel" : t("accounts.oauthCodex");
          return <Button
            key={kind}
            aria-label={t("accounts.quotaSignInWith", { client })}
            disabled={Boolean(busy) || Boolean(signIn.dialogs)}
            onClick={() => saved ? signIn.reauthenticate(saved) : signIn.startRoute(account, kind, false, "quota")}
          >{client}</Button>;
        })}
      </div>
    </div>
    {signIn.dialogs}
  </>;
}

/** Keeps quota and reauthentication state identical on every account card. */
export function AccountQuotaPanel({ account, quotaSource, nowMs, quotaWaiting, onReauthenticate }: {
  account: AccountSummary;
  quotaSource: AccountSummary;
  nowMs: number;
  quotaWaiting: boolean;
  onReauthenticate: (account: AccountSummary, automatic?: boolean) => void;
}) {
  const { t, i18n } = useTranslation();
  const { mode, runtime, runtimeReady, perform } = useRelayState();
  const accounts = runtime?.accounts ?? [];
  const canAutomate = account.oauthClientKind === "excel_bps";
  const status = accountQuotaRefreshState(account);

  if (status === "requires_reauth") {
    return <button type="button" className="account-quota-refresh-state requires_reauth is-action" data-relay-tooltip={canAutomate ? t("accounts.automaticSignInShortcut") : undefined} onClick={() => onReauthenticate(account)} onContextMenu={(event) => {
      if (!canAutomate) return;
      event.preventDefault();
      event.stopPropagation();
      onReauthenticate(account, true);
    }}><LogIn aria-hidden /><span>{t("accounts.quotaRefreshStatus.requires_reauth")}</span></button>;
  }

  const { quota } = quotaSource;
  const ownQuota = quotaSource.id === account.id;
  const usesLimitSource = quotaSource.id === (account.quotaLimitSourceAccountId ?? account.id);
  const limits = mode === "local" && runtimeReady && !account.routeInactive
    ? (account.quotaLimitControls ?? []).flatMap(control => {
      const fresh = usesLimitSource && (control.confirmedUntilMs ?? 0) > nowMs;
      if (!fresh && control.basisPoints === fullQuotaBasisPoints) return [];
      return [{
        control: usesLimitSource ? control : { window: control.window, basisPoints: control.basisPoints },
        fresh,
        save: (basisPoints: number) => perform(`account-quota-limit-${account.id}-${control.window}`, () =>
          relayCommands.setAccountQuotaLimit({
            accountId: account.id, window: control.window, basisPoints, expectedBasisPoints: control.basisPoints,
            ...(fresh && !ownQuota ? { expectedQuotaSourceAccountId: quotaSource.id } : {}),
          }), undefined, { uiLock: false, refreshOnError: true }),
      }];
    })
    : [];
  const hasQuota = account.oauthClientKind === "siwc"
    ? hasBaseQuotaCounters(quota)
    : quota.primary || quota.secondary || quota.supplemental?.some((window) => !isFastSupplementalQuota(window));
  if (hasQuota || limits.length) {
    const reference = !ownQuota
      ? accountMetadataPresentation(quotaSource, "quota", nowMs, t, i18n.language)
      : null;
    return <QuotaStack key={`${account.id}:${quotaSource.id}:${account.quotaLimitSourceAccountId ?? ""}`} snapshot={quota} nowMs={nowMs} concise hint={reference?.hint} stale={reference?.stale ?? false} limits={limits} />;
  }

  if (mode === "local" && status === "not_available" && account.oauthClientKind === "siwc" && !quotaWaiting
    && canDisplayAccountQuota(account) && !account.routeInactive
    && account.routingBlockReason !== "quota_exhausted") {
    const options = quotaSignInOptions(account, accounts);
    if (options.length) return <QuotaSignIn account={account} options={options} />;
  }

  const icon = status === "not_available"
    ? <Info aria-hidden />
    : status === "refreshing"
    ? <Loader2 className="spin" aria-hidden />
    : status === "updated"
      ? <CheckCheck aria-hidden />
      : status === "failed"
        ? <RefreshCw aria-hidden />
        : <Clock3 aria-hidden />;
  return <div className={`account-quota-refresh-state ${status}`} role="status">{icon}<span>{account.quota.limitReached ? t("pool.memberStatus.quotaWait") : t(`accounts.quotaRefreshStatus.${status}`)}</span></div>;
}
