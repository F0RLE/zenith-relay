import { describe, expect, test } from "bun:test";
import type { AccountSummary, RuntimeSnapshot, WakeTask } from "../src/features/relay/api/types";
import {
  automationAccountSelectionValid,
  availableAutomationModels,
  buildAutomationSubmission,
  eligibleAutomationAccounts,
  lightestAutomationModelAvailable,
  resolveAutomationModel,
  selectedAutomationAccounts,
} from "../src/features/relay/pages/connections/automationModel";

const account = (id: string, overrides: Partial<AccountSummary> = {}): AccountSummary => ({
  id,
  label: id,
  identityHint: id,
  enabled: true,
  inPool: true,
  draining: false,
  authState: { state: "ready" },
  health: "ready",
  operationalStatus: "rotation",
  models: ["gpt-5.4", "gpt-5.4-mini"],
  allowedModels: [],
  excludedModels: [],
  priority: 1,
  weight: 1,
  apiEquivalent: { microUsd: 0, unpricedTokens: 0 },
  subscription: { planType: null, activeUntilMs: null, status: "active", updatedAtMs: null },
  quota: {},
  quotaRefreshStatus: "updated",
  secretAvailable: true,
  lastErrorCode: null,
  ...overrides,
});

const gateway: RuntimeSnapshot["gateway"] = {
  running: true,
  baseUrl: "http://127.0.0.1:0",
  candidateCount: 1,
  visibleModelIds: ["gpt-5.4", "gpt-5.4-mini"],
  maxRetryCandidates: 3,

  defaultServiceTier: "standard",
};

describe("automation model", () => {
  test("limits accounts and intersects model entitlements", () => {
    const first = account("one", { models: ["gpt-5.4", "gpt-5.4-mini"] });
    const second = account("two", { models: ["gpt-5.4"] });
    const pool = eligibleAutomationAccounts([first, account("disabled", { enabled: false })]);
    const selected = selectedAutomationAccounts(pool, ["one"]);
    expect(pool.map((item) => item.id)).toEqual(["one"]);
    expect(selected).toEqual([first]);
    expect(availableAutomationModels(gateway, [first, second], "account_ids")).toEqual(["gpt-5.4"]);
  });

  test("validates selector state without replacing a saved unavailable model", () => {
    const pool = [account("one")];
    expect(automationAccountSelectionValid("all_eligible", pool, [], pool)).toBe(true);
    expect(automationAccountSelectionValid("account_ids", pool, ["one"], pool)).toBe(true);
    expect(automationAccountSelectionValid("account_ids", pool, ["missing"], [])).toBe(false);
    expect(resolveAutomationModel(["gpt-5.4"], "removed")).toBe("");
  });

  test("allows automatic lightweight selection when accounts have different models", () => {
    const first = account("one", { models: ["gpt-5.4"] });
    const second = account("two", { models: ["gpt-5.4-mini"] });
    expect(availableAutomationModels(gateway, [first, second], "account_ids")).toEqual([]);
    expect(lightestAutomationModelAvailable(gateway, [first, second], "account_ids")).toBe(true);
    expect(lightestAutomationModelAvailable(gateway, [first, { ...second, models: [] }], "account_ids")).toBe(false);
    expect(buildAutomationSubmission({
      task: null, triggerKind: "quota_full",
      selectorKind: "account_ids", accountIds: ["one", "two"], selectedModel: "",
    }).base.modelPolicy).toEqual({ kind: "lightest_supported" });
  });

  test("builds a weekly reset payload with only editable settings", () => {
    const submission = buildAutomationSubmission({
      task: null,
      triggerKind: "weekly",
      selectorKind: "account_ids",
      accountIds: ["one"],
      selectedModel: "gpt-5.4",
    });
    expect(submission.operationId).toBe("automation-create");
    expect(submission.base).toEqual({
      enabled: true,
      accountSelector: { kind: "account_ids", values: ["one"] },
      modelPolicy: { kind: "lightest_supported" },
      trigger: { kind: "weekly" },
      weeklyResetRemainingBasisPoints: null,
      jitterSeconds: 0,
      maxAttemptsPerCycle: 1,
    });
  });

  test("preserves identity, enabled state and retry settings on edit", () => {
    const task: WakeTask = {
      id: "task-1",
      enabled: false,
      accountSelector: { kind: "all_eligible" },
      windowKinds: ["primary"],
      modelPolicy: { kind: "lightest_supported" },
      trigger: { kind: "quota_full" },
      executionPolicy: "require_confirmation",
      jitterSeconds: 4,
      maxAttemptsPerCycle: 2,
      createdAtMs: 1,
      updatedAtMs: 2,
    };
    const submission = buildAutomationSubmission({ task, triggerKind: "quota_full", selectorKind: "all_eligible", accountIds: [], selectedModel: "gpt-5.4" });
    expect(submission.operationId).toBe("automation-update-task-1");
    expect(submission.base).toMatchObject({ enabled: false, jitterSeconds: 4, maxAttemptsPerCycle: 2 });
    expect(submission.base).not.toHaveProperty("executionPolicy");
  });
});
