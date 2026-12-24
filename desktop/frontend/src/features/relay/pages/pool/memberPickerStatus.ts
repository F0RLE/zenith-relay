import { sourceFailureCode, sourceStatus } from "@shared/connections/connectionStatus";
import { memberPickerHealth } from "@shared/pool/poolPickerModel";
import type { SourceSummary } from "@/features/relay/api/types";

export function sourcePickerStatus(source: Pick<SourceSummary, "lastErrorCode" | "operationalStatus" | "catalogIssue">) {
  const { key, tone } = sourceStatus({ ...source, enabled: source.operationalStatus !== "disabled" });
  const health = key === "catalogRefreshFailed" ? "ready" : memberPickerHealth(tone);
  return { tone, health, errorCode: sourceFailureCode(source) };
}
