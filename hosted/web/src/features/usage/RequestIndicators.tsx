import { CircleAlert, CircleCheck, CircleX, Clock3 } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import type { RequestRecord } from "./model";

const statusIcons = { completed: CircleCheck, failed: CircleX, running: Clock3, warning: CircleAlert } as const;
export type RequestTone = keyof typeof statusIcons;

export function RequestStatusIcon({ status, label, expanded = false }: { status: RequestTone; label: string; expanded?: boolean }) {
  const Icon = statusIcons[status];
  return <span className={expanded ? "request-details-status" : "table-status"} data-status={status}
    role="img" aria-label={label} data-relay-tooltip={label} tabIndex={expanded ? 0 : undefined}>
    <Icon aria-hidden="true" />{expanded && status !== "completed" && label}
  </span>;
}

export function ReasoningValue({ reasoning, expanded = false }: { reasoning: RequestRecord["reasoning"]; expanded?: boolean }) {
  const { t } = useLocale();
  const { requested, effective } = reasoning;
  const effort = effective ?? requested;
  const changed = requested !== null && effective !== null && requested !== effective;
  const hint = changed ? t("request.reasoningChanged", { requested: t(requested), effective: t(effective) }) : undefined;
  return <span data-relay-tooltip={hint} tabIndex={hint && !expanded ? 0 : undefined}>
    {changed && expanded ? `${t(requested)} → ${t(effective)}` : effort ? t(effort) : "—"}
  </span>;
}
