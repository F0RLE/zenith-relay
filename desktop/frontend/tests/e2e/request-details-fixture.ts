import type { Locator, Page } from "../support/bun-playwright";
import { failureFields } from "../support/requestRecovery";

export function receiptCacheShare(dialog: Locator) {
  return dialog.locator(".request-details-metric").filter({ hasText: /^(?:Input from cache|Вход из кэша)/ });
}

export function receiptField(dialog: Locator, label: string | RegExp) {
  return dialog.locator(".request-details-list > div").filter({ has: dialog.page().getByText(label, { exact: true }) });
}

export const noOutputUsage = {
  ttftMs: null, generationMs: null, inputTokens: null, outputTokens: null,
  cachedInputTokens: null, cacheWriteInputTokens: null, reasoningTokens: null, totalTokens: null,
  apiEquivalent: { microUsd: 0, pricedTokens: 0, unpricedTokens: 0 },
};

export const completedUsage = {
  latencyMs: 7840, ttftMs: 640, generationMs: 7200,
  inputTokens: 18420, cachedInputTokens: 15360, cacheWriteInputTokens: 0,
  outputTokens: 920, reasoningTokens: 320, totalTokens: 19340,
  requestedReasoningEffort: "max", effectiveReasoningEffort: "max",
  // Synthetic rates: regular input $2.50/M, cache read $0.25/M, output $15/M.
  apiEquivalent: { microUsd: 25290, pricedTokens: 19340, unpricedTokens: 0 },
  apiEquivalentBreakdown: {
    input: { microUsd: 11490, pricedTokens: 18420, unpricedTokens: 0 },
    uncachedInput: { microUsd: 7650, pricedTokens: 3060, unpricedTokens: 0 },
    cacheRead: { microUsd: 3840, pricedTokens: 15360, unpricedTokens: 0 },
    cacheWrite: { microUsd: 0, pricedTokens: 0, unpricedTokens: 0 },
    output: { microUsd: 13800, pricedTokens: 920, unpricedTokens: 0 },
  },
  toolUse: {
    clientToolCount: 3, forwardedToolCount: 3, toolChoice: "auto",
    toolCallCount: 2, textOutput: true, terminalOutput: "mixed",
  },
};

export async function setUsageEventOverrides(page: Page, overrides: Record<string, unknown>) {
  await page.evaluate((fields) => {
    const internals = (window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
    }).__TAURI_INTERNALS__;
    const invoke = internals.invoke.bind(internals);
    internals.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (!result || command !== "get_local_usage_page") return result;
      const report = structuredClone(result) as { events: Array<Record<string, unknown>> };
      for (const event of report.events) Object.assign(event, fields);
      return report;
    };
  }, typeof overrides.errorCategory === "string" || overrides.errorCategory === null
    ? { ...failureFields(overrides.errorCategory), ...overrides } : overrides);
}
