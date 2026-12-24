import { RequestStatusGlyph, type RequestTone } from "@shared/usage/RequestStatus";
import { useLocale } from "@/i18n/LocaleProvider";
import type { Reasoning } from "./model";

export type { RequestTone };

export function RequestStatusIcon({ status, label, expanded = false }: { status: RequestTone; label: string; expanded?: boolean }) {
  return <span className={expanded ? "request-details-status" : "table-status"} data-status={status}
    role="img" aria-label={label} data-relay-tooltip={expanded ? undefined : label}>
    <RequestStatusGlyph tone={status} />{expanded && label}
  </span>;
}

export function ReasoningValue({ reasoning, expanded = false }: { reasoning: Reasoning; expanded?: boolean }) {
  const { t } = useLocale();
  const { requested, effective } = reasoning;
  const effort = effective ?? requested;
  const changed = requested !== null && effective !== null && requested !== effective;
  const hint = changed ? t("request.reasoningChanged", { requested: t(requested), effective: t(effective) }) : undefined;
  return <span data-relay-tooltip={hint} tabIndex={hint && !expanded ? 0 : undefined}>
    {changed && expanded ? `${t(requested)} → ${t(effective)}` : effort ? t(effort) : "—"}
  </span>;
}
