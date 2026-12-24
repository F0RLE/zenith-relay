import type { Locale } from "@/i18n/catalog";
import { formatUtc } from "@/i18n/values";
import type { RequestTone } from "@/features/usage/RequestIndicators";

export const executionLabel = { reserved: "receipt.hold", dispatched: "ownerUsage.permit", completed: "status.completed",
  incomplete: "receipt.incomplete", failed: "status.error", uncertain: "receipt.uncertain" } as const;
export const issueLabel = { execution: "ownerUsage.causeUnknown", settlement: "report.awaitingAccounting",
  usage_evidence: "ownerUsage.usageUnconfirmed", credit_pending: "ownerUsage.creditPending" } as const;

export function requestOutcome(execution: keyof typeof executionLabel) {
  const running = execution === "reserved" || execution === "dispatched";
  const tone: RequestTone = running ? "running" : execution === "completed" || execution === "failed" ? execution : "warning";
  return { tone, status: running ? "status.running" as const : executionLabel[execution] };
}

export function utcStamp(at: number, locale: Locale, exact = false) {
  const time = new Intl.DateTimeFormat(locale, { timeZone: "UTC", year: "numeric", month: "short", day: "numeric",
    hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23", ...(exact ? { fractionalSecondDigits: 3 } as const : {}) })
    .format(at);
  return formatUtc(time, locale);
}
