import type { readUsageReceipt } from "@/api/usage/usageReport";
import type { MessageKey } from "@/i18n/types";

export type UsageReceipt = ReturnType<typeof readUsageReceipt>;

export const accountingLabel = {
  held: "status.held", pending: "report.awaitingAccounting", settled: "report.settled", released: "report.released",
} as const;

export function netCharge({ charge, credit }: UsageReceipt) {
  return charge === null ? null : charge - (credit?.amount ?? 0n);
}

/** The receipt still establishes the outcome when the explanation is missing or unreadable. */
export function receiptIssueTitle({ basis, status }: Pick<UsageReceipt, "basis" | "status">): MessageKey | undefined {
  if (basis === "not_sent" && status === "failed") return "diagnostics.publicNotDispatched";
  if (status === "incomplete") return "diagnostics.requestIncomplete";
  if (status === "failed") return "diagnostics.requestFailed";
  if (status === "uncertain") return "receipt.uncertain";
  return undefined;
}

/** A closed hold (including a waiver) does not establish whether the model ran. */
export function receiptRecovery({ basis, status, charge }: Pick<UsageReceipt, "basis" | "status" | "charge">): MessageKey | null {
  if (status === "reserved" || status === "dispatched" || status === "completed") return null;
  if (charge === null) return "diagnostics.publicCheckFirst";
  if (status === "uncertain") return "diagnostics.publicStillUnknown";
  if (basis === "not_sent" && status === "failed" && charge === 0n) return "diagnostics.publicRetryNew";
  if (status === "incomplete" || basis === "provider_partial") return "diagnostics.partialResult";
  return "diagnostics.checkResult";
}
