import { useEffect, useRef, useState, type ReactNode } from "react";
import { ControlError, readControlOnce } from "@/api/control";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { applyReferralAction, readCustomerReferrals, type CustomerReferralsData, type ReferralAction } from "@/api/customer/customerReferrals";
import { CopyButton } from "@/components/CopyButton";
import { HostedTooltipBubble, placeHostedTooltip } from "@/components/HostedTooltipBubble";
import { CircleHelp, Users } from "@/components/Icons";
import { useAnchoredPopover } from "@/components/useAnchoredPopover";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { formatInteger, formatPercent, formatUsd } from "@/i18n/values";
import { ReferralActions } from "./ReferralActions";
import { payoutAmount, payoutLabels, payoutNetwork } from "../referrals/payoutPresentation";

export function CustomerReferrals({ csrf, workspace, refresh, onRefresh }: {
  csrf: string; workspace: string; refresh: number; onRefresh: () => void;
}) {
  const [data, setData] = useState<CustomerReferralsData>();
  const [attempt, setAttempt] = useState(0);
  const [error, setError] = useState(false);
  const [acknowledged, setAcknowledged] = useState(false);
  const revision = useRef(0);
  const reload = () => setAttempt(n => n + 1);
  useEffect(() => {
    const current = revision.current;
    return readControlOnce(readCustomerReferrals, value => {
      if (revision.current !== current) return;
      setData(value); setError(false); setAcknowledged(false);
    }, err => {
      if (revision.current !== current) return;
      if (err instanceof ControlError && err.status === 401) location.replace("/login");
      else setError(true);
    });
  }, [attempt, refresh]);
  async function apply(action: ReferralAction) {
    try {
      await applyReferralAction(csrf, action);
    } catch (err) {
      if (err instanceof ControlError && err.status === 401) location.replace("/login");
      if (err instanceof ControlError && err.status === 409) reload();
      throw err;
    }
    // The receipt settles the transfer. Only a fresh read may unlock the next one.
    revision.current++;
    setAcknowledged(true);
    reload();
    if (action.kind === "api") onRefresh();
  }
  return <ReferralSummary data={data} retry={error ? reload : undefined} acknowledged={acknowledged}
    origin={location.origin} apply={apply} workspace={workspace} />;
}

function ReferralPanel({ help, share, children }: { help?: ReactNode; share: ReactNode; children?: ReactNode }) {
  const { t } = useLocale();
  return <section className="customer-profile-section" id="referrals" aria-labelledby="referrals-section-title" tabIndex={-1}>
    <div className="profile-referral-panel">
      <header className="profile-referral-header">
        <div className="profile-referral-heading">
          <h2 id="referrals-section-title">{t("referral.invite")}</h2>{help}
        </div>
        {share}
      </header>
      {children}
    </div>
  </section>;
}

function placeReferralHelp(panel: HTMLDivElement, anchor: DOMRect) {
  placeHostedTooltip(panel, anchor, "top");
}

function ReferralHelp({ rate, invited, nextTier, release }: {
  rate: string; invited: string | undefined; nextTier: string | undefined; release: string | undefined;
}) {
  const { t } = useLocale();
  const { triggerProps, panelProps } = useAnchoredPopover(placeReferralHelp);
  const titleId = `${panelProps.id}-title`;
  const rateDescription = t("referral.rewardRate", { percent: rate });
  const inviteTerms = t("referral.helpInvite");
  const details = [rateDescription, invited, nextTier].filter(Boolean).join(" · ");

  return <>
    <button {...triggerProps} className="button profile-referral-help" type="button" aria-label={t("referral.helpTitle")}
      aria-description={rateDescription}
      data-relay-tooltip={triggerProps["aria-expanded"] ? undefined : `${details}. ${inviteTerms}`} data-relay-tooltip-placement="top">
      <span>{rate}</span>
      <CircleHelp aria-hidden="true" />
    </button>
    <HostedTooltipBubble {...panelProps} className="profile-referral-help-panel" detail role="group" aria-labelledby={titleId}>
      <p id={titleId} className="hosted-tooltip-heading">{t("referral.helpTitle")}</p>
      <p className="hosted-tooltip-note">{details}</p>
      <p>{inviteTerms}</p>
      <p>{t("referral.helpCalculation")}</p>
      <p>{t("referral.helpTotal")}
        {release && <span className="hosted-tooltip-note profile-referral-context">{release}</span>}
      </p>
    </HostedTooltipBubble>
  </>;
}

