import { describe, expect, test } from "bun:test";
import { automationRuleState, automationScope, resolveAutomationModel } from "@shared/automations/automationModels";
import type { AccountSummary, RuntimeSnapshot, WakeTask } from "@/features/relay/api/types";
import { automationAccounts, automationPoolModels, buildAutomationSubmission } from "@/features/relay/pages/connections/automations/automationModel";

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
  test("automatic rules require any eligible account or every explicitly selected account", () => {
    const pool = automationAccounts([account("one"), account("two", { models: [] })]);
    const rule = { enabled: true, kind: "quota_full" as const, accounts: null, model: null, thresholdBasisPoints: null };
    expect(automationRuleState(pool, rule)).toMatchObject({ status: "ready", warning: null });
    expect(automationRuleState(pool, { ...rule, accounts: ["one", "two"] })).toMatchObject({
      status: "warning", warning: "automations.modelUnavailable",
    });
    expect(automationRuleState(pool, { ...rule, accounts: ["removed"] }).warning).toBe("automations.accountsRequired");
    expect(automationRuleState(pool, { ...rule, model: "removed" }).warning).toBe("automations.selectedModelUnavailable");
    expect(automationRuleState(pool, rule, "confirmed", []).status).toBe("warning");
    expect(automationRuleState(pool, { ...rule, enabled: false }, "failed").status).toBe("disabled");
    expect(automationRuleState(pool, { ...rule, kind: "weekly", accounts: ["two"], thresholdBasisPoints: 1500 })).toMatchObject({
      status: "ready", warning: null, thresholdPercent: 15,
    });
  });

  test("limits accounts and intersects model entitlements", () => {
    const first = account("one", { models: ["gpt-5.4", "gpt-5.4-mini"] });
    const second = account("two", { excludedModels: ["gpt-5.4-mini"] });
    const pool = automationAccounts([first, second, account("disabled", { enabled: false })]);
    expect(pool.map((item) => item.id)).toEqual(["one", "two"]);
    expect(automationScope(pool, "quota_full", ["one"], automationPoolModels(gateway)).models).toEqual(["gpt-5.4", "gpt-5.4-mini"]);
    expect(automationScope(pool, "quota_full", ["one", "two"], automationPoolModels(gateway)).models).toEqual(["gpt-5.4"]);
  });

  test("validates selector state without replacing a saved unavailable model", () => {
    const pool = automationAccounts([account("one")]);
    expect(automationScope(pool, "quota_full", null).accountsValid).toBe(true);
    expect(automationScope(pool, "quota_full", ["one"]).accountsValid).toBe(true);
    expect(automationScope(pool, "quota_full", ["missing"]).accountsValid).toBe(false);
    expect(automationScope(pool, "quota_full", [], automationPoolModels(gateway))).toMatchObject({ accountsValid: false, models: [], lightest: false });
    expect(resolveAutomationModel(["gpt-5.4"], "removed")).toBeUndefined();
  });

  test("allows automatic lightweight selection when accounts have different models", () => {
    const first = account("one", { models: ["gpt-5.4"] });
    const second = account("two", { models: ["gpt-5.4-mini"] });
    const targets = automationAccounts([first, second]);
    expect(automationScope(targets, "quota_full", ["one", "two"], automationPoolModels(gateway))).toMatchObject({
      models: [], lightest: true,
    });
    expect(automationScope(targets, "quota_full", ["one", "two"], ["gpt-5.4"]).lightest).toBe(false);
    expect(buildAutomationSubmission(null, {
      kind: "quota_full", accounts: ["one", "two"], model: null, thresholdBasisPoints: null,
    }).base.modelPolicy).toEqual({ kind: "lightest_supported" });
  });

  test("weekly resets cannot target accounts without weekly reset support", () => {
    const accounts = [
      { id: "one", name: "One", weekly: true, models: [] },
      { id: "two", name: "Two", weekly: false, models: ["gpt-5.4"] },
    ];
    expect(automationScope(accounts, "weekly", null)).toMatchObject({ accountsValid: true, eligible: [accounts[0]] });
    expect(automationScope(accounts, "weekly", ["one", "two"]).accountsValid).toBe(false);
  });

  test("builds a weekly reset payload with only editable settings", () => {
    const submission = buildAutomationSubmission(null, {
      kind: "weekly", accounts: ["one"], model: "gpt-5.4", thresholdBasisPoints: null,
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
    const submission = buildAutomationSubmission(task, { kind: "quota_full", accounts: null, model: "gpt-5.4", thresholdBasisPoints: null });
    expect(submission.operationId).toBe("automation-update-task-1");
    expect(submission.base).toMatchObject({ enabled: false, jitterSeconds: 4, maxAttemptsPerCycle: 2 });
    expect(submission.base).not.toHaveProperty("executionPolicy");
  });
});
