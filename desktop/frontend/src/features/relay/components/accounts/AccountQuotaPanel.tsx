import { CheckCheck, Clock3, Info, Loader, LogIn, RefreshCw } from "@shared/ui/Icons";
import { AccountQuotaSignIn } from "@shared/accounts/AccountCardBody";
import { useTranslation } from "react-i18next";
import { relayCommands } from "@/features/relay/api/commands";
import type { AccountSummary } from "@/features/relay/api/types";
import { accountMetadataPresentation, accountQuotaSignInOptions, accountRouteNames, linkedQuotaIssue } from "@/features/relay/accountRoutes";
import { type accountStatusPresentation, shouldOfferSiwcSignIn } from "@/features/relay/accountStatus";
import { useAccountSignIn } from "@/features/relay/hooks/useAccountSignIn";
import { accountCardAccess } from "@shared/connections/connectionStatus";
import { fullQuotaBasisPoints, isQuotaBasisPoints, quotaComplement } from "@shared/quota/quota";
import { formatCompactPercent } from "@shared/formatting/numberFormatting";
import { hasBaseQuotaCounters, isFastSupplementalQuota } from "@shared/quota/quotaFormatting";
import { QuotaStack } from "../ui/quota";
import { useAccountCardState } from "@/features/relay/state/relayStateContext";

/** Keeps quota and reauthentication state identical on every account card. */
export function AccountQuotaPanel({ account, routes, quotaSource, nowMs, presentation }: {
  account: AccountSummary;
  routes: readonly AccountSummary[];
  quotaSource: AccountSummary;
  nowMs: number;
  presentation: ReturnType<typeof accountStatusPresentation>;
}) {
  const { t, i18n } = useTranslation();
  const { quotaStatus, siwcLimit } = presentation;
  const { mode, runtimeReady, busy, perform, cardRefreshes } = useAccountCardState();
  const signIn = useAccountSignIn();
  const siwc = account.oauthClientKind === "siwc";
  const canAutomate = account.oauthClientKind === "excel_bps";
  const canOfferSignIn = mode === "local" && signIn.networkOnline && !!account.oauthClientKind
    && signIn.methods.includes(account.oauthClientKind);
  const access = accountCardAccess(quotaStatus, canOfferSignIn);
  if (access.signIn === "status") {
    return <div className="account-quota-refresh-state requires_reauth" role="status">
      <Info aria-hidden /><span>{t("accounts.quotaRefreshStatus.requires_reauth")}</span>
    </div>;
  }
  const signInRequired = access.signIn === "inline";
  const offerSiwcSignIn = canOfferSignIn && shouldOfferSiwcSignIn(account);
  const connectionSignIn = signInRequired || offerSiwcSignIn
    ? <button
      type="button"
      className={`account-quota-refresh-state is-action ${signInRequired ? "requires_reauth" : "failed is-suggestion"}`}
      disabled={signIn.active || (!signInRequired && Boolean(busy))}
      data-relay-tooltip={canAutomate ? t("accounts.automaticSignInShortcut") : undefined}
      onClick={() => signIn.reauthenticate(account)}
      onContextMenu={(event) => {
        if (!canAutomate) return;
        event.preventDefault();
        event.stopPropagation();
        signIn.reauthenticate(account, true);
      }}
    ><LogIn aria-hidden /><span>{signInRequired
      ? t("accounts.quotaRefreshStatus.requires_reauth")
      : t("accounts.signInAgainWith", { client: accountRouteNames.siwc })}</span></button>
    : null;
  if (signInRequired) return connectionSignIn;

  const { quota } = quotaSource;
  const ownQuota = quotaSource.id === account.id;
  const limits = mode === "local" && runtimeReady && !account.routeInactive
    ? presentation.limits.map(control => ({
      ...control,
      basisPoints: quotaComplement(control.basisPoints),
      save: (reserve: number) => perform(`account-quota-limit-${account.id}-${control.window}`, () =>
        relayCommands.setAccountQuotaLimit({
          accountId: account.id, window: control.window, basisPoints: quotaComplement(reserve), expectedBasisPoints: control.basisPoints,
          ...(control.fresh && !ownQuota ? { expectedQuotaSourceAccountId: quotaSource.id } : {}),
        }), undefined, { uiLock: false, refreshOnError: true }),
    }))
    : [];
  const hasQuota = siwc
    ? hasBaseQuotaCounters(quota)
    : quota.primary || quota.secondary || quota.supplemental?.some((window) => !isFastSupplementalQuota(window));
  const issue = !hasQuota && siwc ? linkedQuotaIssue(account, routes, nowMs) : null;
  const status = cardRefreshes.get(account.id) === "pending" ? "refreshing" : issue ?? quotaStatus;
  // The linked quota reader has its own authorization, independent of SIWC model discovery.
  const options = !hasQuota && !issue && canOfferSignIn && siwc && !account.routeInactive
    && account.secretAvailable && !account.recoveryRequired
    ? accountQuotaSignInOptions(account, routes, nowMs).filter(({ kind }) => signIn.methods.includes(kind)) : [];
  const quotaSignIn = options.length > 0 ? <AccountQuotaSignIn title={t("accounts.quotaSignIn")}
    disabled={Boolean(busy) || signIn.active || status === "refreshing"}
    options={options.map(({ kind, saved }) => ({
      method: kind, saved: !!saved,
      label: t(saved ? "accounts.signInAgainWith" : "accounts.quotaSignInWith", { client: accountRouteNames[kind] }),
      start: () => signIn.start(kind, { accountId: account.id, readerId: saved?.id }),
    }))} /> : null;
  if (hasQuota || limits.length > 0) {
    const reading = hasQuota ? accountMetadataPresentation(quotaSource, "quota", nowMs, t, i18n.language) : null;
    const reference = !ownQuota || reading?.stale ? reading : null;
    // SIWC retry belongs to the status icon. Keep the reader's exact estimate in the tooltip.
    const estimate = reference && siwcLimit
      ? [quota.primary, quota.secondary].find(window => window?.windowMinutes === 300)?.availableBasisPoints
      : null;
    const hint = reference && isQuotaBasisPoints(estimate)
      ? `${reference.hint} · ${t("quota.linkedEstimate", {
        percent: formatCompactPercent(estimate / fullQuotaBasisPoints, i18n.language, 2),
      })}` : reference?.hint;
    return <>
      {connectionSignIn}
      <QuotaStack key={`${account.id}:${quotaSource.id}:${account.quotaLimitSourceAccountId ?? ""}`} snapshot={quota}
        hint={hint} stale={reference?.stale ?? false} limits={limits} />
      {quotaSignIn}
    </>;
  }

  if (quotaSignIn) return <>{connectionSignIn}{quotaSignIn}</>;

  const icon = status === "not_available"
    ? <Info aria-hidden />
    : status === "refreshing"
    ? <Loader className="spin" />
    : status === "updated"
      ? <CheckCheck aria-hidden />
      : status === "failed"
        ? <RefreshCw aria-hidden />
        : <Clock3 aria-hidden />;
  const waiting = presentation.status === "quotaWait" || account.quota.limitReached || account.routingBlockReason === "quota_exhausted";
  return <>
    {connectionSignIn}
    <div className={`account-quota-refresh-state ${status}`} role="status">{waiting ? <Clock3 aria-hidden /> : icon}<span>{waiting ? t("pool.memberStatus.quotaWait") : t(`accounts.quotaRefreshStatus.${status}`)}</span></div>
  </>;
}
