import { useEffect, useId, useRef, useState } from "react";
import { ControlError } from "../../api/control";
import { applyReferralAction, readCustomerReferrals, type CustomerReferralsData, type ReferralAction } from "../../api/customerReferrals";
import { CopyButton } from "../../components/CopyButton";
import { HostedTooltipBubble, placeHostedTooltip } from "../../components/HostedTooltipBubble";
import { ChevronDown, CircleHelp } from "../../components/Icons";
import { useAnchoredPopover } from "../../components/useAnchoredPopover";
import { useLocale } from "../../i18n/LocaleProvider";
import { formatUsd } from "../../i18n/values";
import { ReferralActions, payoutLabels } from "./ReferralActions";

export function CustomerReferrals({ csrf, refresh, onRefresh }: { csrf: string; refresh: number; onRefresh: () => void }) {
  const { t } = useLocale();
  const [data, setData] = useState<CustomerReferralsData>();
  const [attempt, setAttempt] = useState(0);
  const [error, setError] = useState(false);
  useEffect(() => {
    const request = new AbortController();
    void readCustomerReferrals(request.signal).then(value => {
      if (!request.signal.aborted) { setData(value); setError(false); }
    }).catch(err => {
      if (request.signal.aborted) return;
      if (err instanceof ControlError && err.status === 401) location.replace("/login");
      else setError(true);
    });
    return () => request.abort();
  }, [attempt, refresh]);
  async function apply(action: ReferralAction) {
    try {
      await applyReferralAction(csrf, action);
    } catch (err) {
      if (err instanceof ControlError && err.status === 401) location.replace("/login");
      if (err instanceof ControlError && err.status === 409) setAttempt(n => n + 1);
      throw err;
    }
    if (action.method === "api") onRefresh();
    try {
      setData(await readCustomerReferrals());
      setError(false);
    } catch (err) {
      if (err instanceof ControlError && err.status === 401) location.replace("/login");
      else setError(true);
    }
  }
  const retry = <div className="profile-inline">
    <p className="profile-error" role="alert">{t("unavailable.server")}</p>
    <button className="button" type="button" onClick={() => setAttempt(n => n + 1)}>{t("common.retry")}</button>
  </div>;
  if (data) return <>
    <ReferralSummary data={error ? { ...data, canRedeem: false } : data} origin={location.origin} apply={apply} />
    {error && retry}
  </>;
  return error ? retry : <p className="customer-profile-note" role="status">{t("unavailable.connecting")}</p>;
}

function placeReferralHelp(panel: HTMLDivElement, anchor: DOMRect) {
  placeHostedTooltip(panel, anchor, "top");
}

function ReferralHelp({ rate, release }: {
  rate: string | undefined; release: string | undefined;
}) {
  const { t } = useLocale();
  const { triggerProps, panelProps } = useAnchoredPopover(placeReferralHelp);
  const titleId = `${panelProps.id}-title`;

  return <>
    <button {...triggerProps} className="icon-button profile-referral-help" type="button" aria-label={t("referral.helpTitle")}
      aria-description={rate === undefined ? undefined : t("referral.rewardRate", { percent: rate })}>
      <CircleHelp aria-hidden="true" />
    </button>
    <HostedTooltipBubble {...panelProps} className="profile-referral-help-panel" detail role="group" aria-labelledby={titleId}>
      <p id={titleId} className="hosted-tooltip-heading">{t("referral.helpTitle")}</p>
      <p>{t("referral.helpInvite")}</p>
      <p>{t("referral.helpCalculation")}</p>
      <p>{t("referral.helpTotal")}
        {release && <span className="hosted-tooltip-note profile-referral-context">{release}</span>}
      </p>
    </HostedTooltipBubble>
  </>;
}

