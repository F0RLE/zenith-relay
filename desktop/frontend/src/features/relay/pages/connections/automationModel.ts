import type { AccountSummary, RuntimeSnapshot, WakeAutomationInput, WakeTask } from "../../api/types";
import { selectAutomationTargetModels } from "../../../../../../../shared/frontend/automationModels";
import { modelIdKey, uniqueModelIds } from "../../../../../../../shared/frontend/modelCatalog";
import { orderModelIdsBySnapshot } from "../../modelCatalogSnapshot";
export { weeklyResetThresholdBasisPoints } from "../../../../../../../shared/frontend/weeklyQuotaReset";

export type AutomationSelectorKind = WakeTask["accountSelector"]["kind"];
export type AutomationTriggerKind = WakeTask["trigger"]["kind"];

export const automationTypes = [
  { triggerKind: "quota_full", labelKey: "automations.countdownAction", hintKey: "automations.countdownHint", requiresModel: true },
  { triggerKind: "weekly", labelKey: "automations.weeklyResetAction", hintKey: "automations.weeklyResetHint", requiresModel: false },
] as const;

export function automationType(triggerKind: AutomationTriggerKind) {
  return automationTypes.find((type) => type.triggerKind === triggerKind) ?? automationTypes[0];
}

export function eligibleAutomationAccounts(accounts: readonly AccountSummary[]) {
  return accounts.filter((account) => account.inPool && account.enabled && !account.draining);
}

export function selectedAutomationAccounts(accounts: readonly AccountSummary[], accountIds: readonly string[]) {
  const selected = new Set(accountIds);
  return accounts.filter((account) => selected.has(account.id));
}

export function automationPoolModels(gateway: RuntimeSnapshot["gateway"]) {
  const rawModels = gateway.visibleModelIds.length
    ? gateway.visibleModelIds
    : (gateway.models ?? []).filter((model) => model.enabled).map((model) => model.id);
  return orderModelIdsBySnapshot(uniqueModelIds(rawModels), gateway.models ?? [], gateway.modelCatalog);
}

export function automationTargetModels(
  accounts: readonly AccountSummary[],
  selectorKind: AutomationSelectorKind,
) {
  return selectAutomationTargetModels(accounts, selectorKind === "account_ids");
}

export function availableAutomationModels(
  gateway: RuntimeSnapshot["gateway"],
  targetAccounts: readonly AccountSummary[],
  selectorKind: AutomationSelectorKind,
) {
  const targetModels = automationTargetModels(targetAccounts, selectorKind);
  return automationPoolModels(gateway).filter((model) =>
    targetModels.some((candidate) => modelIdKey(candidate) === modelIdKey(model)),
  );
}

export function automationAccountSelectionValid(
  selectorKind: AutomationSelectorKind,
  poolAccounts: readonly AccountSummary[],
  accountIds: readonly string[],
  selectedAccounts: readonly AccountSummary[],
) {
  if (selectorKind === "all_eligible") return poolAccounts.length > 0;
  return selectorKind === "account_ids" && accountIds.length > 0 && selectedAccounts.length === accountIds.length;
}

export function resolveAutomationModel(availableModels: readonly string[], requestedModel: string) {
  return availableModels.find((model) => modelIdKey(model) === modelIdKey(requestedModel)) ?? "";
}

export function lightestAutomationModelAvailable(
  gateway: RuntimeSnapshot["gateway"],
  targets: readonly AccountSummary[],
  selector: AutomationSelectorKind,
) {
  const pool = new Set(automationPoolModels(gateway).map(modelIdKey));
  const hasModel = (target: AccountSummary) => automationTargetModels([target], "all_eligible")
    .some((model) => pool.has(modelIdKey(model)));
  return selector === "account_ids" ? targets.length > 0 && targets.every(hasModel) : targets.some(hasModel);
}

export type AutomationSubmission = {
  operationId: string;
  base: WakeAutomationInput;
};

export function buildAutomationSubmission(input: {
  task: WakeTask | null;
  triggerKind: AutomationTriggerKind;
  selectorKind: AutomationSelectorKind;
  accountIds: readonly string[];
  selectedModel: string;
  weeklyResetRemainingBasisPoints?: number | null;
}): AutomationSubmission {
  const {
    task,
    triggerKind,
    selectorKind,
    accountIds,
    selectedModel,
  } = input;
  const weeklyReset = triggerKind === "weekly";
  const accountSelector = selectorKind === "account_ids"
    ? { kind: selectorKind, values: [...accountIds] }
    : { kind: "all_eligible" as const };
  const modelPolicy = weeklyReset || !selectedModel
    ? { kind: "lightest_supported" as const }
    : { kind: "explicit" as const, value: selectedModel };
  return {
    operationId: task ? `automation-update-${task.id}` : "automation-create",
    base: {
      enabled: task?.enabled ?? true,
      accountSelector,
      modelPolicy,
      trigger: { kind: triggerKind },
      weeklyResetRemainingBasisPoints: weeklyReset ? input.weeklyResetRemainingBasisPoints ?? null : null,
      jitterSeconds: task?.jitterSeconds ?? 0,
      maxAttemptsPerCycle: task?.maxAttemptsPerCycle ?? 1,
    },
  };
}
