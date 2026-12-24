import { useTranslation } from "react-i18next";
import { useRelativeTimeClock } from "@shared/hooks/useRelativeTimeClock";
import type { QuotaSnapshot, QuotaWindow } from "@/features/relay/api/types";
import { useContext } from "react";
import { QuotaEditOrder } from "@/features/relay/hooks/useQuotaEditOrder";
import { formatDetailedRemainingTime, formatSupplementalQuotaLabel, quotaDisplayWindows, quotaMeterReading, quotaWindowLabel } from "@shared/quota/quotaFormatting";
import { matchQuotaLimitControls, type VisibleQuotaLimit } from "@shared/quota/quotaLimitControls";
import { QuotaLimitSlider, type QuotaLimitPresentation } from "@shared/quota/QuotaLimitSlider";

type QuotaLimitEdit = VisibleQuotaLimit & {
  save: (basisPoints: number) => Promise<boolean>;
};

function QuotaMeter({ window, label, limit }: {
  window: QuotaWindow | null; label?: string;
  limit?: QuotaLimitEdit | undefined;
}) {
  const { i18n, t } = useTranslation();
  const holdOrder = useContext(QuotaEditOrder);
  const nowMs = useRelativeTimeClock([window?.resetAtMs]);
  const resolvedLabel = label ?? quotaWindowLabel(window, window?.kind ?? "primary", t);
  const { remaining, percent, label: reading, level, resetAtMs, expired } = quotaMeterReading(window, nowMs);
  const unavailable = window ? t("common.unknown") : t("quota.notReported");
  const hasReset = resetAtMs !== null;
  const resetLabel = resetAtMs === null ? unavailable : expired ? t("quota.awaitingRefresh")
    : formatDetailedRemainingTime(resetAtMs, nowMs, t);
  const resetDescription = expired ? resetLabel : t("quota.reset", { value: resetLabel });
  const remainingLabel = reading === null ? "-" : `${reading}%`;
  const track = <div className="quota-track" role={percent == null ? undefined : "meter"}
    aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent ?? undefined}
    aria-label={`${resolvedLabel}: ${percent === null ? unavailable : remainingLabel}`}>
    {percent !== null && <span style={{ width: `${percent}%` }} />}
  </div>;

  function render(edit?: QuotaLimitPresentation) {
    return <div className={`quota-meter${percent === null ? " unavailable" : ""}${edit ? " is-adjustable quota-limit-control" : ""}`}
      data-level={level === "unknown" ? undefined : level} data-editing={edit?.editing || undefined}>
      <div className="quota-meter-heading">
        <span>{resolvedLabel}</span>
        {edit ? edit.caption : <small>{resetLabel}</small>}
        <strong>{remainingLabel}</strong>
      </div>
      {edit ? <div className="quota-limit-hit">{track}{edit.input}</div> : track}
    </div>;
  }

  return limit ? <QuotaLimitSlider key={limit.window} control={{ ...limit, holdOrder }} scale="remaining" stalePolicy="adjust-existing" remaining={remaining}
    locale={i18n.resolvedLanguage ?? i18n.language} inputClass="quota-limit-input" label={t("quota.capLabel", { window: resolvedLabel })}
    reset={{ label: resetLabel, description: resetDescription, available: hasReset }}
    format={(state, percent) => t(({ off: "quota.capOff", reached: "quota.capReached", cap: "quota.cap",
      awaiting: "quota.capAwaiting" } as const)[state], { percent })}>{render}</QuotaLimitSlider> : render();
}

export function QuotaStack({ snapshot, hint, stale = false, limits = [] }: {
  snapshot: QuotaSnapshot; hint?: string | undefined; stale?: boolean;
  limits?: QuotaLimitEdit[];
}) {
  const { t } = useTranslation();
  const { reported, detached } = matchQuotaLimitControls(quotaDisplayWindows(snapshot), limits);
  if (!reported.length && !detached.length) return <div className="quota-stack"><QuotaMeter window={null} /></div>;
  return <div className="quota-stack" data-relay-tooltip={hint} data-stale={hint ? stale : undefined}
    role={hint ? "group" : undefined} tabIndex={hint ? 0 : undefined} aria-label={hint}>
    {reported.map(({ id, window, limit, label, serviceTier }) => <QuotaMeter key={id} window={window} limit={limit}
      {...(label ? { label: `${formatSupplementalQuotaLabel(label, serviceTier, t)} · ${quotaWindowLabel(window, window.kind, t)}` } : {})} />)}
    {detached.map(limit => <QuotaMeter key={limit.window} window={null} limit={limit}
      label={limit.window === "week" ? t("quota.week") : t("quota.hours", { count: 5 })} />)}
  </div>;
}
