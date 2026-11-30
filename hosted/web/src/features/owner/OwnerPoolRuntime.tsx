import { Cpu } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import type { PoolActivityPresentation } from "./poolActivity";
import { rotationModeName, type PoolRoutingPolicy } from "./poolRotation";
import "./owner-pool-runtime.css";

type RuntimeSummary = Pick<PoolActivityPresentation, "observed" | "models" | "total"> & {
  current: { name: string }[]; last?: { name: string } | undefined;
};

export function OwnerPoolRuntime({ activity, mode, strategy }: {
  activity: RuntimeSummary; mode: PoolRoutingPolicy["mode"]; strategy?: string | undefined;
}) {
  const { t } = useLocale();
  const current = activity.current.map(member => member.name).join(" · ");
  const summary = current ? t("pool.activity.current", { name: current })
    : activity.last ? t("pool.activity.last", { name: activity.last.name })
    : t(activity.observed ? "pool.activity.idle" : "pool.activity.unavailable");
  const models = activity.models.map(model => model.requests > 1 ? t("pool.activity.modelCount", { model: model.id, count: model.requests }) : model.id).join(" · ");
  const requests = activity.total ? t(models ? "pool.activity.requests" : "pool.activity.requestsUnknown", { count: activity.total, models }) : "";
  const heading = mode === "automatic" ? "pool.activity.distribution"
    : mode === "subscription_expiry" || mode === "failover" ? `pool.rotation.modes.${rotationModeName(mode)}` as const
      : "pool.activity.order";
  return <div className="owner-pool-runtime" aria-live="polite" aria-atomic="true">
    <h2>{t(heading)}</h2>
    {strategy && <span className="live-pool-strategy">{strategy}</span>}
    <div className="owner-pool-route"><strong data-working={activity.total > 0 || undefined} data-relay-tooltip={summary}>{summary}</strong></div>
    <span className="owner-pool-active-models" data-active-request-count={activity.total} aria-hidden={!requests} data-relay-tooltip={requests || undefined}>{requests && <><Cpu aria-hidden="true" /><span>{requests}</span></>}</span>
  </div>;
}
