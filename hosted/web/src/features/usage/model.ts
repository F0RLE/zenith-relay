import { knownTokenTotal, tokensPerSecond, uncachedInputTokens } from "../../../../../shared/frontend/usageMath";
import { defaultLocale, translate } from "../../i18n/catalog";
import type { Locale } from "../../i18n/catalog";
import type { MessageKey } from "../../i18n/types";
import { formatInteger, formatMoney, formatTime } from "../../i18n/values";

type Execution = "completed" | "running" | "failed";
type Accounting = "posted" | "pending" | "held";
export type ComponentId = "input" | "cacheRead" | "cacheWrite" | "output";
type ReasoningEffort = Extract<MessageKey, `reasoning.${string}`>;

export interface TokenCounters {
  input: number | null;
  output: number | null;
  cacheRead: number | null;
  cacheWrite: number | null;
  reasoning: number | null;
}

// Customer-facing view model for the web preview.
export interface RequestRecord {
  id: string;
  startedAt: string;
  model: { id: string; name: string };
  reasoning: { requested: ReasoningEffort | null; effective: ReasoningEffort | null };
  key: { id: string; name: string; mask: string };
  execution: Execution;
  accounting: Accounting;
  protocol: string;
  transport: string;
  tier: string;
  tokens: TokenCounters;
  timing: { firstTokenMs: number | null; totalMs: number | null; generationMs: number | null };
  billing: {
    revision: string;
    rates: Record<ComponentId, bigint>;
    components: Record<ComponentId, bigint | null>;
    postedMicroUsd: bigint | null;
    reservedMicroUsd: bigint | null;
  };
  client: { label: string; userAgent: string };
  response: { httpStatus: number | null; result: string; errorCode: string | null; guidance: string | null };
  context: { bodyBytes: number; instructionBytes: number; conversationBytes: number; toolSchemaBytes: number } | null;
  tools: { declared: number; forwarded: number; calls: number; choice: string; result: string } | null;
}

export const executionLabels = { completed: "status.completed", running: "status.running", failed: "status.error" } as const;
export const accountingLabels = { posted: "status.posted", pending: "status.pending", held: "status.held" } as const;

export function tokenTotal(tokens: TokenCounters): number | null {
  return knownTokenTotal(tokens.input, tokens.output);
}

export function componentTokens(tokens: TokenCounters): Record<ComponentId, number | null> {
  return {
    input: uncachedInputTokens(tokens.input, tokens.cacheRead, tokens.cacheWrite),
    cacheRead: tokens.cacheRead,
    cacheWrite: tokens.cacheWrite,
    output: tokens.output,
  };
}

export function componentTotal(components: Record<ComponentId, bigint | null>): bigint | null {
  const values = Object.values(components);
  return values.some(value => value === null) ? null : values.reduce<bigint>((sum, value) => sum + value!, 0n);
}

export function generationSpeed({ tokens, timing }: RequestRecord): number | null {
  return tokensPerSecond(tokens.output, timing.generationMs);
}

const summaryTokenFields = ["input", "output", "cacheRead", "cacheWrite"] as const;

export function usageTotals(rows: readonly RequestRecord[]) {
  const tokenCounts: Record<ComponentId, number | null> = { input: null, output: null, cacheRead: null, cacheWrite: null };
  let known = 0, tokens = 0, success = 0, finished = 0, pending = 0;
  let timedOutput = 0, generationMs = 0, totalMs = 0;
  let charge: bigint | null = 0n;

  for (const row of rows) {
    const total = tokenTotal(row.tokens);
    if (total !== null) { known++; tokens += total; }
    for (const field of summaryTokenFields) {
      const count = row.tokens[field];
      if (count !== null) tokenCounts[field] = (tokenCounts[field] ?? 0) + count;
    }
    if (row.execution === "completed") success++;
    if (row.execution !== "running") finished++;
    if (row.accounting !== "posted") pending++;
    else if (charge !== null) {
      const amount = row.billing.postedMicroUsd;
      charge = amount === null ? null : charge + amount;
    }
    if (row.tokens.output !== null && row.timing.generationMs) {
      timedOutput += row.tokens.output;
      generationMs += row.timing.generationMs;
      totalMs += row.timing.totalMs ?? 0;
    }
  }

  return {
    count: rows.length, known, tokens, tokenCounts,
    success, finished, charge, pending,
    generation: tokensPerSecond(timedOutput, generationMs),
    e2e: tokensPerSecond(timedOutput, totalMs),
  };
}

export function supportSummary(record: RequestRecord, locale: Locale = defaultLocale): string {
  const t = (key: Parameters<typeof translate>[1]) => translate(locale, key);
  return [
    `ID: ${record.id}`, `${t("usage.started")}: ${formatTime(record.startedAt, locale)} UTC`,
    `${t("common.model")}: ${record.model.id}`, `${t("common.apiKey")}: ${record.key.name} · ${record.key.mask}`,
    `${t("usage.execution")}: ${t(executionLabels[record.execution])}`, `${t("usage.accounting")}: ${t(accountingLabels[record.accounting])}`,
    `${t("usage.protocolTransport")}: ${record.protocol} / ${record.transport}`,
    `${t("common.tokens")}: ${formatInteger(tokenTotal(record.tokens), locale)}`,
    `${t("common.charged")}: ${formatMoney(record.billing.postedMicroUsd, 6, locale)} USD`,
    ...(record.response.errorCode ? [`${t("common.errorCode")}: ${record.response.errorCode}`] : []),
  ].join("\n");
}
