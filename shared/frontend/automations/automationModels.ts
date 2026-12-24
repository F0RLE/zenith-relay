import { modelIdKey, uniqueModelIds } from "../models/modelCatalog";

export const automationActions = {
  quota_full: { label: "automations.countdownAction", hint: "automations.countdownHint" },
  weekly: { label: "automations.weeklyResetAction", hint: "automations.weeklyResetHint" },
} as const;

export type AutomationKind = keyof typeof automationActions;
export type AutomationDraft = {
  kind: AutomationKind;
  accounts: string[] | null;
  model: string | null;
  thresholdBasisPoints: number | null;
};

export type AutomationAccount = { id: string; name: string; models: readonly string[]; weekly: boolean };

export function automationScope(accounts: readonly AutomationAccount[], kind: AutomationKind,
  ids: readonly string[] | null, modelOrder?: readonly string[]) {
  const eligible = kind === "weekly" ? accounts.filter(account => account.weekly) : accounts;
  const selected = ids && new Set(ids);
  const targets = selected ? eligible.filter(account => selected.has(account.id)) : eligible;
  const accountsValid = targets.length > 0 && (ids == null || ids.length === targets.length);
  if (kind === "weekly") return { eligible, accountsValid, models: [], lightest: false };

  const ordered = modelOrder ?? uniqueModelIds(targets.flatMap(account => account.models));
  const pool = new Set(ordered.map(modelIdKey));
  const support = targets.map(account => new Set(account.models.map(modelIdKey).filter(key => pool.has(key))));
  const supported = (has: (models: Set<string>) => boolean) => ids == null
    ? support.some(has) : support.length > 0 && support.every(has);
  return {
    eligible,
    accountsValid,
    models: ordered.filter(model => supported(models => models.has(modelIdKey(model)))),
    lightest: accountsValid && supported(models => models.size > 0),
  };
}

export function resolveAutomationModel(models: readonly string[], model: string | null) {
  return model == null ? undefined : models.find(candidate => modelIdKey(candidate) === modelIdKey(model));
}

/** Lists and editor must agree even when automatic selection has no usable model. */
export function automationReadiness(accounts: readonly AutomationAccount[], kind: AutomationKind,
  ids: readonly string[] | null, model: string | null, modelOrder?: readonly string[]) {
  const scope = automationScope(accounts, kind, ids, modelOrder);
  const resolvedModel = model ? resolveAutomationModel(scope.models, model) : undefined;
  const modelMissing = kind === "quota_full" && !!model && !resolvedModel;
  const warning = !scope.accountsValid ? "automations.accountsRequired"
    : modelMissing ? "automations.selectedModelUnavailable"
    : kind === "quota_full" && !model && !scope.lightest ? "automations.modelUnavailable" : null;
  return { scope, resolvedModel, modelMissing, warning } as const;
}

export function automationRuleState(accounts: readonly AutomationAccount[], rule: AutomationDraft & { enabled: boolean },
  outcome?: string, modelOrder?: readonly string[]) {
  const { kind, thresholdBasisPoints, enabled } = rule;
  const { warning } = automationReadiness(accounts, kind, rule.accounts, rule.model, modelOrder);
  const status = !enabled ? "disabled" : outcome === "failed" ? "error"
    : warning || outcome === "unconfirmed" ? "warning" : "ready";
  return {
    action: automationActions[kind], status, warning,
    thresholdPercent: kind === "weekly" && thresholdBasisPoints != null ? thresholdBasisPoints / 100 : null,
  } as const;
}
