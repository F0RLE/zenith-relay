import type { ReactNode } from "react";
import { AccountCardBody, AccountCardValues, AccountTokenLine } from "@shared/accounts/AccountCardBody";
import { accountUsageHint } from "@shared/accounts/accountEconomics";
import { accountCardAccess } from "@shared/connections/connectionStatus";
import { quotaMeterReading } from "@shared/quota/quotaFormatting";
import { useRelativeTimeClock } from "@shared/hooks/useRelativeTimeClock";
import { matchQuotaLimitControls } from "@shared/quota/quotaLimitControls";
import { accountTimestampFormatter, validAccountTimestamp } from "@shared/accounts/accountSubscription";
import { accountSignInMethods, type AccountSignInMethod } from "@shared/accounts/sign-in/accountSignInMethods";
import type { QuotaWindow } from "@shared/quota/quota";
import { Calendar } from "@/components/Icons";
import type { OwnerAccountPresentation } from "./accountPresentation";
import { ownerAccountValue, ownerQuotaWindows, ownerRemainingTime } from "./accountPresentation";
import { OwnerQuotaLimit, type OwnerQuotaControl } from "./OwnerQuotaLimit";
import { ResourceMeterTrack } from "../connections/ResourceMeterTrack";
import { useLocale } from "@/i18n/LocaleProvider";

const statusLabels = {
  pending: "account.quotasNotReceivedYet", updated: "account.limitsNotReported", refreshing: "account.refreshingQuotas",
  failed: "account.couldNotRefreshQuotas", requires_reauth: "account.authorizationError", not_available: "account.quotasUnavailable",
} as const;

type AccountBodyProps = {
  account?: OwnerAccountPresentation | undefined; nowMs: number; valuesVisible?: boolean;
  active?: boolean;
  renewingToken?: boolean;
  editCost?: (() => void) | undefined;
  quotaControls?: readonly OwnerQuotaControl[];
  emptyQuotaAction?: ReactNode;
  emptyQuotaLabel?: string | undefined;
  quotaReference?: { hint: string; stale: boolean } | undefined;
  subscriptionReference?: { method: AccountSignInMethod; observedAtMs: number | null } | undefined;
};

/** Same section order as Desktop AccountCard and PoolMemberCard. */
export function OwnerAccountBody({ account, nowMs, active, renewingToken = false, valuesVisible = true, quotaControls = [],
  emptyQuotaAction, emptyQuotaLabel, quotaReference, subscriptionReference, editCost }: AccountBodyProps) {
  const { t, locale } = useLocale();
  const status = account?.quotaStatus ?? "pending";
  const { showQuota } = accountCardAccess(status);
  const { reported, detached } = matchQuotaLimitControls(ownerQuotaWindows(account, locale), showQuota ? quotaControls : []);
  const fixedTime = active ? undefined : nowMs;
  const value = valuesVisible && ownerAccountValue(account, nowMs, locale);
  const expiry = account?.tokenExpiresAtMs ?? null;
  const until = account?.subscriptionUntilMs ?? null;
  const formatter = accountTimestampFormatter(locale);
  const observedAt = subscriptionReference?.observedAtMs;
  const subscriptionHint = subscriptionReference ? t("account.subscriptionSource", {
    method: accountSignInMethods[subscriptionReference.method],
    time: validAccountTimestamp(observedAt) && observedAt <= nowMs ? formatter.format(observedAt) : t("account.subscriptionTimeUnknown"),
  }) : t("account.subscriptionUntil");
  const credits = account?.quota.availableCreditsMicroUnits;
  const hasCredits = showQuota && (account?.quota.providerCreditsUnlimited || credits != null && Number.isSafeInteger(credits) && credits > 0);
  function quotaMeter(id: string, label: string, window: QuotaWindow | null, control?: OwnerQuotaControl) {
    return <AccountQuotaMeter key={id} label={label} window={window} control={control}
      route={account?.route} quotaReference={quotaReference} fixedTime={fixedTime} />;
  }
  return <AccountCardBody quotaClass="owner-account-quota"
    quota={<>
      {reported.map(({ id, label, window, limit }) => quotaMeter(id, label, window, limit))}
      {detached.map(control => quotaMeter(control.window, control.window === "week" ? t("account.week")
        : t("duration.hours", { count: 5 }), null, { ...control, fresh: false }))}
      {!reported.length && (emptyQuotaAction ?? (!detached.length &&
        <div className="owner-quota-empty" role="status" data-state={status}>{emptyQuotaLabel ?? t(statusLabels[status])}</div>))}
    </>}
    credits={hasCredits && <div className="owner-provider-credits"><span>{t("account.providerCredits")}</span><strong>{account?.quota.providerCreditsUnlimited ? "∞" : (credits! / 1000000).toLocaleString(locale, { maximumFractionDigits: 1 })}</strong></div>}
    token={account?.tokenExpiresAtMs !== undefined && showQuota && <AccountDeadline
      renewing={renewingToken}
      fixedTime={fixedTime} target={expiry} hint={validAccountTimestamp(expiry)
        ? t("account.tokenExpiryHint", { date: formatter.format(expiry) }) : t("account.tokenExpiryUnknown")} />}
    subscription={validAccountTimestamp(until) && <AccountDeadline fixedTime={fixedTime} target={until} hint={subscriptionHint} date={formatter.format(until)} />}
    values={value && <AccountCardValues className="owner-account-values"
      usage={{ label: t("account.apiEquivalentUsageShort"), value: value.used,
        hint: accountUsageHint(t("account.usageHint"), account?.methods, locale) }}
      remaining={!showQuota ? undefined : {
        label: t(value.direct ? "account.apiEquivalentRemaining" : "account.weekRemaining"), value: value.remaining,
        hint: t(value.direct ? "account.directBalanceHint" : "account.remainingHint"),
      }}
      payback={{ label: t("account.payback"), value: value.payback, hint: t("account.paybackHint") }} paid={value.paid}
      purchase={editCost ? { label: t("accountPricing.subscriptionCost"), open: editCost } : undefined} />} />;
}