export function ReferralSummary({ data, origin, apply }: {
  data: CustomerReferralsData; origin: string; apply: (action: ReferralAction) => Promise<void>;
}) {
  const { t, locale } = useLocale();
  const targetId = useId();
  const linkId = useId();
  const linkField = useRef<HTMLInputElement>(null);
  const usd = (amount: bigint) => formatUsd(amount, locale);
  const dates = new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" });
  const link = data.code && `${origin}/login?${new URLSearchParams({ ref: data.code })}`;
  const percentages = new Intl.NumberFormat(locale, { style: "percent", maximumFractionDigits: 2 });
  const percent = (bps: number) => percentages.format(bps / 10_000);
  const rate = link ? percent(data.rewardBps) : undefined;
  const nextRate = data.rewardBps === 500 ? 700 : data.rewardBps === 700 ? 1000 : undefined;
  const progress = link && nextRate && data.threshold !== null && data.threshold > data.volume ? {
    label: t("referral.progress", { percent: percent(nextRate), amount: usd(data.threshold - data.volume) }),
    value: Number(data.volume * 10_000n / data.threshold),
  } : undefined;
  const release = data.nextRelease === null ? undefined : t("referral.releaseAt", {
    date: dates.format(data.nextRelease * 1000),
  });
  if (!link && !data.invited && !data.welcome && !data.payouts.length)
    return <div className="profile-referral-panel"><p className="customer-profile-note">{t("profile.referralsUnavailable")}</p></div>;
  return <div className="profile-referral-panel">
    <header className="profile-referral-heading">
      <h3>{t("referral.invite")}</h3>
      <div className="profile-referral-rate">
        {rate && <strong>{t("referral.currentRate", { percent: rate })}</strong>}
        <ReferralHelp rate={rate} release={release} />
      </div>
    </header>
    <div className="profile-referral-ledger">
      <dl className="profile-referral-reward"><dt>{t("referral.available")}</dt><dd>{usd(data.available)}</dd></dl>
      <dl className="profile-referral-stats">
        <div><dt>{t("referral.held")}</dt><dd>{data.pending > 0n && "+"}{usd(data.pending)}</dd></div>
        <div><dt>{t("referral.invited")}</dt><dd>{new Intl.NumberFormat(locale).format(data.invited)}</dd></div>
      </dl>
    </div>
    {data.offsetDue > 0n && <p className="customer-profile-note">{t("referral.offsetDue", { amount: usd(data.offsetDue) })}</p>}
    <ReferralActions data={data} apply={apply} />
    <div className="profile-referral-sharing">
      {progress && <div className="profile-referral-progress">
        <div className="profile-referral-caption">
          <span id={targetId}>{progress.label}</span>
          <strong aria-hidden="true">{percent(Math.floor(progress.value / 100) * 100)}</strong>
        </div>
        <progress aria-labelledby={targetId} value={progress.value} max={10_000} />
      </div>}
      {link ? <div className="profile-referral-share-link">
        <div className="profile-referral-caption">
          <label htmlFor={linkId}>{t("referral.link")}</label>
          <span>{t("referral.friendOffer")}</span>
        </div>
        <div className="profile-link">
          <input id={linkId} ref={linkField} type="text" dir="ltr" readOnly value={link} onFocus={e => e.currentTarget.select()} />
          <CopyButton text={link} label={t("referral.copy")} manualField={linkField} compact />
        </div>
      </div> : <p className="customer-profile-note">{t("profile.referralsUnavailable")}</p>}
      {data.promo && <div className="profile-inline">
        <span>{t("referral.promo", { percent: percent(data.promo.rate) })}</span>
        <CopyButton text={`${origin}/login?${new URLSearchParams({ ref: data.promo.code })}`} label={t("referral.copyPromo")} compact />
      </div>}
      {data.welcome && !data.welcome.used && <p className="customer-profile-note">
        {t("referral.accepted", { percent: percent(data.welcome.rate) })}
      </p>}
    </div>
    {data.payouts.length > 0 && <details className="profile-referral-history">
      <summary>
        <span className="profile-referral-history-heading">
          <span>{t("referral.payoutHistory")}</span>
          {data.reserved > 0n && <span className="profile-referral-history-reserved">{t("referral.reserved", { amount: usd(data.reserved) })}</span>}
        </span>
        <ChevronDown aria-hidden="true" />
      </summary>
      <ul>{data.payouts.map(p => <li key={p.id}>
        <div>
          <span>{t(payoutLabels[p.state])}</span>
          <time dateTime={new Date(p.due * 1000).toISOString()}>{dates.format(p.due * 1000)}</time>
        </div>
        <strong>{usd(p.amount)}</strong>
      </li>)}</ul>
    </details>}
  </div>;
}
