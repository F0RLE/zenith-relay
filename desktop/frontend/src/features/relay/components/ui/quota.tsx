import { useTranslation } from "react-i18next";
import type { AccountQuotaLimitControl, QuotaSnapshot, QuotaWindow } from "../../api/types";
import { formatDetailedRemainingTime, formatSupplementalQuotaLabel, isFastSupplementalQuota, quotaWindowLabel } from "../../../../../../../shared/frontend/quotaFormatting";
import { QuotaLimitSlider, type QuotaLimitPresentation } from "./QuotaLimitSlider";

type QuotaLimitEdit = {
  control: AccountQuotaLimitControl;
  fresh: boolean;
  save: (basisPoints: number) => Promise<boolean>;
};

export function QuotaMeter({ window, kind, label, nowMs, concise = false, limit }: {
  window: QuotaWindow | null; kind?: "primary" | "secondary"; label?: string; nowMs?: number; concise?: boolean;
  limit?: QuotaLimitEdit | undefined;
}) {
  const { i18n, t } = useTranslation();
  const windowKind = kind ?? window?.kind ?? "primary";
  const resolvedLabel = label ?? quotaWindowLabel(window, windowKind, t);
  const remaining = window?.availableBasisPoints ?? null;
  const percent = remaining === null ? null : Math.round(remaining / 100);
  const unavailable = window ? t("common.unknown") : t("quota.notReported");
  const deadline = window?.resetAtMs;
  const hasReset = deadline != null && deadline > 0 && deadline <= 8.64e15;
  const expired = hasReset && nowMs != null && deadline <= nowMs;
  const reset = !hasReset ? unavailable : expired ? t("quota.awaitingRefresh") : nowMs == null
    ? new Intl.DateTimeFormat(i18n.language, { dateStyle: "short", timeStyle: "short" }).format(new Date(deadline))
    : formatDetailedRemainingTime(deadline, nowMs, t);
  const resetDescription = expired ? reset : t("quota.reset", { value: reset });
  const resetLabel = concise || !hasReset ? reset : resetDescription;
  const remainingLabel = percent === null ? "-" : concise ? `${percent}%` : t("quota.remainingPercent", { value: percent });
  const level = percent === null ? undefined : percent <= 5 ? "critical" : percent <= 20 ? "low" : "normal";
  const track = <div className="quota-track" aria-label={`${resolvedLabel}: ${percent === null ? unavailable : remainingLabel}`}>
    {percent !== null && <span style={{ width: `${percent}%` }} />}
  </div>;

  function render(edit?: QuotaLimitPresentation) {
    return <div className={`quota-meter${percent === null ? " unavailable" : ""}${edit ? " is-adjustable quota-limit-control" : ""}`}
      data-level={level} data-editing={edit?.editing || undefined}>
      <div className="quota-meter-heading">
        <span>{resolvedLabel}</span>
        {edit ? <small className="quota-limit-caption" aria-hidden="true" data-limited={edit.limited || undefined}
          data-has-reset={hasReset || undefined} data-relay-tooltip={edit.limited ? `${edit.description} · ${resetDescription}` : undefined}>
          <span className="quota-reset-label">{resetLabel}</span>
          <span className="quota-cap-label" data-reached={edit.reached || undefined}>{edit.caption}</span>
        </small> : <small>{resetLabel}</small>}
        <strong>{remainingLabel}</strong>
      </div>
      {edit ? <div className="quota-limit-hit">{track}{edit.input}</div> : track}
    </div>;
  }

  return limit ? <QuotaLimitSlider key={limit.control.window} basisPoints={limit.control.basisPoints} fresh={limit.fresh}
    remaining={remaining} label={resolvedLabel} resetDescription={resetDescription} save={limit.save}>{render}</QuotaLimitSlider> : render();
}

export function QuotaStack({ snapshot, nowMs, concise = false, hint, stale = false, limits = [] }: {
  snapshot: QuotaSnapshot; nowMs?: number; concise?: boolean; hint?: string | undefined; stale?: boolean;
  limits?: QuotaLimitEdit[];
}) {
  const { t } = useTranslation();
  // Keep request-speed signals in diagnostics; show primary and feature quotas here.
  const supplemental = (snapshot.supplemental ?? []).filter((supplementalQuota) => !isFastSupplementalQuota(supplementalQuota));
  const reported = [
    ...(["primary", "secondary"] as const).flatMap((kind) => {
      const window = snapshot[kind];
      if (!window) return [];
      return [{ id: kind, label: "", serviceTier: null, window, limit: limits.find(({ control }) => control.slot === kind) }];
    }),
    ...supplemental.map(item => ({ ...item, limit: undefined })),
  ];
  const detachedLimits = limits.filter(limit => !reported.some(item => item.limit === limit));
  const clock = nowMs === undefined ? {} : { nowMs };
  if (!reported.length && !detachedLimits.length) return <div className="quota-stack"><QuotaMeter window={null} concise={concise} {...clock} /></div>;
  return <div className="quota-stack" data-relay-tooltip={hint} data-stale={hint ? stale : undefined}
    role={hint ? "group" : undefined} tabIndex={hint ? 0 : undefined} aria-label={hint}>
    {reported.map(({ id, window, limit, label, serviceTier }) => <QuotaMeter key={id} window={window} concise={concise} limit={limit}
      {...(label ? { label: `${formatSupplementalQuotaLabel(label, serviceTier, t)} · ${quotaWindowLabel(window, window.kind, t)}` } : {})} {...clock} />)}
    {detachedLimits.map(limit => <QuotaMeter key={limit.control.window} window={null} concise={concise} limit={limit}
      label={limit.control.window === "week" ? t("quota.week") : t("quota.hours", { count: 5 })} {...clock} />)}
  </div>;
}