function ReferralShareStatus({ ready, retry, acknowledged }: { ready: boolean; retry?: (() => void) | undefined; acknowledged?: boolean }) {
  const { t } = useLocale();
  if (retry) return <FailureNotice message={t(acknowledged ? "change.stale" : "referral.loadFailed")}>
    <button className="button" type="button" onClick={retry}>{t("common.retry")}</button>
  </FailureNotice>;
  return <div className="profile-referral-share-status">
    {ready ? <span role="status"><Users aria-hidden="true" />
      {t("profile.referralsUnavailable")}
    </span> : <WorkspacePending />}
  </div>;
}

export function ReferralSummary({ data, origin, apply, retry, workspace, acknowledged = false }: {
  data: CustomerReferralsData | undefined; origin: string; apply: (action: ReferralAction) => Promise<void>;
  retry?: (() => void) | undefined;
  acknowledged?: boolean;
  workspace?: string | undefined;
}) {
  const { t, locale } = useLocale();
  if (!data) return <ReferralPanel share={<ReferralShareStatus ready={false} retry={retry} />} />;
  const usd = (amount: bigint) => formatUsd(amount, locale);
  const dates = new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" });
  const link = data.code && !retry ? `${origin}/login?${new URLSearchParams({ ref: data.code })}` : undefined;
  const hasRewards = data.earned > 0n || data.available > 0n
    || data.pending > 0n || data.reserved > 0n || data.offsetDue > 0n || data.payouts.length > 0;
  const percent = (bps: number) => formatPercent(bps / 10_000, locale, 2).replace(/\s+(?=%)/u, "");
  const rate = link ? percent(data.rewardBps) : undefined;
  const invited = data.invited > 0 ? t("referral.invited", { count: formatInteger(data.invited, locale) }) : undefined;
  const nextRate = data.rewardBps === 500 ? 700 : data.rewardBps === 700 ? 1000 : undefined;
  const nextTier = nextRate && data.threshold !== null && data.volume > 0n && data.threshold > data.volume
    ? t("referral.progress", { percent: percent(nextRate), amount: usd(data.threshold - data.volume) }) : undefined;
  const release = data.nextRelease === null ? undefined : t("referral.releaseAt", {
    date: dates.format(data.nextRelease * 1000),
  });
  const payout = data.payouts.find(p => p.state === "requested" || p.state === "processing");
  const promo = link ? data.promo : undefined;
  return <ReferralPanel help={rate && <ReferralHelp rate={rate} invited={invited} nextTier={nextTier} release={release} />}
    share={link ? <CopyButton key={link} text={link} label={t("referral.copy")} manualLabel={t("referral.link")} primary />
      : <ReferralShareStatus ready retry={retry} acknowledged={acknowledged} />}>
    {hasRewards && <div className="profile-referral-rewards">
      <dl className="profile-referral-ledger">
        <dt>{t("referral.available")}</dt><dd className="profile-referral-available">{usd(data.available)}</dd>
        <dt>{t("referral.held")}</dt><dd>{data.pending > 0n && "+"}{usd(data.pending)}</dd>
      </dl>
      <ReferralActions data={retry || acknowledged ? { ...data, canRedeem: false } : data} apply={apply} workspace={workspace} />
      {data.offsetDue > 0n && <p className="customer-profile-note">{t("referral.offsetDue", { amount: usd(data.offsetDue) })}</p>}
      {data.reserved > 0n && <p className="customer-profile-note">{t("referral.reserved", { amount: usd(data.reserved) })}</p>}
      {payout && <div className="profile-referral-payout-status">
        <span>{t(payoutLabels[payout.state])} · {payoutNetwork(payout, t)}</span>
        <strong><bdi>{payoutAmount(payout, locale)}</bdi></strong>
      </div>}
    </div>}
    {(promo || data.welcome) && <div className="profile-referral-offers">
      {promo && <div className="profile-inline">
        <span>{t("referral.promo", { percent: percent(promo.rate) })}</span>
        <CopyButton text={`${origin}/login?${new URLSearchParams({ ref: promo.code })}`} label={t("referral.copyPromo")} compact />
      </div>}
      {data.welcome && <p className="customer-profile-note">
        {t(data.welcome.used ? "referral.welcomeUsed" : "referral.accepted", { percent: percent(data.welcome.rate) })}
      </p>}
    </div>}
  </ReferralPanel>;
}