function useDeadlineTime(target: number | null | undefined, fixedTime: number | undefined) {
  const now = useRelativeTimeClock(fixedTime === undefined ? [target] : []);
  return fixedTime ?? now;
}

function AccountQuotaMeter({ window, fixedTime, quotaReference, control, label, route }: {
  window: QuotaWindow | null; fixedTime: number | undefined; quotaReference: AccountBodyProps["quotaReference"];
  control: OwnerQuotaControl | undefined; label: string; route: OwnerAccountPresentation["route"] | undefined;
}) {
  const { t, locale } = useLocale();
  const now = useDeadlineTime(window?.resetAtMs, fixedTime);
  const { remaining, percent, label: reading, level, resetAtMs, expired } = quotaMeterReading(window, now);
  const stale = expired || quotaReference?.stale;
  const time = stale ? t("account.awaitingRefresh") : ownerRemainingTime(resetAtMs, now, locale);
  const hint = [quotaReference?.hint, expired ? t("account.expiredWindowHint") : stale ? t("localAccounts.quotaStale") : null].filter(Boolean).join(" · ");
  const track = <ResourceMeterTrack label={[t("account.quotaRemaining", { label }), quotaReference?.hint].filter(Boolean).join(" · ")}
    percent={percent} text={reading == null ? t("common.unknown") : stale ? t("account.lastMeasurement", { percent: reading }) : `${reading}%`} />;
  return <div className="owner-quota-meter" data-level={level} data-stale={stale || undefined}
    data-relay-tooltip={hint || undefined} tabIndex={hint ? 0 : undefined}>
    <span>{label}</span><strong>{reading == null ? "—" : `${reading}%`}</strong>
    {control
      ? <OwnerQuotaLimit key={`${route}:${control.window}:${control.sourceKey}:${control.fresh}`}
        control={control} label={label} time={time} track={track} remaining={remaining} />
      : <><small>{time}</small><div className="owner-quota-hit">{track}</div></>}
  </div>;
}

function AccountDeadline({ fixedTime, target, hint, date, renewing = false }: {
  fixedTime: number | undefined; target: number | null; hint: string; date?: string; renewing?: boolean;
}) {
  const { t, locale } = useLocale();
  const now = useDeadlineTime(target, fixedTime);
  const expired = target != null && target <= now;
  const remaining = renewing ? t("account.tokenRenewing")
    : expired ? t(date ? "account.expired" : "account.awaitingRefresh") : ownerRemainingTime(target, now, locale);
  if (date && target != null) return <div className="owner-account-subscription" data-expired={expired || undefined}
    data-relay-tooltip={hint} tabIndex={0}>
    <Calendar aria-hidden="true" /><time dateTime={new Date(target).toISOString()}>{date}</time>
    <span aria-hidden="true">·</span><strong>{remaining}</strong>
  </div>;
  return <AccountTokenLine className="owner-account-token" label={t("account.tokenRemaining", { remaining })}
    hint={hint} remaining={remaining} renewing={renewing} retry={expired && !renewing} />;
}
