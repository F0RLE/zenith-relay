import type { TFunction } from "i18next";
import type { SourceCatalogIssue } from "@/features/relay/api/types/source";
import { sanitizeFeedbackError } from "@/features/relay/state/feedback";
import { providerLimit } from "@/features/relay/providerLimits";
import { checkAction } from "@/features/relay/accountStatus";
import { sourceProtocolLabels, sourceWireApis } from "@shared/sources/sourceProtocolBindings";

export type SourceFailure = NonNullable<ReturnType<typeof sourceErrorDetails>>;

/** Keep provider diagnostics redacted and show a short reason on the card. */
export function sourceErrorDetails(message: string | number | null | undefined, t: TFunction, issue?: SourceCatalogIssue) {
  if (typeof message === "number") {
    if (message < 400) return null;
    message = `HTTP ${message}`;
  }
  const code = (issue?.code ?? message)?.trim();
  if (!code) return null;
  const budget = providerLimit(code);
  const action = checkAction(code);
  const protocol = issue?.protocol && sourceWireApis.includes(issue.protocol) ? sourceProtocolLabels[issue.protocol] : undefined;
  const known = budget || action || ["models_forbidden", "upstream_unavailable",
    "source_invalid", "source_pool_protocol_unsupported"].includes(code);
  const error = sanitizeFeedbackError(issue
    ? { code: known ? code : "source_model_discovery_failed", status: issue.status, route: protocol }
    : code, "source_check_failed");
  // Only old records and connection probes need the redacted text fallback.
  const status = issue ? error.status : Number(error.message.match(/\bHTTP\s+([45]\d{2})\b/i)?.[1]) || undefined;
  if (status) error.status = status;
  const result = (key: string, hint: string) => ({
    error, summary: protocol ? `${protocol}: ${t(key)}` : t(key), hint: t(hint),
  });
  const reason = (name: string, hint = "unavailable") => result(`sources.errors.${name}`, `sources.recovery.${hint}`);
  const category = (hint: string) => result(`usage.errorCategories.${code}`, `sources.recovery.${hint}`);
  if (budget) return result(budget.title, budget.hint);
  if (code === "source_protocol_invalid" || code === "source_pool_protocol_unsupported") return reason("protocol", "address");
  if (code === "source_runtime_invalid" || code === "source_invalid") return reason("configuration", "configuration");
  if (code === "models_forbidden" || code === "models_unauthorized") return category("access");
  if (action === "catalogConnection") return category(code === "models_endpoint_not_found" ? "address" : "connection");
  if (code === "models_rate_limited") return reason("rateLimit", "limit");
  if (action === "accessMode" || action === "limit") return result(`usage.errorCategories.${code}`, `usage.recovery.${action}`);
  if (status === 402) return result("usage.errorCategories.upstream_billing_error", "usage.recovery.balance");
  if (status === 400) return reason("request", "address");
  if (status === 401 || action === "credentials") return reason("authentication", "access");
  if (status === 403 || code === "upstream_forbidden") return reason("access", "access");
  if (status === 429) return reason("rateLimit", "limit");
  if (status === 404) return reason("endpoint", "address");
  if (status === 529) return result("usage.errorCategories.upstream_overloaded", "usage.recovery.limit");
  if (status === 408 || status === 504 || /timeout|timed out/i.test(error.message)) return reason("timeout", "connection");
  if ((status && status >= 500) || code === "upstream_unavailable") return reason("unavailable");
  if (action === "catalog") return category("unavailable");
  if (issue?.partial) return result("errors.source_refresh_partial", "sources.recovery.unavailable");
  if (/transport|network|connect/i.test(error.message)) return reason("connection", "connection");
  return reason(/model.*discovery|discovery.*model/i.test(error.message) ? "models" : "failed");
}
