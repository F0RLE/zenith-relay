import { Cpu } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";

type RuntimeSummary = {
  observed: boolean; models: { id: string; requests: number }[]; total: number;
  current: { name: string }[]; last?: { name: string } | undefined;
};

export function OwnerPoolRuntime({ activity }: { activity: RuntimeSummary }) {
  const { t } = useLocale();
  const current = activity.current.map(member => member.name).join(" · ");
  const summary = current ? t("pool.activity.current", { name: current })
    : activity.last ? t("pool.activity.last", { name: activity.last.name })
    : t(activity.observed ? "pool.activity.idle" : "pool.activity.unavailable");
  const models = activity.models.map(model => model.requests > 1 ? t("pool.activity.modelCount", { model: model.id, count: model.requests }) : model.id).join(" · ");
  const requests = activity.total ? t(models ? "pool.activity.requests" : "pool.activity.requestsUnknown", { count: activity.total, models }) : "";
  return <div className="owner-pool-runtime" aria-live="polite" aria-atomic="true">
    <div className="owner-pool-route"><strong data-working={activity.total > 0 || undefined} data-relay-tooltip={summary}>{summary}</strong></div>
    {requests && <span className="owner-pool-active-models" data-active-request-count={activity.total} data-relay-tooltip={requests}>
      <Cpu aria-hidden="true" /><span>{requests}</span>
    </span>}
  </div>;
}
